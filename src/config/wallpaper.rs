use std::{
    collections::BTreeMap,
    fs::{self, File, Metadata},
    io::{self, Write},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
};

use rustix::{
    fs::{self as unix, FlockOperation, Mode, OFlags},
    io::Errno,
};
use serde::Deserialize;

use super::{Rgb, check_legacy_settings, parse_yaml, watch};

const FILENAME: &str = "wallpaper.yaml";
const EXAMPLE: &str = include_str!("../../wallpaper.example.yaml");

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Config {
    #[serde(default = "enabled_for_file")]
    pub enabled: bool,
    pub image: Option<PathBuf>,
    pub fit: Fit,
    pub background: Option<Rgb>,
    pub outputs: BTreeMap<String, PathBuf>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Fit {
    #[default]
    Cover,
    Contain,
    Fill,
}

fn enabled_for_file() -> bool {
    true
}

impl Config {
    pub(crate) fn default_image(&self, config_path: &Path) -> Option<PathBuf> {
        if !self.enabled {
            return None;
        }
        let path = self.image.as_ref()?;
        Some(config_path.with_file_name(path))
    }
}

pub(crate) fn path_for(main: &Path) -> super::Result<PathBuf> {
    if main.file_name().is_some_and(|name| name == FILENAME) {
        return Err(
            "wallpaper.yaml is reserved for wallpaper settings; select the main config instead"
                .into(),
        );
    }
    Ok(main.with_file_name(FILENAME))
}

pub(crate) fn parse(source: &str) -> super::Result<Config> {
    let config: Config = parse_yaml(source)?;
    if config.outputs.len() > 8 {
        return Err("wallpaper outputs supports up to eight overrides".into());
    }
    let paths = config.image.iter().chain(config.outputs.values());
    if config.outputs.keys().any(|name| name.trim().is_empty())
        || paths.into_iter().any(|path| {
            path.as_os_str().is_empty() || path.as_os_str().as_encoded_bytes().contains(&0)
        })
    {
        return Err(
            "wallpaper output names and paths must be non-empty and paths must not contain NUL"
                .into(),
        );
    }
    Ok(config)
}

pub(crate) fn load(path: &Path) -> super::Result<Config> {
    let source = watch::read_source(path, true).map_err(|error| super::path_error(path, error))?;
    source.map_or_else(
        || {
            check_legacy_settings(path)?;
            Ok(Config::default())
        },
        |(source, _)| parse(&source).map_err(|error| super::path_error(path, error)),
    )
}

pub(crate) fn stream(
    path: &Path,
) -> impl iced::futures::Stream<Item = Result<Config, String>> + use<> {
    watch::stream_with(path, |path| {
        load(path).map_err(|_| {
            "wallpaper.yaml could not be read or failed validation. Run cubicle check-config for details"
                .into()
        })
    })
}

pub(crate) fn read_for_edit(path: &Path) -> super::Result<Option<String>> {
    let source = watch::read_source(path, false)?.map(|(source, _)| source);
    if let Some(source) = &source {
        parse(source).map_err(|_| "wallpaper.yaml failed validation; fix it before applying")?;
    } else {
        check_legacy_settings(path)?;
    }
    Ok(source)
}

pub(crate) fn save_image(
    path: &Path,
    expected: Option<&str>,
    image: &Path,
) -> super::Result<String> {
    let image = image.to_str().ok_or("the image path must be valid UTF-8")?;
    if expected.is_none() {
        check_legacy_settings(path)?;
    }
    let original = expected.unwrap_or(EXAMPLE);
    let mut updated = parse(original)?;
    let document: yaml_edit::YamlFile = original.parse()?;
    if !document.set("image", yaml_edit::ScalarValue::double_quoted(image)) {
        return Err("the wallpaper configuration must contain a mapping".into());
    }
    if !updated.enabled && !document.set("enabled", true) {
        return Err("could not enable the wallpaper configuration".into());
    }
    updated.enabled = true;
    updated.image = Some(PathBuf::from(image));

    let source = document.to_string();
    if parse(&source)? != updated {
        return Err("saving the image changed other wallpaper settings".into());
    }
    store(path, expected, source.as_bytes())?;
    Ok(source)
}

fn store(path: &Path, expected: Option<&str>, source: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("missing config directory"))?;
    fs::create_dir_all(parent)?;
    let lock = File::from(unix::open(
        path.with_extension("yaml.lock"),
        OFlags::CREATE | OFlags::RDWR | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOFOLLOW,
        Mode::RUSR | Mode::WUSR,
    )?);
    let user = rustix::process::geteuid().as_raw();
    fn owned(metadata: &Metadata, user: u32) -> bool {
        metadata.is_file() && metadata.uid() == user && metadata.nlink() == 1
    }
    if !owned(&lock.metadata()?, user) {
        return Err(io::Error::other(
            "invalid wallpaper configuration lock file",
        ));
    }
    unix::flock(&lock, FlockOperation::NonBlockingLockExclusive)?;

    let existing = watch::read_source(path, false)?;
    if existing.as_ref().map(|(source, _)| source.as_str()) != expected {
        return Err(conflict());
    }
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    match unix::fremovexattr(staged.as_file(), "system.posix_acl_access") {
        Ok(()) | Err(Errno::NODATA | Errno::NOTSUP) => {}
        Err(error) => return Err(error.into()),
    }
    staged.write_all(source)?;
    if let Some((_, metadata)) = &existing {
        if !owned(metadata, user) {
            return Err(io::Error::other(
                "wallpaper.yaml must be owned by you and have one link",
            ));
        }
        if metadata.gid() != staged.as_file().metadata()?.gid() {
            unix::fchown(
                staged.as_file(),
                None,
                Some(rustix::process::Gid::from_raw(metadata.gid())),
            )?;
        }
        staged
            .as_file()
            .set_permissions(fs::Permissions::from_mode(metadata.mode() & 0o777))?;
    }
    staged.as_file().sync_all()?;
    if let Some((current, before)) = existing {
        let latest = watch::read_source(path, false)?;
        if latest
            .is_none_or(|(source, after)| source != current || version(&before) != version(&after))
        {
            return Err(conflict());
        }
        staged.persist(path).map_err(|error| error.error)?;
    } else {
        staged.persist_noclobber(path).map_err(|error| {
            if error.error.kind() == io::ErrorKind::AlreadyExists {
                conflict()
            } else {
                error.error
            }
        })?;
    }
    Ok(())
}

