pub(crate) mod picker;

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::OpenOptions,
    io::{self, Cursor, Read},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

use iced::{
    ContentFit, Element, Length, Task,
    widget::{container, image as widget_image, space},
    window::{self, Id},
};
use iced_exwlshell::reexport::{
    Anchor, KeyboardInteractivity, Layer, LayerSize, NewLayerShellSettings, OutputOption,
};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};

use crate::{
    config::{self, wallpaper as settings},
    ui::{accent, style},
};

const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_DIMENSION: u32 = 8192;
const MAX_PIXELS: u64 = 16_000_000;
const MAX_CACHED_PIXELS: u64 = 48_000_000;
const MAX_DECODE_BYTES: u64 = 160 * 1024 * 1024;

#[derive(Clone, Debug)]
pub(crate) enum Message {
    Loaded(PathBuf, Result<DecodedImage, String>),
}

pub(crate) struct Action {
    pub open: Option<(Id, NewLayerShellSettings)>,
    pub task: Task<Message>,
}

#[derive(Clone, Debug)]
pub(crate) struct DecodedImage {
    handle: widget_image::Handle,
    pixels: u64,
    accent: Option<config::Rgb>,
}

enum ImageState {
    Ready(DecodedImage),
    Unreadable,
    OverBudget,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LayerOpened {
    Other,
    Active,
    Retired,
}

struct Output {
    id: Id,
    image: Option<PathBuf>,
    opened: bool,
}

pub(crate) struct Wallpaper {
    config: settings::Config,
    config_dir: PathBuf,
    outputs: BTreeMap<u32, Output>,
    retired: BTreeSet<Id>,
    images: BTreeMap<PathBuf, ImageState>,
    loading: bool,
}

impl Wallpaper {
    pub fn new(config: settings::Config, config_path: &Path) -> Self {
        Self {
            config,
            config_dir: config_path
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .into(),
            outputs: BTreeMap::new(),
            retired: BTreeSet::new(),
            images: BTreeMap::new(),
            loading: false,
        }
    }

    pub fn output_changed(&mut self, output_id: u32, name: Option<&str>) -> Action {
        let open = self.update_output(output_id, name);
        let task = self.sync_images();
        Action { open, task }
    }

    pub fn configure(
        &mut self,
        config: settings::Config,
        monitors: &BTreeMap<u32, Option<String>>,
    ) -> (Vec<(Id, NewLayerShellSettings)>, Task<Message>) {
        if self.config == config {
            return (Vec::new(), Task::none());
        }
        self.config = config;
        if self.config.enabled {
            let open = monitors
                .iter()
                .filter_map(|(&id, name)| self.update_output(id, name.as_deref()))
                .collect();
            return (open, self.sync_images());
        }

        let close = std::mem::take(&mut self.outputs)
            .into_values()
            .map(|output| {
                self.retired.insert(output.id);
                if output.opened {
                    window::close(output.id)
                } else {
                    Task::none()
                }
            });
        let close = Task::batch(close);
        (Vec::new(), Task::batch([close, self.sync_images()]))
    }

    fn update_output(
        &mut self,
        output_id: u32,
        name: Option<&str>,
    ) -> Option<(Id, NewLayerShellSettings)> {
        if !self.config.enabled {
            return None;
        }
        let image = self.image_path(name);
        let mut open = None;
        let output = self.outputs.entry(output_id).or_insert_with(|| {
            let id = Id::unique();
            let settings = NewLayerShellSettings {
                size: LayerSize::FILL,
                layer: Layer::Background,
                anchor: Anchor::all(),
                exclusive_zone: Some(-1),
                keyboard_interactivity: KeyboardInteractivity::None,
                output_option: OutputOption::GlobalName(output_id),
                events_transparent: true,
                namespace: Some("cubicle-wallpaper".into()),
                ..Default::default()
            };
            open = Some((id, settings));
            Output {
                id,
                image: None,
                opened: false,
            }
        });
        output.image = image;
        open
    }

    pub fn output_removed(&mut self, output: u32) -> Task<Message> {
        let Some(output) = self.outputs.remove(&output) else {
            return Task::none();
        };
        self.retired.insert(output.id);
        let close = if output.opened {
            window::close(output.id)
        } else {
            Task::none()
        };
        Task::batch([close, self.sync_images()])
    }

    pub fn layer_opened(&mut self, id: Id) -> LayerOpened {
        if self.retired.contains(&id) {
            return LayerOpened::Retired;
        }
        if let Some(output) = self.outputs.values_mut().find(|output| output.id == id) {
            output.opened = true;
            return LayerOpened::Active;
        }
        LayerOpened::Other
    }

    pub fn window_closed(&mut self, id: Id) -> Task<Message> {
        self.retired.remove(&id);
        self.outputs.retain(|_, output| output.id != id);
        self.sync_images()
    }

