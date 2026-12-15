use std::{
    env, fmt, fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Deserializer, de};

const EXAMPLE: &str = include_str!("../config.example.toml");

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub compositor: Compositor,
    pub bar: Bar,
    pub modules: Modules,
    pub clock: Clock,
    pub theme: Theme,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Compositor {
    pub backend: Backend,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Backend {
    #[default]
    Auto,
    Umbriel,
    Niri,
    None,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Bar {
    pub position: Position,
    pub height: u32,
    pub reserve_space: bool,
    pub padding: u16,
    pub spacing: u32,
    pub output: Option<String>,
}

impl Default for Bar {
    fn default() -> Self {
        Self {
            position: Position::Top,
            height: 36,
            reserve_space: true,
            padding: 8,
            spacing: 6,
            output: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Position {
    Top,
    Bottom,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Modules {
    pub workspaces: bool,
    pub clock: bool,
    pub tray: bool,
}

impl Default for Modules {
    fn default() -> Self {
        Self {
            workspaces: true,
            clock: true,
            tray: true,
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Clock {
    pub show_seconds: bool,
    pub use_24_hour: bool,
}

impl Default for Clock {
    fn default() -> Self {
        Self {
            show_seconds: false,
            use_24_hour: true,
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Theme {
    pub background: Rgb,
    pub surface: Rgb,
    pub foreground: Rgb,
    pub muted: Rgb,
    pub accent: Rgb,
    pub accent_foreground: Rgb,
    pub radius: u32,
    pub opacity: f32,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            background: Rgb(0x14, 0x17, 0x1f),
            surface: Rgb(0x25, 0x2a, 0x36),
            foreground: Rgb(0xf3, 0xf5, 0xfa),
            muted: Rgb(0xad, 0xb7, 0xc9),
            accent: Rgb(0xb6, 0xdb, 0xf8),
            accent_foreground: Rgb(0x11, 0x25, 0x36),
            radius: 8,
            opacity: 0.94,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl<'de> Deserialize<'de> for Rgb {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        let digits = value
            .strip_prefix('#')
            .filter(|digits| digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or_else(|| de::Error::custom("expected a color in #RRGGBB format"))?;
        let hex = u32::from_str_radix(digits, 16).map_err(de::Error::custom)?;
        Ok(Self((hex >> 16) as u8, (hex >> 8) as u8, hex as u8))
    }
}

pub fn default_path() -> Result<PathBuf> {
    if let Some(path) = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
    {
        return Ok(path.join("cubicle/config.toml"));
    }

    let home = env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or("HOME is unavailable and XDG_CONFIG_HOME is unset or relative")?;
    Ok(home.join(".config/cubicle/config.toml"))
}

pub fn initialize(path: &Path) -> Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|err| path_error(parent, err))?;

    let mut file =
        tempfile::NamedTempFile::new_in(parent).map_err(|err| path_error(parent, err))?;
    file.write_all(EXAMPLE.as_bytes())
        .and_then(|()| file.as_file().sync_all())
        .map_err(|err| path_error(path, err))?;
    file.persist_noclobber(path)
        .map_err(|err| path_error(path, err.error))?;
    Ok(())
}

pub fn load(path: &Path, allow_missing: bool) -> Result<Config> {
    let source = match fs::read_to_string(path) {
        Ok(source) => source,
        Err(err) if allow_missing && err.kind() == io::ErrorKind::NotFound => {
            return Ok(Config::default());
        }
        Err(err) => return Err(path_error(path, err)),
    };
    parse(&source).map_err(|err| path_error(path, err))
}

pub fn parse(source: &str) -> Result<Config> {
    let config: Config = toml::from_str(source)?;
    for (field, valid, expected) in [
        (
            "bar.height",
            (28..=128).contains(&config.bar.height),
            "28–128",
        ),
        ("bar.padding", config.bar.padding <= 48, "0–48"),
        ("bar.spacing", config.bar.spacing <= 24, "0–24"),
        ("theme.radius", config.theme.radius <= 32, "0–32"),
        (
            "theme.opacity",
            (0.0..=1.0).contains(&config.theme.opacity),
            "0.0–1.0",
        ),
    ] {
        if !valid {
            return Err(format!("{field} must be in {expected}").into());
        }
    }
    if config
        .bar
        .output
        .as_ref()
        .is_some_and(|name| name.trim().is_empty())
    {
        return Err("bar.output must be a nonempty Wayland output name".into());
    }
    Ok(config)
}

fn path_error(path: &Path, error: impl fmt::Display) -> Box<dyn std::error::Error> {
    format!("{}: {error}", path.display()).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_and_empty_config_resolve_to_built_in_defaults() {
        assert_eq!(parse(EXAMPLE).unwrap(), Config::default());
        assert_eq!(parse("").unwrap(), Config::default());
    }
}
