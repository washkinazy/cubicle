use std::{
    collections::{HashMap, HashSet},
    env,
    ffi::CStr,
    fs,
    io::Read,
    os::fd::{AsRawFd, BorrowedFd},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
};

use rustix::fs::{self as unix, AtFlags, Mode, OFlags};

use super::{
    SearchBudget, icons,
    walk::{Root, visible_name},
};

const MAX_DESKTOP_FILES: usize = 2_048;
const MAX_DESKTOP_BYTES: u64 = 64 * 1024;
const MAX_DESKTOP_DEPTH: u8 = 8;
const MAX_LABEL_CHARS: usize = 120;

#[derive(Clone, Debug)]
pub(super) struct DesktopApp {
    pub path: PathBuf,
    pub name: String,
    pub keywords: String,
    pub icon: Option<iced::widget::image::Handle>,
    pub(super) icon_name: Option<String>,
    root: PathBuf,
    identity: (u64, u64, i64, i64),
}

impl DesktopApp {
    pub fn is_current(&self) -> bool {
        let Some(root) = Root::open(&self.root).filter(|root| root.path == self.root) else {
            return false;
        };
        let Ok(path) = self.path.strip_prefix(&self.root) else {
            return false;
        };
        let Some(parent) = path.parent() else {
            return false;
        };
        let Some(name) = path.file_name() else {
            return false;
        };
        let Ok(parent) = root.directory(parent) else {
            return false;
        };
        let Ok(fd) = parent.fd() else {
            return false;
        };
        unix::openat(fd, name, OFlags::PATH | OFlags::CLOEXEC, Mode::empty())
            .ok()
            .and_then(|fd| fs::File::from(fd).metadata().ok())
            .is_some_and(|metadata| metadata.is_file() && self.identity == file_identity(&metadata))
    }
}

fn file_identity(metadata: &fs::Metadata) -> (u64, u64, i64, i64) {
    (
        metadata.dev(),
        metadata.ino(),
        metadata.ctime(),
        metadata.ctime_nsec(),
    )
}

pub(super) fn discover(budget: &mut SearchBudget) -> Vec<DesktopApp> {
    let mut roots = Vec::new();
    let user = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            let home = PathBuf::from(env::var_os("HOME")?);
            home.is_absolute().then(|| home.join(".local/share"))
        });
    roots.extend(user);
    if let Some(dirs) = env::var_os("XDG_DATA_DIRS").filter(|dirs| !dirs.is_empty()) {
        roots.extend(env::split_paths(&dirs).filter(|path| path.is_absolute()));
    } else {
        roots.extend(["/usr/local/share", "/usr/share"].map(PathBuf::from));
    }
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .find_map(|name| env::var(name).ok().filter(|value| !value.is_empty()))
        .unwrap_or_default();
    let desktop = env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let path = env::var_os("PATH").unwrap_or_default();
    let mut apps = scan(&roots, &locale, &desktop, &path, budget);
    icons::populate(&mut apps, &roots, budget);
    apps
}