    pub fn update(&mut self, Message::Loaded(path, image): Message) -> Task<Message> {
        self.loading = false;
        if self
            .outputs
            .values()
            .any(|output| output.image.as_ref() == Some(&path))
        {
            let state = match image {
                Ok(image) if self.cached_pixels() + image.pixels <= MAX_CACHED_PIXELS => {
                    ImageState::Ready(image)
                }
                Ok(_) => {
                    eprintln!(
                        "cubicle: wallpaper cache budget exceeded for {}",
                        path.display()
                    );
                    ImageState::OverBudget
                }
                Err(error) => {
                    eprintln!("cubicle: cannot load wallpaper {}: {error}", path.display());
                    ImageState::Unreadable
                }
            };
            self.images.insert(path, state);
        }
        self.sync_images()
    }

    fn cached_pixels(&self) -> u64 {
        self.images
            .values()
            .filter_map(|state| match state {
                ImageState::Ready(image) => Some(image.pixels),
                _ => None,
            })
            .sum()
    }

    fn sync_images(&mut self) -> Task<Message> {
        let selected: BTreeSet<_> = self
            .outputs
            .values()
            .filter_map(|output| output.image.as_ref())
            .collect();
        let mut freed = false;
        self.images.retain(|path, state| {
            let selected = selected.contains(path);
            freed |= !selected && matches!(state, ImageState::Ready(_));
            selected
        });
        if freed {
            self.images
                .retain(|_, state| !matches!(state, ImageState::OverBudget));
        }
        if self.loading {
            return Task::none();
        }
        let Some(path) = selected
            .into_iter()
            .find(|path| !self.images.contains_key(*path))
            .cloned()
        else {
            return Task::none();
        };
        self.loading = true;
        let load_path = path.clone();
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || decode_image(&load_path))
                    .await
                    .map_err(|error| error.to_string())?
            },
            move |image| Message::Loaded(path, image),
        )
    }

    fn image_path(&self, output: Option<&str>) -> Option<PathBuf> {
        output
            .and_then(|name| self.config.outputs.get(name))
            .or(self.config.image.as_ref())
            .map(|path| self.config_dir.join(path))
    }

    pub fn current_accent(&self, output: Option<&str>) -> Option<config::Rgb> {
        if !self.config.enabled {
            return None;
        }
        let path = self.image_path(output)?;
        match self.images.get(&path)? {
            ImageState::Ready(image) => image.accent,
            _ => None,
        }
    }

    pub fn default_image(&self) -> Option<PathBuf> {
        self.image_path(None)
    }

    pub fn view(&self, id: Id, theme: &config::Theme) -> Option<Element<'_, Message>> {
        let output = self.outputs.values().find(|output| output.id == id)?;
        let background = style::color(self.config.background.unwrap_or(theme.background));
        let image = output
            .image
            .as_ref()
            .and_then(|path| self.images.get(path))
            .and_then(|state| match state {
                ImageState::Ready(image) => Some(&image.handle),
                _ => None,
            });
        let contents = image.map_or_else(
            || -> Element<'_, Message> {
                space::Space::new()
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .into()
            },
            |image| {
                let fit = match self.config.fit {
                    settings::Fit::Cover => ContentFit::Cover,
                    settings::Fit::Contain => ContentFit::Contain,
                    settings::Fit::Fill => ContentFit::Fill,
                };
                widget_image(image.clone())
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .content_fit(fit)
                    .into()
            },
        );
        Some(
            container(contents)
                .width(Length::Fill)
                .height(Length::Fill)
                .style(move |_| container::Style::default().background(background))
                .into(),
        )
    }
}

fn decode_image(path: &Path) -> Result<DecodedImage, String> {
    let rgba = decode_rgba(path)?;
    let (width, height) = rgba.dimensions();
    let accent = accent::sample(rgba.as_raw(), width, height);
    Ok(DecodedImage {
        handle: widget_image::Handle::from_rgba(width, height, rgba.into_raw()),
        pixels: u64::from(width) * u64::from(height),
        accent,
    })
}

pub(super) fn decode_rgba(path: &Path) -> Result<image::RgbaImage, String> {
    let bytes = read_image(path).map_err(|error| error.to_string())?;
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|error| error.to_string())?;
    if !matches!(reader.format(), Some(ImageFormat::Png | ImageFormat::Jpeg)) {
        return Err("choose a PNG or JPEG image".into());
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    reader.limits(limits);
    let decoder = reader.into_decoder().map_err(|error| error.to_string())?;
    let (width, height) = decoder.dimensions();
    let pixels = u64::from(width) * u64::from(height);
    if pixels > MAX_PIXELS {
        return Err(format!("wallpaper exceeds the {MAX_PIXELS}-pixel limit"));
    }
    DynamicImage::from_decoder(decoder)
        .map(DynamicImage::into_rgba8)
        .map_err(|error| error.to_string())
}

