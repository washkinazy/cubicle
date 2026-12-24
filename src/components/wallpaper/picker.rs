use std::{
    env, fs,
    path::{Path, PathBuf},
};

use iced::{
    Alignment, ContentFit, Element, Length, Task,
    widget::{
        Column, button, column, container, image as widget_image, row, scrollable, space, text,
        text_input,
    },
};

use crate::{
    config::{Fonts, Theme, wallpaper},
    ui::{fonts, style},
};

const MAX_ENTRIES: usize = 500;
const MAX_SCANNED: usize = 4096;
const MAX_PATH_BYTES: usize = 4095;
const PREVIEW_WIDTH: u32 = 600;
const PREVIEW_HEIGHT: u32 = 440;

#[derive(Clone, Debug)]
pub(crate) enum Message {
    Close,
    Folder(String),
    Browse(PathBuf),
    Go,
    Listed(Result<Listing, String>),
    Choose(PathBuf),
    Previewed(u64, Result<widget_image::Handle, String>),
    Loaded(u64, Result<Option<String>, String>),
    Apply,
    Saved(u64, Result<String, String>),
}

#[derive(Clone, Debug)]
struct Entry {
    path: PathBuf,
    directory: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct Listing {
    path: PathBuf,
    entries: Vec<Entry>,
    truncated: bool,
}

pub(crate) struct Picker {
    config_path: PathBuf,
    folder: String,
    listing: Option<Listing>,
    browsing: bool,
    picked: Option<PathBuf>,
    preview: Option<widget_image::Handle>,
    previewing: bool,
    baseline: Option<Option<String>>,
    saving: bool,
    revision: u64,
    status: Option<String>,
    config_error: Option<String>,
}

impl Picker {
    pub fn new(config_path: PathBuf) -> Self {
        Self {
            config_path,
            folder: String::new(),
            listing: None,
            browsing: false,
            picked: None,
            preview: None,
            previewing: false,
            baseline: None,
            saving: false,
            revision: 0,
            status: None,
            config_error: None,
        }
    }

