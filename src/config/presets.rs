use std::{
    ffi::OsStr,
    io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Deserializer, de};

use super::{Result, Theme, parse_yaml, path_error, watch};

pub(super) const DIRECTORY: &str = "themes";

pub(super) const BUNDLED: &[(&str, &str)] = &[
    ("nord.yaml", include_str!("../../themes/nord.yaml")),
    (
        "tokyo-night.yaml",
        include_str!("../../themes/tokyo-night.yaml"),
    ),
    (
        "catppuccin-mocha.yaml",
        include_str!("../../themes/catppuccin-mocha.yaml"),
    ),
    (
        "catppuccin-latte.yaml",
        include_str!("../../themes/catppuccin-latte.yaml"),
    ),
    ("dracula.yaml", include_str!("../../themes/dracula.yaml")),
    ("gruvbox.yaml", include_str!("../../themes/gruvbox.yaml")),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ThemeFile(String);

#[derive(Default)]
pub(super) enum Selection {
    #[default]
    Default,
    Inline(Theme),
    Import(ThemeFile),
}

impl<'de> Deserialize<'de> for Selection {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let mut section = serde_json::Map::<String, serde_json::Value>::deserialize(deserializer)?;
        let Some(filename) = section.remove("file") else {
            return Theme::deserialize(serde_json::Value::Object(section))
                .map(Self::Inline)
                .map_err(de::Error::custom);
        };
        if !section.is_empty() {
            return Err(de::Error::custom(
                "theme.file cannot be combined with inline theme settings",
            ));
        }
        let filename = String::deserialize(filename).map_err(de::Error::custom)?;
        let path = Path::new(&filename);
        if filename.len() > 128
            || filename.contains('\\')
            || filename.chars().any(char::is_control)
            || path.file_name() != Some(OsStr::new(&filename))
            || path.extension() != Some(OsStr::new("yaml"))
        {
            return Err(de::Error::custom(
                "theme.file must be a single .yaml filename of at most 128 bytes",
            ));
        }
        Ok(Self::Import(ThemeFile(filename)))
    }
}

pub(super) fn directory_for(config_path: &Path) -> PathBuf {
    config_path.with_file_name(DIRECTORY)
}

impl ThemeFile {
    pub(super) fn path(&self, config_path: &Path) -> PathBuf {
        directory_for(config_path).join(&self.0)
    }
}

pub(super) fn load(path: &Path) -> Result<Theme> {
    let (source, _) = watch::read_source(path, true)
        .map_err(|error| path_error(path, error))?
        .ok_or_else(|| {
            path_error(
                path,
                io::Error::new(io::ErrorKind::NotFound, "theme file not found"),
            )
        })?;
    let theme = parse_yaml(&source).map_err(|error| path_error(path, error))?;
    validate(&theme).map_err(|error| path_error(path, error))?;
    Ok(theme)
}

pub(super) fn validate(theme: &Theme) -> Result<()> {
    if theme.radius > 32 {
        return Err("theme radius must be in 0–32".into());
    }
    if !(0.0..=1.0).contains(&theme.opacity) {
        return Err("theme opacity must be in 0.0–1.0".into());
    }
    Ok(())
}