fn version(metadata: &Metadata) -> (u64, u64, i64, i64) {
    (
        metadata.dev(),
        metadata.ino(),
        metadata.ctime(),
        metadata.ctime_nsec(),
    )
}

fn conflict() -> io::Error {
    io::Error::other("wallpaper.yaml changed on disk. Reopen Wallpaper before applying")
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use super::*;

    #[test]
    fn existing_wallpaper_is_enabled_by_default_but_absent_file_is_inert() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wallpaper.yaml");
        assert!(!load(&path).unwrap().enabled);

        fs::write(&path, "image: \"fixture.png\"\n").unwrap();
        assert!(load(&path).unwrap().enabled);

        fs::write(&path, "enabled: false\nimage: \"fixture.png\"\n").unwrap();
        assert!(!load(&path).unwrap().enabled);
    }

    #[test]
    fn creates_wallpaper_without_replacing_an_unexpected_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wallpaper.yaml");
        assert!(read_for_edit(&path).unwrap().is_none());

        let image = Path::new("/fixtures/first.png");
        let created = save_image(&path, None, image).unwrap();
        let config = load(&path).unwrap();
        assert!(config.enabled);
        assert_eq!(config.image.as_deref(), Some(image));

        assert!(save_image(&path, None, Path::new("/fixtures/replacement.jpg")).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), created);
    }

    #[test]
    fn preserves_quoted_and_multiline_paths_in_a_marked_document() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wallpaper.yaml");
        let mut baseline =
            "# Before the document.\n---\nimage: old.png # Keep beside the image.\n".to_owned();
        fs::write(&path, &baseline).unwrap();
        for name in [
            "123",
            "a # comment: b",
            " space ",
            "line\nbreak",
            "slash\\and\"quote",
        ] {
            let new_path = Path::new(name);
            baseline = save_image(&path, Some(&baseline), new_path).unwrap();
            assert!(baseline.contains("# Before the document."));
            assert!(baseline.contains("# Keep beside the image."));
            assert_eq!(load(&path).unwrap().image.as_deref(), Some(new_path));
        }
    }

    #[test]
    fn refuses_to_replace_a_legacy_wallpaper_with_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wallpaper.yaml");
        let original = "enabled = false\n";
        let legacy = dir.path().join("wallpaper.toml");
        fs::write(&legacy, original).unwrap();
        assert!(
            load(&path)
                .unwrap_err()
                .to_string()
                .contains("Convert them to YAML")
        );
        assert!(read_for_edit(&path).is_err());
        assert!(save_image(&path, None, Path::new("replacement.png")).is_err());
        assert!(!path.exists());
        assert_eq!(fs::read_to_string(legacy).unwrap(), original);
    }

    #[test]
    fn applies_atomically_and_preserves_user_settings_and_concurrent_edits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wallpaper.yaml");
        let original = r##"# Keep this comment.
enabled: false # Keep this one too.
image: "old.png"
fit: "contain"
background: "#112233"

outputs:
  "DP-1": "override.png"
"##;
        fs::write(&path, original).unwrap();
        let baseline = read_for_edit(&path).unwrap().unwrap();
        let mut old_file = File::open(&path).unwrap();

        let image = Path::new("/fixtures/chosen.jpg");
        let saved = save_image(&path, Some(&baseline), image).unwrap();
        let mut replaced_contents = String::new();
        old_file.read_to_string(&mut replaced_contents).unwrap();
        assert_eq!(replaced_contents, original);
        assert_eq!(fs::read_to_string(&path).unwrap(), saved);
        assert!(saved.contains("# Keep this comment."));
        assert!(saved.contains("# Keep this one too."));
        assert!(saved.contains("enabled: true"));
        let config = load(&path).unwrap();
        assert_eq!(config.image.as_deref(), Some(image));
        assert_eq!(config.fit, Fit::Contain);
        assert_eq!(config.background, Some(Rgb(0x11, 0x22, 0x33)));
        assert_eq!(config.outputs["DP-1"], Path::new("override.png"));

        let external = "# Changed by the user.\nenabled: false\n";
        fs::write(&path, external).unwrap();
        let error = save_image(&path, Some(&saved), image).unwrap_err();
        assert!(error.to_string().contains("changed on disk"));
        assert_eq!(fs::read_to_string(&path).unwrap(), external);
    }
}