fn read_image(path: &Path) -> io::Result<Vec<u8>> {
    // Nonblocking open makes testing the file type safe even if a path was
    // replaced by a named pipe. Only regular files are passed to the decoder.
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_FILE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "wallpaper must be a regular file of at most 32 MiB",
        ));
    }

    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "wallpaper exceeds 32 MiB",
        ));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_layer_tracks_output_identity_and_image_override() {
        let config = settings::parse(
            r#"enabled: true
image: "default.png"
outputs:
  "DP-2": "second.png""#,
        )
        .unwrap();
        let mut wallpaper = Wallpaper::new(config, Path::new("/tmp/example/wallpaper.yaml"));

        let first = wallpaper.output_changed(8, Some("DP-1"));
        let (id, settings) = first.open.unwrap();
        assert_eq!(settings.output_option, OutputOption::GlobalName(8));
        assert_eq!(settings.layer, Layer::Background);
        assert_eq!(settings.exclusive_zone, Some(-1));
        assert!(settings.events_transparent);
        assert_eq!(wallpaper.layer_opened(id), LayerOpened::Active);

        assert!(wallpaper.output_changed(8, Some("DP-2")).open.is_none());
        assert_eq!(
            wallpaper.outputs[&8].image.as_deref(),
            Some(Path::new("/tmp/example/second.png"))
        );
        drop(wallpaper.output_removed(8));
        assert_eq!(wallpaper.layer_opened(id), LayerOpened::Retired);
        drop(wallpaper.window_closed(id));
        assert_eq!(wallpaper.layer_opened(id), LayerOpened::Other);
    }

    #[test]
    fn disappearing_output_is_retired_before_its_layer_opens() {
        let mut wallpaper = Wallpaper::new(
            settings::Config {
                enabled: true,
                ..settings::Config::default()
            },
            Path::new("wallpaper.yaml"),
        );
        let (id, _) = wallpaper.output_changed(8, None).open.unwrap();
        drop(wallpaper.output_removed(8));

        assert_eq!(wallpaper.layer_opened(id), LayerOpened::Retired);
        drop(wallpaper.window_closed(id));
        assert_eq!(wallpaper.layer_opened(id), LayerOpened::Other);
    }

    #[test]
    fn image_cache_retries_when_a_disconnected_output_frees_the_budget() {
        let config = settings::parse(
            r#"enabled: true
outputs:
  DP-1: "first.png"
  DP-2: "second.png"
  DP-3: "third.png"
  DP-4: "fourth.png""#,
        )
        .unwrap();
        let mut wallpaper = Wallpaper::new(config, Path::new("/tmp/example/wallpaper.yaml"));
        let image_loaded = |name: &str| {
            Message::Loaded(
                Path::new("/tmp/example").join(name),
                Ok(DecodedImage {
                    handle: widget_image::Handle::from_rgba(1, 1, vec![0; 4]),
                    pixels: MAX_PIXELS,
                    accent: None,
                }),
            )
        };
        for (number, name) in [
            (8, "first.png"),
            (9, "second.png"),
            (10, "third.png"),
            (11, "fourth.png"),
        ] {
            let output = format!("DP-{}", number - 7);
            drop(wallpaper.output_changed(number, Some(&output)));
            drop(wallpaper.update(image_loaded(name)));
        }

        assert_eq!(wallpaper.cached_pixels(), MAX_CACHED_PIXELS);
        let fourth = Path::new("/tmp/example/fourth.png");
        assert!(matches!(
            wallpaper.images.get(fourth),
            Some(ImageState::OverBudget)
        ));
        assert!(!wallpaper.loading);

        drop(wallpaper.output_removed(8));
        assert!(wallpaper.loading);
        assert!(!wallpaper.images.contains_key(fourth));
        drop(wallpaper.update(image_loaded("fourth.png")));
        assert_eq!(wallpaper.cached_pixels(), MAX_CACHED_PIXELS);
        assert!(matches!(
            wallpaper.images.get(fourth),
            Some(ImageState::Ready(_))
        ));
    }

    #[test]
    fn decoder_accepts_png_and_rejects_oversized_or_unreadable_files() {
        let directory = tempfile::tempdir().unwrap();
        let image_path = directory.path().join("test.png");
        image::RgbaImage::from_pixel(2, 3, image::Rgba([12, 34, 56, 255]))
            .save(&image_path)
            .unwrap();
        assert!(decode_image(&image_path).is_ok());

        let oversized = directory.path().join("oversized.png");
        std::fs::File::create(&oversized)
            .unwrap()
            .set_len(MAX_FILE_BYTES + 1)
            .unwrap();
        assert!(decode_image(&oversized).is_err());
        assert!(decode_image(directory.path()).is_err());
    }
}