fn scan(
    roots: &[PathBuf],
    locale: &str,
    desktop: &str,
    path: &std::ffi::OsStr,
    budget: &mut SearchBudget,
) -> Vec<DesktopApp> {
    let localized = locale_keys(locale);
    let desktops: Vec<_> = desktop.split(':').filter(|name| !name.is_empty()).collect();
    let mut seen = HashSet::new();
    let mut apps = Vec::new();

    for root in roots.iter().take(32) {
        let Some(root) = Root::open(&root.join("applications")) else {
            continue;
        };
        let mut directories = vec![(PathBuf::new(), 0)];
        while let Some((relative, depth)) = directories.pop() {
            if !budget.take() || seen.len() >= MAX_DESKTOP_FILES {
                return apps;
            }
            let Ok(mut directory) = root.directory(&relative) else {
                continue;
            };
            while let Some(entry) = directory.next() {
                if !budget.take() || seen.len() >= MAX_DESKTOP_FILES {
                    return apps;
                }
                let Ok(entry) = entry else { continue };
                let Some(name) = visible_name(entry.file_name()).and_then(|name| name.to_str())
                else {
                    continue;
                };
                let Ok(fd) = directory.fd() else { break };
                let Ok(metadata) = unix::statat(fd, entry.file_name(), AtFlags::SYMLINK_NOFOLLOW)
                else {
                    continue;
                };
                let location = relative.join(name);
                match unix::FileType::from_raw_mode(metadata.st_mode) {
                    unix::FileType::Directory if depth < MAX_DESKTOP_DEPTH => {
                        directories.push((location, depth + 1));
                    }
                    unix::FileType::RegularFile | unix::FileType::Symlink
                        if name.ends_with(".desktop") =>
                    {
                        let Some(relative) = location.to_str() else {
                            continue;
                        };
                        let id = relative.replace('/', "-");
                        if seen.insert(id)
                            && let Some(app) = read(
                                fd,
                                entry.file_name(),
                                root.path.join(location),
                                &root.path,
                                &localized,
                                &desktops,
                                path,
                            )
                        {
                            apps.push(app);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    apps
}

fn read(
    directory: BorrowedFd<'_>,
    name: &CStr,
    file: PathBuf,
    root: &Path,
    localized: &[String],
    desktops: &[&str],
    path: &std::ffi::OsStr,
) -> Option<DesktopApp> {
    // A package manager may symlink the entry itself. Pin its target with
    // O_PATH, verify that it is a regular file, then read that exact inode.
    let fd = unix::openat(
        directory,
        name,
        OFlags::PATH | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    let pinned = fs::File::from(fd);
    if !pinned.metadata().ok()?.is_file() {
        return None;
    }
    let source = fs::File::open(format!("/proc/self/fd/{}", pinned.as_raw_fd())).ok()?;
    let metadata = source.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > MAX_DESKTOP_BYTES {
        return None;
    }
    let mut text = String::new();
    source
        .take(MAX_DESKTOP_BYTES + 1)
        .read_to_string(&mut text)
        .ok()?;
    if text.len() as u64 > MAX_DESKTOP_BYTES {
        return None;
    }

    let mut section = false;
    let mut values = HashMap::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            if section {
                break;
            }
            section = trimmed == "[Desktop Entry]";
        } else if section
            && !trimmed.starts_with('#')
            && let Some((key, value)) = line.split_once('=')
        {
            values.entry(key.trim()).or_insert(value.trim());
        }
    }
    let get = |key| values.get(key).copied();
    if get("Type") != Some("Application")
        || get("Hidden") == Some("true")
        || get("NoDisplay") == Some("true")
        || (get("Exec").is_none_or(str::is_empty) && get("DBusActivatable") != Some("true"))
        || get("TryExec").is_some_and(|program| !executable(program, path))
        || get("OnlyShowIn").is_some_and(|value| !matches_desktop(value, desktops))
        || get("NotShowIn").is_some_and(|value| matches_desktop(value, desktops))
    {
        return None;
    }

    let name = localized
        .iter()
        .find_map(|key| get(key.as_str()))
        .or_else(|| get("Name"))?;
    let name = label(name, MAX_LABEL_CHARS);
    if name.trim().is_empty() {
        return None;
    }
    let keywords = localized
        .iter()
        .find_map(|key| {
            values
                .get(format!("Keywords{}", &key[4..]).as_str())
                .copied()
        })
        .or_else(|| get("Keywords"))
        .map_or_else(String::new, |value| label(&value.replace(';', " "), 256));
    Some(DesktopApp {
        path: file,
        name,
        keywords,
        icon: None,
        icon_name: get("Icon")
            .filter(|name| icons::valid(name))
            .map(str::to_owned),
        root: root.to_owned(),
        identity: file_identity(&metadata),
    })
}

fn label(value: &str, limit: usize) -> String {
    let mut chars = value.chars();
    std::iter::from_fn(|| {
        let mut ch = chars.next()?;
        if ch == '\\' {
            ch = match chars.next()? {
                's' | 'n' | 'r' | 't' => ' ',
                escaped => escaped,
            };
        }
        Some(if ch.is_control() { ' ' } else { ch })
    })
    .take(limit)
    .collect()
}

fn executable(name: &str, path: &std::ffi::OsStr) -> bool {
    let can_run = |path: &Path| {
        fs::metadata(path)
            .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
    };
    let program = Path::new(name);
    if program.is_absolute() {
        can_run(program)
    } else {
        program.components().count() == 1
            && env::split_paths(path)
                .filter(|directory| directory.is_absolute())
                .any(|directory| can_run(&directory.join(program)))
    }
}

fn matches_desktop(value: &str, desktops: &[&str]) -> bool {
    value
        .split(';')
        .any(|candidate| desktops.contains(&candidate))
}

fn locale_keys(locale: &str) -> Vec<String> {
    let (base, modifier) = locale
        .split_once('@')
        .map_or((locale, None), |(base, suffix)| (base, Some(suffix)));
    let base = base.split('.').next().unwrap_or_default();
    if base.is_empty() || matches!(base, "C" | "POSIX") {
        return Vec::new();
    }
    let (lang, has_territory) = base
        .split_once('_')
        .map_or((base, false), |(lang, _)| (lang, true));
    let mut keys = Vec::new();
    if let Some(modifier) = modifier
        && has_territory
    {
        keys.push(format!("Name[{base}@{modifier}]"));
    }
    if has_territory {
        keys.push(format!("Name[{base}]"));
    }
    if let Some(modifier) = modifier {
        keys.push(format!("Name[{lang}@{modifier}]"));
    }
    keys.push(format!("Name[{lang}]"));
    keys
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_installed_app_icons_and_keeps_apps_when_icons_are_unavailable() {
        use std::os::unix::fs::symlink;

        let data = tempfile::tempdir().unwrap();
        let root = data.path();
        let applications = root.join("applications");
        let themed = root.join("icons/hicolor/scalable/apps");
        let pixmaps = root.join("pixmaps");
        for directory in [&applications, &themed, &pixmaps] {
            fs::create_dir_all(directory).unwrap();
        }
        fs::write(
            themed.join("cubicle-fixture-icon.svg"),
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="16"><rect width="32" height="16" fill="blue"/></svg>"#,
        ).unwrap();
        let installed = pixmaps.join("installed.png");
        let outside = root.join("outside.png");
        let png = image::RgbaImage::from_pixel(2, 1, image::Rgba([255, 0, 0, 255]));
        png.save(&installed).unwrap();
        png.save(&outside).unwrap();
        symlink(&outside, pixmaps.join("cubicle-fixture-escape.png")).unwrap();
        for (name, icon) in [
            ("themed", "cubicle-fixture-icon"),
            ("shared", "cubicle-fixture-icon"),
            ("absolute", installed.to_str().unwrap()),
            ("outside", outside.to_str().unwrap()),
            ("escape", "cubicle-fixture-escape"),
            ("missing", "cubicle-fixture-missing"),
        ] {
            fs::write(
                applications.join(format!("{name}.desktop")),
                format!(
                    "[Desktop Entry]\nType=Application\nName={name}\nExec=fixture\nIcon={icon}\n"
                ),
            )
            .unwrap();
        }
        let roots = [root.to_owned()];
        let mut budget = SearchBudget::new();
        let mut result = scan(&roots, "", "", "".as_ref(), &mut budget);
        icons::populate(&mut result, &roots, &budget);

        assert_eq!(result.len(), 6);
        for app in result {
            assert_eq!(
                app.icon.is_some(),
                matches!(app.name.as_str(), "themed" | "shared" | "absolute"),
                "{}",
                app.name
            );
        }
    }

    #[test]
    fn symlinked_entries_remain_launchable_only_while_the_target_is_current() {
        use std::os::unix::fs::symlink;

        let data = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let desktop = outside.path().join("valid.desktop");
        let applications = data.path().join("applications");
        fs::create_dir(&applications).unwrap();
        fs::write(
            &desktop,
            "[Desktop Entry]\nType=Application\nName=Fixture\nExec=fixture\n",
        )
        .unwrap();
        symlink(&desktop, applications.join("linked.desktop")).unwrap();
        symlink(outside.path(), applications.join("linked-directory")).unwrap();
        let roots = [data.path().into()];
        let result = scan(&roots, "", "", "".as_ref(), &mut SearchBudget::new());
        assert_eq!(result.len(), 1);
        assert!(result[0].is_current());
        fs::remove_file(&desktop).unwrap();
        fs::write(
            &desktop,
            "[Desktop Entry]\nType=Application\nName=Replacement\nExec=replacement\n",
        )
        .unwrap();
        assert!(!result[0].is_current());
    }

    #[test]
    fn localized_app_index_respects_xdg_precedence_and_visibility() {
        let temp = tempfile::tempdir().unwrap();
        let user = temp.path().join("user");
        let system = temp.path().join("system");
        for root in [&user, &system] {
            fs::create_dir_all(root.join("applications")).unwrap();
        }
        fs::write(
            user.join("applications/hidden.desktop"),
            "[Desktop Entry]\nHidden=true\n",
        )
        .unwrap();
        for (name, extra) in [
            ("hidden", ""),
            ("valid", "Name[fr_CA]=Bonne\\sapp\nOnlyShowIn=UMBRIEL;\n"),
            ("private", "NoDisplay=true\n"),
            ("other", "NotShowIn=UMBRIEL;CUBICLE;\n"),
            ("missing", "TryExec=/nonexistent/app\n"),
        ] {
            fs::write(system.join(format!("applications/{name}.desktop")),
                format!("[Desktop Entry]\nType=Application\nName=Default\nExec=fixture\n{extra}[Desktop Action Extra]\nName=Ignored\n")).unwrap();
        }
        let result = scan(
            &[user, system],
            "fr_CA.UTF-8",
            "UMBRIEL:Another",
            "".as_ref(),
            &mut SearchBudget::new(),
        );
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].name, "Bonne app");
    }
}