    pub fn opened(&mut self, current_image: Option<PathBuf>) -> Task<Message> {
        self.revision = self.revision.wrapping_add(1);
        self.baseline = None;
        self.status = None;
        self.config_error = None;
        self.picked = None;
        self.preview = None;
        let path = self.config_path.clone();
        let revision = self.revision;
        let read = if self.saving {
            Task::none()
        } else {
            job(
                move || wallpaper::read_for_edit(&path).map_err(|error| error.to_string()),
                move |result| Message::Loaded(revision, result),
            )
        };
        if self.browsing {
            return read;
        }
        let home = env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute());
        let preferred = self
            .listing
            .as_ref()
            .map(|listing| listing.path.clone())
            .or_else(|| current_image.and_then(|image| image.parent().map(Path::to_path_buf)));
        self.browsing = true;
        Task::batch([
            read,
            job(
                move || {
                    if let Some(folder) = preferred
                        && let Ok(listing) = list(&folder)
                    {
                        return Ok(listing);
                    }
                    if let Some(home) = home {
                        return list(&home.join("Pictures")).or_else(|_| list(&home));
                    }
                    list(Path::new("/"))
                },
                Message::Listed,
            ),
        ])
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Close => {}
            Message::Folder(path) => {
                if path.len() <= MAX_PATH_BYTES {
                    self.folder = path;
                }
            }
            Message::Browse(path) => return self.browse(path),
            Message::Go => return self.browse(PathBuf::from(&self.folder)),
            Message::Listed(result) => {
                self.browsing = false;
                match result {
                    Ok(listing) => {
                        self.folder = listing.path.to_string_lossy().into_owned();
                        self.listing = Some(listing);
                    }
                    Err(error) => self.status = Some(error),
                }
            }
            Message::Choose(path) => {
                if self.previewing || self.saving {
                    return Task::none();
                }
                self.picked = Some(path.clone());
                self.preview = None;
                self.previewing = true;
                self.status = None;
                let revision = self.revision;
                return job(
                    move || {
                        let image = super::decode_rgba(&path)?;
                        let thumbnail = image::DynamicImage::ImageRgba8(image)
                            .thumbnail(PREVIEW_WIDTH, PREVIEW_HEIGHT)
                            .into_rgba8();
                        Ok(widget_image::Handle::from_rgba(
                            thumbnail.width(),
                            thumbnail.height(),
                            thumbnail.into_raw(),
                        ))
                    },
                    move |result| Message::Previewed(revision, result),
                );
            }
            Message::Previewed(revision, result) => {
                self.previewing = false;
                if revision == self.revision {
                    match result {
                        Ok(preview) => self.preview = Some(preview),
                        Err(error) => self.status = Some(error),
                    }
                }
            }
            Message::Loaded(revision, result) if revision == self.revision => match result {
                Ok(baseline) => {
                    self.baseline = Some(baseline);
                    self.config_error = None;
                }
                Err(error) => self.config_error = Some(error),
            },
            Message::Loaded(_, _) => {}
            Message::Apply => {
                let (Some(baseline), Some(image), true) = (
                    self.baseline.clone(),
                    self.picked.clone(),
                    self.preview.is_some() && !self.saving,
                ) else {
                    return Task::none();
                };
                self.status = None;
                self.saving = true;
                let path = self.config_path.clone();
                let revision = self.revision;
                return job(
                    move || {
                        wallpaper::save_image(&path, baseline.as_deref(), &image)
                            .map_err(|error| error.to_string())
                    },
                    move |result| Message::Saved(revision, result),
                );
            }
            Message::Saved(revision, result) => {
                self.saving = false;
                if revision == self.revision {
                    match result {
                        Ok(source) => {
                            self.baseline = Some(Some(source));
                            self.status = Some("Wallpaper applied.".into());
                        }
                        Err(error) => self.status = Some(error),
                    }
                } else {
                    let path = self.config_path.clone();
                    let revision = self.revision;
                    return job(
                        move || wallpaper::read_for_edit(&path).map_err(|error| error.to_string()),
                        move |result| Message::Loaded(revision, result),
                    );
                }
            }
        }
        Task::none()
    }

    fn browse(&mut self, path: PathBuf) -> Task<Message> {
        if self.browsing || !path.is_absolute() {
            self.status = Some("Enter an absolute folder path.".into());
            return Task::none();
        }
        self.browsing = true;
        self.status = None;
        job(move || list(&path), Message::Listed)
    }

    pub fn view<'a>(&'a self, theme: &'a Theme) -> Element<'a, Message> {
        let up = self
            .listing
            .as_ref()
            .and_then(|listing| listing.path.parent())
            .filter(|_| !self.browsing)
            .map(|parent| Message::Browse(parent.to_path_buf()));
        let header = row![
            text("Wallpaper").size(fonts::standard_size(23)),
            space::horizontal(),
            button("Close")
                .on_press(Message::Close)
                .style(style::control(theme, false)),
        ]
        .align_y(Alignment::Center);
        let folder = row![
            button("Up")
                .on_press_maybe(up)
                .style(style::control(theme, false)),
            text_input("Folder path", &self.folder)
                .font(fonts::monospace())
                .size(fonts::monospace_size(Fonts::BASE_SIZE))
                .on_input(Message::Folder)
                .on_submit_maybe((!self.browsing).then_some(Message::Go)),
            button("Go")
                .on_press_maybe((!self.browsing).then_some(Message::Go))
                .style(style::control(theme, false)),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        let entries = self.listing.as_ref().into_iter().flat_map(|listing| {
            listing.entries.iter().map(|entry| {
                let mut name = entry
                    .path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                if entry.directory {
                    name.push('/');
                }
                let message = if entry.directory {
                    (!self.browsing).then(|| Message::Browse(entry.path.clone()))
                } else {
                    (!self.previewing && !self.saving).then(|| Message::Choose(entry.path.clone()))
                };
                button(text(name).width(Length::Fill))
                    .width(Length::Fill)
                    .on_press_maybe(message)
                    .style(style::control(
                        theme,
                        self.picked.as_ref() == Some(&entry.path),
                    ))
                    .into()
            })
        });
        let mut files = Column::with_children(entries).spacing(3);
        if self
            .listing
            .as_ref()
            .is_some_and(|listing| listing.entries.is_empty())
        {
            files = files
                .push(text("No supported images or folders here.").size(fonts::standard_size(13)));
        }
        if self
            .listing
            .as_ref()
            .is_some_and(|listing| listing.truncated)
        {
            files =
                files.push(text("Folder listing limit reached.").size(fonts::standard_size(13)));
        }
        let preview: Element<'_, _> = match &self.preview {
            Some(image) => widget_image(image.clone())
                .width(Length::Fill)
                .height(Length::Fill)
                .content_fit(ContentFit::Contain)
                .into(),
            None => text(if self.previewing {
                "Loading preview…"
            } else {
                "Choose a PNG or JPEG image."
            })
            .size(fonts::standard_size(14))
            .into(),
        };
        let preview = container(preview)
            .center(Length::Fill)
            .height(Length::Fill)
            .style(move |_| container::Style::default().background(style::color(theme.surface)));
        let can_apply = self.preview.is_some() && self.baseline.is_some() && !self.saving;
        let footer = row![
            text(
                self.status
                    .as_deref()
                    .or(self.config_error.as_deref())
                    .unwrap_or_default()
            )
            .size(fonts::standard_size(13))
            .width(Length::Fill),
            button(if self.saving { "Applying…" } else { "Apply" })
                .on_press_maybe(can_apply.then_some(Message::Apply))
                .style(style::control(theme, can_apply)),
        ]
        .spacing(12)
        .align_y(Alignment::Center);
        container(
            column![
                header,
                folder,
                row![
                    scrollable(files)
                        .width(Length::Fixed(245.0))
                        .height(Length::Fill),
                    preview,
                ]
                .spacing(12)
                .height(Length::Fill),
                footer,
            ]
            .spacing(12),
        )
        .padding(16)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_| style::panel_backdrop(theme))
        .into()
    }
}

fn job<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
    message: impl FnOnce(Result<T, String>) -> Message + Send + 'static,
) -> Task<Message> {
    Task::perform(
        async move {
            tokio::task::spawn_blocking(work)
                .await
                .unwrap_or_else(|_| Err("Wallpaper operation stopped.".into()))
        },
        message,
    )
}

fn list(path: &Path) -> Result<Listing, String> {
    let read = fs::read_dir(path).map_err(|error| format!("Cannot open folder: {error}"))?;
    let mut entries = Vec::new();
    let mut truncated = false;
    for (index, entry) in read.enumerate() {
        if index == MAX_SCANNED || entries.len() == MAX_ENTRIES {
            truncated = true;
            break;
        }
        let Ok(entry) = entry else { continue };
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        let directory = file_type.is_dir() || (file_type.is_symlink() && path.is_dir());
        let is_image = (file_type.is_file() || file_type.is_symlink())
            && path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| {
                    ["png", "jpg", "jpeg"]
                        .iter()
                        .any(|format| extension.eq_ignore_ascii_case(format))
                });
        if directory || is_image {
            entries.push(Entry { path, directory });
        }
    }
    entries.sort_by(|left, right| {
        right
            .directory
            .cmp(&left.directory)
            .then_with(|| left.path.cmp(&right.path))
    });
    Ok(Listing {
        path: path.to_path_buf(),
        entries,
        truncated,
    })
}
