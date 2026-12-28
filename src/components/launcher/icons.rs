use std::{
    collections::{HashMap, HashSet},
    env,
    fs::{self, File},
    io::{Cursor, Read},
    os::fd::AsRawFd,
    path::{Component, Path, PathBuf},
    time::{Duration, Instant},
};

use iced::widget::image::Handle;
use image::{ImageFormat, ImageReader, Limits};
use resvg::{tiny_skia, usvg};
use rustix::fs::OFlags;

use super::{SearchBudget, apps::DesktopApp, walk::Root};

const EDGE: u32 = 48;
const MAX_ICONS: usize = 512;
const MAX_ICON_BYTES: u64 = 512 * 1024;
const MAX_PNG_EDGE: u32 = 1024;
const ICON_WINDOW: Duration = Duration::from_millis(160);
const INDEX_VISITS: usize = 20_000;
const THEMES: [&str; 5] = [
    "hicolor",
    "Adwaita",
    "AdwaitaLegacy",
    "breeze-dark",
    "breeze",
];
const SIZES: [&str; 11] = [
    "scalable", "48", "32", "64", "24", "22", "16", "128", "256", "512", "symbolic",
];

pub(super) fn valid(value: &str) -> bool {
    if value.is_empty() || value.len() > 512 || value.chars().any(char::is_control) {
        return false;
    }
    if value.starts_with('/') {
        return Path::new(value)
            .components()
            .all(|part| matches!(part, Component::RootDir | Component::Normal(_)));
    }
    value.len() <= 128
        && !value.starts_with('.')
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
}

fn named_stem(name: &str) -> Option<&str> {
    name.strip_suffix(".png")
        .or_else(|| name.strip_suffix(".svg"))
}

pub(super) fn populate(apps: &mut [DesktopApp], data_roots: &[PathBuf], search: &SearchBudget) {
    let wanted: HashSet<_> = apps
        .iter()
        .filter_map(|app| app.icon_name.as_deref())
        .filter(|name| !name.starts_with('/'))
        .map(|name| named_stem(name).unwrap_or(name).to_owned())
        .collect();
    let start = Instant::now();
    let mut budget = SearchBudget {
        deadline: start + ICON_WINDOW / 2,
        remaining: INDEX_VISITS,
        cancelled: search.cancelled.clone(),
    };
    let mut themed = Vec::new();
    let mut pixmaps = Vec::new();
    if let Some(home) = env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
    {
        themed.extend(Root::open(&home.join(".icons")));
    }
    for root in data_roots.iter().take(32) {
        if !budget.take() {
            return;
        }
        themed.extend(Root::open(&root.join("icons")));
        pixmaps.extend(Root::open(&root.join("pixmaps")));
    }
    let mut paths = HashMap::new();
    'index: for theme in THEMES {
        for root in &themed {
            for size in SIZES {
                let dirs = if matches!(size, "scalable" | "symbolic") {
                    [Some(PathBuf::from(theme).join(size).join("apps")), None]
                } else {
                    [
                        Some(
                            PathBuf::from(theme)
                                .join(format!("{size}x{size}"))
                                .join("apps"),
                        ),
                        Some(PathBuf::from(theme).join("apps").join(size)),
                    ]
                };
                for dir in dirs.into_iter().flatten() {
                    if paths.len() == wanted.len() || !budget.take() {
                        break 'index;
                    }
                    collect(root, &dir, &wanted, &mut paths, &mut budget);
                }
            }
        }
    }
    let mut decode_budget = SearchBudget {
        deadline: start + ICON_WINDOW,
        remaining: MAX_ICONS,
        cancelled: search.cancelled.clone(),
    };
    let mut cache = HashMap::new();
    let roots: Vec<_> = themed.iter().chain(&pixmaps).collect();
    for app in apps {
        let Some(name) = app.icon_name.take() else {
            continue;
        };
        if let Some(icon) = cache.get(&name) {
            app.icon = Clone::clone(icon);
        } else if decode_budget.take() {
            app.icon = if name.starts_with('/') {
                load(Path::new(&name), &roots)
            } else {
                let stem = named_stem(&name).unwrap_or(&name);
                paths
                    .get(stem)
                    .and_then(|path| load(path, &roots))
                    .or_else(|| {
                        pixmaps.iter().find_map(|root| {
                            ["png", "svg"].into_iter().find_map(|extension| {
                                load(&root.path.join(format!("{stem}.{extension}")), &roots)
                            })
                        })
                    })
            };
            cache.insert(name, app.icon.clone());
        }
    }
}

fn collect(
    root: &Root,
    relative: &Path,
    wanted: &HashSet<String>,
    paths: &mut HashMap<String, PathBuf>,
    budget: &mut SearchBudget,
) {
    let Ok(mut dir) = root.directory(relative) else {
        return;
    };
    while paths.len() < wanted.len() && budget.take() {
        let Some(entry) = dir.next() else { return };
        let Ok(entry) = entry else { continue };
        let Ok(name) = entry.file_name().to_str() else {
            continue;
        };
        let Some(stem) = named_stem(name) else {
            continue;
        };
        if wanted.contains(stem) && !paths.contains_key(stem) {
            paths.insert(stem.to_owned(), root.path.join(relative).join(name));
        }
    }
}

fn load(path: &Path, roots: &[&Root]) -> Option<Handle> {
    let extension = path.extension()?.to_str()?;
    if !matches!(extension, "svg" | "png") || !roots.iter().any(|root| path.starts_with(&root.path))
    {
        return None;
    }
    // Resolve installed icon aliases, then reopen the result relative to an
    // approved root without following links or crossing onto another device.
    let resolved = fs::canonicalize(path).ok()?;
    let (root, relative) = roots.iter().find_map(|root| {
        let relative = resolved.strip_prefix(&root.path).ok()?;
        Some((root, relative))
    })?;
    let fd = root
        .open_relative(relative, OFlags::PATH | OFlags::CLOEXEC)
        .ok()?;
    let pinned = File::from(fd);
    let metadata = pinned.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > MAX_ICON_BYTES {
        return None;
    }
    let source = File::open(format!("/proc/self/fd/{}", pinned.as_raw_fd())).ok()?;
    let mut bytes = Vec::new();
    source
        .take(MAX_ICON_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_ICON_BYTES {
        return None;
    }
    if extension == "svg" {
        return svg(&bytes);
    }
    let mut reader = ImageReader::with_format(Cursor::new(bytes), ImageFormat::Png);
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_PNG_EDGE);
    limits.max_image_height = Some(MAX_PNG_EDGE);
    limits.max_alloc = Some(8 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().ok()?.thumbnail(EDGE, EDGE).into_rgba8();
    Some(Handle::from_rgba(
        image.width(),
        image.height(),
        image.into_raw(),
    ))
}

fn svg(bytes: &[u8]) -> Option<Handle> {
    let options = usvg::Options {
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    };
    let tree = usvg::Tree::from_str(std::str::from_utf8(bytes).ok()?, &options).ok()?;
    let size = tree.size();
    let scale = EDGE as f32 / size.width().max(size.height());
    let width = (size.width() * scale).round().clamp(1.0, EDGE as f32) as u32;
    let height = (size.height() * scale).round().clamp(1.0, EDGE as f32) as u32;
    let mut pixmap = tiny_skia::Pixmap::new(width, height)?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    let pixels: Vec<_> = pixmap
        .pixels()
        .iter()
        .flat_map(|pixel| {
            let color = pixel.demultiply();
            [color.red(), color.green(), color.blue(), color.alpha()]
        })
        .collect();
    Some(Handle::from_rgba(width, height, pixels))
}
