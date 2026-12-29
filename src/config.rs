mod bar_layout;
mod presets;
pub(crate) mod wallpaper;
pub(crate) mod watch;

use std::{
    env, fmt, fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Deserializer, de};
use serde_saphyr::{Budget, DuplicateKeyPolicy, MergeKeyPolicy, Options};

use bar_layout::LegacyModules;
pub use bar_layout::{BarItem, BarLayout};

pub(crate) const EXAMPLE: &str = include_str!("../config.example.yaml");

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Config {
    pub compositor: Compositor,
    pub bar: Bar,
    pub(crate) appearance: Appearance,
    pub osd: Osd,
    pub notifications: Notifications,
    pub idle: Idle,
    pub lock_screen: LockScreen,
    pub night_light: NightLight,
    pub theme: Theme,
    theme_file: Option<presets::ThemeFile>,
    pub fonts: Fonts,
    pub clipboard: Clipboard,
    pub launcher: Launcher,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ConfigFile {
    compositor: Compositor,
    bar: BarFile,
    appearance: Appearance,
    modules: Option<LegacyModules>,
    clock: Option<Clock>,
    osd: Osd,
    notifications: Notifications,
    idle: Idle,
    lock_screen: LockScreen,
    night_light: NightLight,
    theme: presets::Selection,
    fonts: FontsFile,
    clipboard: Clipboard,
    launcher: Launcher,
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
    Hyprland,
    None,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Bar {
    pub position: Position,
    pub height: u32,
    pub reserve_space: bool,
    pub padding: u16,
    pub spacing: u32,
    pub(crate) border: BarBorder,
    pub(crate) tray: BarTray,
    pub output: Option<String>,
    pub layout: BarLayout,
    pub clock: Clock,
}

impl Default for Bar {
    fn default() -> Self {
        Self {
            position: Position::Top,
            height: 36,
            reserve_space: true,
            padding: 8,
            spacing: 6,
            border: BarBorder::default(),
            tray: BarTray::default(),
            output: None,
            layout: BarLayout::default(),
            clock: Clock::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct BarBorder {
    pub width: u8,
    pub color: Option<Rgb>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct BarTray {
    pub icon_size: u8,
}

impl Default for BarTray {
    fn default() -> Self {
        Self { icon_size: 18 }
    }
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct BarFile {
    position: Position,
    height: u32,
    reserve_space: bool,
    padding: u16,
    spacing: u32,
    border: BarBorder,
    tray: BarTray,
    output: Option<String>,
    left: Option<Vec<BarItem>>,
    middle: Option<Vec<BarItem>>,
    right: Option<Vec<BarItem>>,
    modules: Option<LegacyModules>,
    clock: Option<Clock>,
}

impl Default for BarFile {
    fn default() -> Self {
        let defaults = Bar::default();
        Self {
            position: defaults.position,
            height: defaults.height,
            reserve_space: defaults.reserve_space,
            padding: defaults.padding,
            spacing: defaults.spacing,
            border: defaults.border,
            tray: defaults.tray,
            output: defaults.output,
            left: None,
            middle: None,
            right: None,
            modules: None,
            clock: None,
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fonts {
    pub standard: String,
    pub monospace: String,
    pub nerd: String,
    pub standard_size: u16,
    pub monospace_size: u16,
    pub nerd_size: u16,
}

impl Fonts {
    pub(crate) const BASE_SIZE: u16 = 16;
    pub(crate) const DEFAULT_NERD_FAMILY: &str = "Symbols Nerd Font Mono";
}

impl Default for Fonts {
    fn default() -> Self {
        Self {
            standard: "sans-serif".into(),
            monospace: "monospace".into(),
            nerd: Self::DEFAULT_NERD_FAMILY.into(),
            standard_size: Self::BASE_SIZE,
            monospace_size: Self::BASE_SIZE,
            nerd_size: Self::BASE_SIZE,
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct FontsFile {
    standard: FontRoleFile,
    monospace: FontRoleFile,
    nerd: FontRoleFile,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct FontRoleFile {
    name: Option<String>,
    size: Option<u16>,
}

impl From<FontsFile> for Fonts {
    fn from(file: FontsFile) -> Self {
        let defaults = Self::default();
        Self {
            standard: file.standard.name.unwrap_or(defaults.standard),
            monospace: file.monospace.name.unwrap_or(defaults.monospace),
            nerd: file.nerd.name.unwrap_or(defaults.nerd),
            standard_size: file.standard.size.unwrap_or(defaults.standard_size),
            monospace_size: file.monospace.size.unwrap_or(defaults.monospace_size),
            nerd_size: file.nerd.size.unwrap_or(defaults.nerd_size),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Hash)]
#[serde(default, deny_unknown_fields)]
pub struct Osd {
    pub enabled: bool,
    pub volume: bool,
    pub microphone: bool,
    pub brightness: bool,
    pub lock_keys: bool,
    pub timeout_ms: u64,
    pub bottom_margin: u16,
}

impl Default for Osd {
    fn default() -> Self {
        Self {
            enabled: true,
            volume: true,
            microphone: true,
            brightness: true,
            lock_keys: true,
            timeout_ms: 1500,
            bottom_margin: 80,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Notifications {
    pub enabled: bool,
    pub placement: NotificationPlacement,
    pub timeout_ms: u64,
    pub history_limit: usize,
    pub do_not_disturb: bool,
}

impl Default for Notifications {
    fn default() -> Self {
        Self {
            enabled: true,
            placement: NotificationPlacement::default(),
            timeout_ms: 5000,
            history_limit: 50,
            do_not_disturb: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum NotificationPlacement {
    #[default]
    FollowBar,
    TopLeft,
    TopCenter,
    TopRight,
    BottomLeft,
    BottomCenter,
    BottomRight,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Appearance {
    pub transparency: Transparency,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Transparency {
    pub bar: u8,
    pub osd: u8,
    pub notifications: u8,
    pub panels: u8,
}

pub(crate) fn background_alpha(transparency: u8) -> f32 {
    f32::from(100 - transparency) / 100.0
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Idle {
    pub enabled: bool,
    pub status_seconds: u32,
    pub keep_awake_minutes: u32,
    pub timers: Option<IdleTimers>,
    pub activity: IdleActivity,
    pub logind: Option<IdleLogind>,
    pub rules: Vec<IdleRule>,
}

impl Default for Idle {
    fn default() -> Self {
        Self {
            enabled: true,
            status_seconds: 300,
            keep_awake_minutes: 30,
            timers: None,
            activity: IdleActivity::default(),
            logind: None,
            rules: Vec::new(),
        }
    }
}

impl Idle {
    pub fn inhibitors(&self) -> impl Iterator<Item = IdleInhibitor> + '_ {
        self.rules
            .iter()
            .flat_map(|rule| &rule.inhibit_when)
            .chain(
                self.timers
                    .iter()
                    .filter(|timers| timers.is_active())
                    .flat_map(|timers| &timers.inhibit_when),
            )
            .copied()
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct IdleTimers {
    pub blank_seconds: Option<u32>,
    pub lock_seconds: Option<u32>,
    pub lock_after_blank_seconds: Option<u32>,
    pub suspend_seconds: Option<u32>,
    pub inhibit_when: Vec<IdleInhibitor>,
}

impl Default for IdleTimers {
    fn default() -> Self {
        Self {
            blank_seconds: None,
            lock_seconds: None,
            lock_after_blank_seconds: None,
            suspend_seconds: None,
            inhibit_when: vec![
                IdleInhibitor::Fullscreen,
                IdleInhibitor::Playback,
                IdleInhibitor::Media,
                IdleInhibitor::Game,
            ],
        }
    }
}

impl IdleTimers {
    pub(crate) fn is_active(&self) -> bool {
        self.blank_seconds.is_some()
            || self.lock_seconds.is_some()
            || self.lock_after_blank_seconds.is_some()
            || self.suspend_seconds.is_some()
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct IdleActivity {
    pub game_app_ids: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct LockScreen {
    pub enabled: bool,
}

impl Default for LockScreen {
    fn default() -> Self {
        Self { enabled: true }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct IdleLogind {
    pub lock_unit: String,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum IdleAction {
    Lock,
    Suspend,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum IdleInhibitor {
    Playback,
    Recording,
    Media,
    Fullscreen,
    Game,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct IdleRule {
    pub seconds: u32,
    #[serde(default)]
    pub command: Vec<String>,
    pub action: Option<IdleAction>,
    #[serde(default)]
    pub resume: Vec<String>,
    #[serde(default)]
    pub inhibit_when: Vec<IdleInhibitor>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct NightLight {
    pub enabled: bool,
    pub temperature: u16,
    pub pause_on_media: bool,
    pub pause_for_fullscreen_and_games: bool,
    pub schedule: Option<NightLightSchedule>,
    pub solar: Option<NightLightSolar>,
}

impl NightLight {
    pub(crate) fn has_active_schedule(&self) -> bool {
        self.enabled && self.temperature < 6500 && (self.schedule.is_some() || self.solar.is_some())
    }
}

impl Default for NightLight {
    fn default() -> Self {
        Self {
            enabled: true,
            temperature: 4500,
            pause_on_media: true,
            pause_for_fullscreen_and_games: true,
            schedule: None,
            solar: None,
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Launcher {
    pub enabled: bool,
    pub file_roots: Vec<PathBuf>,
}

impl Default for Launcher {
    fn default() -> Self {
        Self {
            enabled: true,
            file_roots: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Clipboard {
    pub enabled: bool,
    pub history_limit: usize,
}

impl Default for Clipboard {
    fn default() -> Self {
        Self {
            enabled: true,
            history_limit: 30,
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NightLightSchedule {
    pub start: TimeOfDay,
    pub end: TimeOfDay,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SolarCoordinates {
    pub latitude: f64,
    pub longitude: f64,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(try_from = "NightLightSolarFile")]
pub enum NightLightSolar {
    Coordinates(SolarCoordinates),
    GeoClue,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NightLightSolarFile {
    source: Option<SolarLocationSource>,
    latitude: Option<f64>,
    longitude: Option<f64>,
}

#[derive(Deserialize)]
enum SolarLocationSource {
    #[serde(rename = "geoclue")]
    GeoClue,
}

impl TryFrom<NightLightSolarFile> for NightLightSolar {
    type Error = &'static str;

    fn try_from(file: NightLightSolarFile) -> std::result::Result<Self, Self::Error> {
        match (file.source, file.latitude, file.longitude) {
            (Some(SolarLocationSource::GeoClue), None, None) => Ok(Self::GeoClue),
            (Some(_), _, _) => Err("night_light.solar source and coordinates cannot be combined"),
            (None, Some(latitude), Some(longitude)) => Ok(Self::Coordinates(SolarCoordinates {
                latitude,
                longitude,
            })),
            _ => Err("night_light.solar requires latitude and longitude or source = 'geoclue'"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct TimeOfDay(u16);

impl TimeOfDay {
    pub fn minutes(self) -> u16 {
        self.0
    }
}

impl<'de> Deserialize<'de> for TimeOfDay {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        let time = || -> Option<Self> {
            match value.as_bytes() {
                [
                    h1 @ b'0'..=b'9',
                    h2 @ b'0'..=b'9',
                    b':',
                    m1 @ b'0'..=b'5',
                    m2 @ b'0'..=b'9',
                ] => {
                    let hour = (*h1 - b'0') * 10 + (*h2 - b'0');
                    let minute = (*m1 - b'0') * 10 + (*m2 - b'0');
                    (hour < 24).then(|| Self(u16::from(hour) * 60 + u16::from(minute)))
                }
                _ => None,
            }
        };
        time().ok_or_else(|| {
            de::Error::custom("expected a time between 00:00 and 23:59 in HH:MM format")
        })
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Theme {
    pub background: Rgb,
    pub surface: Rgb,
    pub foreground: Rgb,
    pub muted: Rgb,
    pub accent_source: AccentSource,
    pub accent: Rgb,
    pub accent_foreground: Rgb,
    pub radius: u32,
    // Accepted in older palettes. Background alpha now belongs to Appearance.
    pub(crate) opacity: f32,
    #[serde(skip)]
    pub(crate) transparency: Transparency,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            background: Rgb(0x2e, 0x34, 0x40),
            surface: Rgb(0x3b, 0x42, 0x52),
            foreground: Rgb(0xec, 0xef, 0xf4),
            muted: Rgb(0xd8, 0xde, 0xe9),
            accent_source: AccentSource::Configured,
            accent: Rgb(0x88, 0xc0, 0xd0),
            accent_foreground: Rgb(0x2e, 0x34, 0x40),
            radius: 0,
            opacity: 1.0,
            transparency: Transparency::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum AccentSource {
    #[default]
    Configured,
    Wallpaper,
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
        return Ok(path.join("cubicle/config.yaml"));
    }

    let home = env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or("HOME is unavailable and XDG_CONFIG_HOME is unset or relative")?;
    Ok(home.join(".config/cubicle/config.yaml"))
}

pub fn validate_settings_path(path: &Path) -> Result<()> {
    if path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("toml"))
    {
        return Err(path_error(
            path,
            "Cubicle settings use YAML. Select a YAML settings file",
        ));
    }
    Ok(())
}

// A format cutover must not cause an existing user's idle and privacy
// settings to be silently replaced with defaults.
fn check_legacy_settings(path: &Path) -> Result<()> {
    if path.extension().is_none_or(|extension| extension != "yaml") {
        return Ok(());
    }
    let old = path.with_extension("toml");
    match fs::symlink_metadata(&old) {
        Ok(_) => Err(path_error(
            path,
            format!(
                "found legacy settings at {}. Convert them to YAML before continuing",
                old.display()
            ),
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(path_error(&old, error)),
    }
}

pub fn initialize(path: &Path) -> Result<()> {
    validate_settings_path(path)?;
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => check_legacy_settings(path)?,
        Err(error) => return Err(path_error(path, error)),
        Ok(_) => {}
    }
    if path
        .file_name()
        .is_none_or(|name| name == presets::DIRECTORY)
    {
        return Err("select a main configuration filename other than themes".into());
    }

    // Publish the main template after its referenced preset has been installed.
    let themes = presets::directory_for(path);
    fs::create_dir_all(&themes).map_err(|err| path_error(&themes, err))?;
    for (filename, source) in presets::BUNDLED {
        install_missing(&themes.join(filename), source)?;
    }
    install_missing(path, EXAMPLE)
}

fn install_missing(path: &Path, source: &str) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() || metadata.is_symlink() => return Ok(()),
        Ok(_) => return Err(path_error(path, "expected a regular file or symbolic link")),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(path_error(path, err)),
    }
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut file =
        tempfile::NamedTempFile::new_in(parent).map_err(|err| path_error(parent, err))?;
    file.write_all(source.as_bytes())
        .and_then(|()| file.as_file().sync_all())
        .map_err(|err| path_error(path, err))?;
    match file.persist_noclobber(path) {
        Ok(_) => Ok(()),
        Err(err) if err.error.kind() == io::ErrorKind::AlreadyExists => {
            let metadata = fs::symlink_metadata(path).map_err(|err| path_error(path, err))?;
            if metadata.is_file() || metadata.is_symlink() {
                Ok(())
            } else {
                Err(path_error(path, "expected a regular file or symbolic link"))
            }
        }
        Err(err) => Err(path_error(path, err.error)),
    }
}

pub fn load(path: &Path, allow_missing: bool) -> Result<Config> {
    validate_settings_path(path)?;
    let mut config = match read_main(path)? {
        Some(config) => config,
        None => {
            check_legacy_settings(path)?;
            if !allow_missing {
                return Err(path_error(path, io::Error::from(io::ErrorKind::NotFound)));
            }
            Config::default()
        }
    };
    if let Some(theme_path) = config.theme_path(path) {
        config.theme = presets::load(&theme_path)?;
    }
    Ok(config)
}

fn read_main(path: &Path) -> Result<Option<Config>> {
    watch::read_source(path, true)
        .map_err(|err| path_error(path, err))?
        .map(|(source, _)| parse(&source).map_err(|err| path_error(path, err)))
        .transpose()
}

impl Config {
    pub(crate) fn surface_theme(&self) -> Theme {
        let mut theme = self.theme.clone();
        theme.transparency = self.appearance.transparency;
        theme
    }

    fn theme_path(&self, config_path: &Path) -> Option<PathBuf> {
        self.theme_file.as_ref().map(|file| file.path(config_path))
    }
}

fn parse_yaml<'de, T: Deserialize<'de>>(source: &'de str) -> Result<T> {
    if source.len() > watch::MAX_CONFIG_BYTES {
        return Err("configuration exceeds 256 KiB".into());
    }
    let mut budget = Budget::default();
    budget.max_depth = 16;
    budget.flow_nesting_limit = 16;
    budget.max_events = 32_768;
    budget.max_anchors = 0;
    budget.max_aliases = 0;
    budget.max_documents = 1;
    let mut options = Options::default();
    options.budget = Some(budget);
    options.duplicate_keys = DuplicateKeyPolicy::Error;
    options.merge_keys = MergeKeyPolicy::Error;
    options.no_schema = true;
    options.strict_booleans = true;
    options.reject_unsupported_tags = true;
    options.with_snippet = false;
    // An empty or comment-only settings file selects the documented defaults.
    let content = source.strip_prefix('\u{feff}').unwrap_or(source);
    let source = if content.lines().all(|line| {
        let line = line.trim();
        line.is_empty() || line.starts_with('#')
    }) {
        "{}"
    } else {
        source
    };
    Ok(serde_saphyr::from_str_with_options(source, options)?)
}

pub fn parse(source: &str) -> Result<Config> {
    let settings: ConfigFile = parse_yaml(source)?;
    let bar = settings.bar;
    if bar.modules.is_some() && settings.modules.is_some() {
        return Err("choose one of bar.modules and legacy modules".into());
    }
    let legacy = bar.modules.or(settings.modules);
    let has_placement = bar.left.is_some() || bar.middle.is_some() || bar.right.is_some();
    if has_placement && legacy.is_some() {
        return Err("choose bar.left, bar.middle, and bar.right or the legacy bar.modules or modules mapping".into());
    }
    let defaults = BarLayout::default();
    let layout = match legacy {
        Some(modules) => BarLayout::from_legacy(modules),
        None => BarLayout {
            left: bar.left.unwrap_or(defaults.left),
            middle: bar.middle.unwrap_or(defaults.middle),
            right: bar.right.unwrap_or(defaults.right),
        },
    };
    layout.validate()?;
    if bar.clock.is_some() && settings.clock.is_some() {
        return Err("choose one of bar.clock and legacy clock".into());
    }
    let (theme, theme_file) = match settings.theme {
        presets::Selection::Default => (Theme::default(), None),
        presets::Selection::Inline(theme) => (theme, None),
        presets::Selection::Import(file) => (Theme::default(), Some(file)),
    };
    let config = Config {
        compositor: settings.compositor,
        bar: Bar {
            position: bar.position,
            height: bar.height,
            reserve_space: bar.reserve_space,
            padding: bar.padding,
            spacing: bar.spacing,
            border: bar.border,
            tray: bar.tray,
            output: bar.output,
            layout,
            clock: bar.clock.or(settings.clock).unwrap_or_default(),
        },
        appearance: settings.appearance,
        osd: settings.osd,
        notifications: settings.notifications,
        idle: settings.idle,
        lock_screen: settings.lock_screen,
        night_light: settings.night_light,
        theme,
        theme_file,
        fonts: settings.fonts.into(),
        clipboard: settings.clipboard,
        launcher: settings.launcher,
    };
    presets::validate(&config.theme)?;
    if config.bar.border.width > 4 {
        return Err("bar.border.width must be in 0–4".into());
    }
    if !(8..=24).contains(&config.bar.tray.icon_size) {
        return Err("bar.tray.icon_size must be in 8–24".into());
    }
    let transparency = config.appearance.transparency;
    for (surface, percent) in [
        ("bar", transparency.bar),
        ("osd", transparency.osd),
        ("notifications", transparency.notifications),
        ("panels", transparency.panels),
    ] {
        if percent > 100 {
            return Err(format!("appearance.transparency.{surface} must be in 0–100").into());
        }
    }
    for (key, name) in [
        ("fonts.standard.name", &config.fonts.standard),
        ("fonts.monospace.name", &config.fonts.monospace),
        ("fonts.nerd.name", &config.fonts.nerd),
    ] {
        if name.is_empty()
            || name.len() > 128
            || name.trim() != name
            || name.chars().any(char::is_control)
        {
            return Err(
                format!("{key} must be a nonempty font family of at most 128 bytes").into(),
            );
        }
    }
    for (key, size) in [
        ("fonts.standard.size", config.fonts.standard_size),
        ("fonts.monospace.size", config.fonts.monospace_size),
        ("fonts.nerd.size", config.fonts.nerd_size),
    ] {
        if !(8..=24).contains(&size) {
            return Err(format!("{key} must be 8–24 logical pixels").into());
        }
    }
    if config.launcher.file_roots.len() > 8
        || config
            .launcher
            .file_roots
            .iter()
            .any(|path| !path.is_absolute() || path.as_os_str().as_encoded_bytes().contains(&0))
    {
        return Err("launcher.file_roots accepts up to eight absolute paths".into());
    }
    if !(2000..=6500).contains(&config.night_light.temperature) {
        return Err("night_light.temperature must be 2000–6500 Kelvin".into());
    }
    if config
        .night_light
        .schedule
        .as_ref()
        .is_some_and(|schedule| schedule.start == schedule.end)
    {
        return Err("night_light.schedule start and end must differ".into());
    }
    if config.night_light.solar.is_some() && config.night_light.schedule.is_some() {
        return Err("choose one of night_light.schedule and night_light.solar".into());
    }
    if let Some(NightLightSolar::Coordinates(solar)) = config.night_light.solar {
        if !(-90.0..=90.0).contains(&solar.latitude) {
            return Err("night_light.solar.latitude must be between -90 and 90".into());
        }
        if !(-180.0..=180.0).contains(&solar.longitude) {
            return Err("night_light.solar.longitude must be between -180 and 180".into());
        }
    }
    for (field, valid, expected) in [
        (
            "bar.height",
            (28..=128).contains(&config.bar.height),
            "28–128",
        ),
        ("bar.padding", config.bar.padding <= 48, "0–48"),
        ("bar.spacing", config.bar.spacing <= 24, "0–24"),
        (
            "osd.timeout_ms",
            (250..=10000).contains(&config.osd.timeout_ms),
            "250–10000",
        ),
        (
            "osd.bottom_margin",
            config.osd.bottom_margin <= 240,
            "0–240",
        ),
        (
            "notifications.timeout_ms",
            (1000..=30000).contains(&config.notifications.timeout_ms),
            "1000–30000",
        ),
        (
            "notifications.history_limit",
            (1..=200).contains(&config.notifications.history_limit),
            "1–200",
        ),
        (
            "idle.status_seconds",
            (1..=86400).contains(&config.idle.status_seconds),
            "1–86400",
        ),
        (
            "idle.keep_awake_minutes",
            (1..=1440).contains(&config.idle.keep_awake_minutes),
            "1–1440",
        ),
        (
            "clipboard.history_limit",
            (1..=100).contains(&config.clipboard.history_limit),
            "1–100",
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
    validate_idle_timers(&config)?;
    if config.idle.rules.len() > 32 {
        return Err("idle.rules accepts at most 32 rules".into());
    }
    if let Some(logind) = &config.idle.logind {
        let unit = &logind.lock_unit;
        if unit.len() > 255
            || unit.starts_with('-')
            || !unit
                .strip_suffix(".service")
                .is_some_and(|name| !name.is_empty())
            || !unit
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"_.:@-\\".contains(&byte))
        {
            return Err("idle.logind.lock_unit must be a valid systemd user service name".into());
        }
    }
    for (index, rule) in config.idle.rules.iter().enumerate() {
        if !(1..=86400).contains(&rule.seconds) {
            return Err(format!("idle.rules[{index}].seconds must be in 1–86400").into());
        }
        if rule.action.is_some() != rule.command.is_empty() || !valid_argv(&rule.command) {
            return Err(format!(
                "idle.rules[{index}] must specify an action or a command with a valid executable and arguments"
            )
            .into());
        }
        if rule.action.is_some() && config.idle.logind.is_none() && !config.lock_screen.enabled {
            return Err(format!(
                "idle.rules[{index}].action requires lock_screen.enabled or idle.logind.lock_unit"
            )
            .into());
        }
        if !valid_argv(&rule.resume) {
            return Err(format!(
                "idle.rules[{index}].resume must contain a valid executable and arguments"
            )
            .into());
        }
    }
    Ok(config)
}

fn validate_idle_timers(config: &Config) -> Result<()> {
    let game_app_ids = &config.idle.activity.game_app_ids;
    if game_app_ids.len() > 64
        || game_app_ids.iter().any(|id| {
            id.is_empty() || id.len() > 256 || id.trim() != id || id.chars().any(char::is_control)
        })
    {
        return Err("idle.activity.game_app_ids accepts up to 64 app IDs of 1–256 bytes".into());
    }

    let Some(timers) = &config.idle.timers else {
        return Ok(());
    };
    for (name, seconds, minimum) in [
        ("blank_seconds", timers.blank_seconds, 1),
        ("lock_seconds", timers.lock_seconds, 1),
        (
            "lock_after_blank_seconds",
            timers.lock_after_blank_seconds,
            0,
        ),
        ("suspend_seconds", timers.suspend_seconds, 1),
    ] {
        if seconds.is_some_and(|seconds| !(minimum..=86400).contains(&seconds)) {
            return Err(format!("idle.timers.{name} must be in {minimum}–86400").into());
        }
    }
    if timers.lock_seconds.is_some() && timers.lock_after_blank_seconds.is_some() {
        return Err(
            "idle.timers.lock_seconds and idle.timers.lock_after_blank_seconds cannot be used together"
                .into(),
        );
    }
    if timers.blank_seconds.is_none() && timers.lock_after_blank_seconds.is_some() {
        return Err(
            "idle.timers.lock_after_blank_seconds requires idle.timers.blank_seconds".into(),
        );
    }
    if (timers.lock_seconds.is_some()
        || timers.lock_after_blank_seconds.is_some()
        || timers.suspend_seconds.is_some())
        && config.idle.logind.is_none()
        && !config.lock_screen.enabled
    {
        return Err(
            "idle.timers lock and suspend require lock_screen.enabled or idle.logind.lock_unit"
                .into(),
        );
    }
    if let (Some(blank), Some(delay), Some(suspend)) = (
        timers.blank_seconds,
        timers.lock_after_blank_seconds,
        timers.suspend_seconds,
    ) && suspend < blank + delay
    {
        return Err(
            "idle.timers.suspend_seconds must be at or after the blank and lock deadlines".into(),
        );
    }
    Ok(())
}

fn valid_argv(argv: &[String]) -> bool {
    argv.first().is_none_or(|exe| !exe.trim().is_empty())
        && !argv.iter().any(|arg| arg.contains('\0'))
}

fn path_error(path: &Path, error: impl fmt::Display) -> Box<dyn std::error::Error> {
    format!("{}: {error}", path.display()).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surface_transparency_defaults_to_opaque_and_checks_each_percentage() {
        assert_eq!(
            parse("").unwrap().appearance.transparency,
            Transparency::default()
        );
        let config =
            parse("appearance:\n  transparency: {bar: 50, osd: 20, notifications: 100}").unwrap();
        assert_eq!(
            config.surface_theme().transparency,
            Transparency {
                bar: 50,
                osd: 20,
                notifications: 100,
                panels: 0,
            }
        );
        for surface in ["bar", "osd", "notifications", "panels"] {
            for value in ["-1", "101", "0.5"] {
                assert!(
                    parse(&format!(
                        "appearance:\n  transparency:\n    {surface}: {value}"
                    ))
                    .is_err()
                );
            }
        }
        let legacy = parse("theme: {opacity: 0.5}").unwrap();
        assert_eq!(legacy.surface_theme().transparency.bar, 0);
        assert_eq!(legacy.theme.radius, 0);
    }

    #[test]
    fn bar_border_and_tray_size_validate_independently() {
        let default = parse("").unwrap().bar;
        assert_eq!(default.border.width, 0);
        assert_eq!(default.border.color, None);
        assert_eq!(default.tray.icon_size, 18);

        let configured =
            parse("bar: {border: {width: 2, color: '#112233'}, tray: {icon_size: 24}}")
                .unwrap()
                .bar;
        assert_eq!(configured.border.width, 2);
        assert_eq!(configured.border.color, Some(Rgb(17, 34, 51)));
        assert_eq!(configured.tray.icon_size, 24);

        assert!(parse("bar: {border: {width: 5}}").is_err());
        assert!(parse("bar: {tray: {icon_size: 7}}").is_err());
        assert!(parse("bar: {tray: {icon_size: 25}}").is_err());
    }

    #[test]
    fn notification_placement_uses_kebab_case_values() {
        assert_eq!(
            parse("").unwrap().notifications.placement,
            NotificationPlacement::FollowBar
        );
        let config = parse("notifications: {placement: bottom-center}").unwrap();
        assert_eq!(
            config.notifications.placement,
            NotificationPlacement::BottomCenter
        );
        assert!(parse("notifications: {placement: center}").is_err());
    }

    #[test]
    fn initialized_config_includes_idle_and_night_light_schedules() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("config.yaml");
        initialize(&path).unwrap();
        let example = load(&path, false).unwrap();
        assert!(example.theme_file.is_some());
        for (name, _) in presets::BUNDLED {
            presets::load(&presets::directory_for(&path).join(name)).unwrap();
        }
        assert_eq!(
            example.idle.timers,
            Some(IdleTimers {
                blank_seconds: Some(900),
                lock_seconds: Some(960),
                suspend_seconds: Some(1800),
                ..IdleTimers::default()
            })
        );
        assert_eq!(example.night_light.solar, Some(NightLightSolar::GeoClue));
        assert!(example.night_light.schedule.is_none());
        let empty = parse("").unwrap();
        for layout in [&example.bar.layout, &empty.bar.layout] {
            assert!(!layout.contains(BarItem::Launcher));
            assert!(layout.right.contains(&BarItem::Clipboard));
            assert!(layout.right.contains(&BarItem::Notifications));
        }

        assert!(empty.idle.timers.is_none());
        assert!(empty.night_light.solar.is_none());
        assert!(empty.night_light.schedule.is_none());
    }

    #[test]
    fn yaml_settings_reject_ambiguous_and_unbounded_documents() {
        for invalid in [
            "bar: {height: 44, height: 48}",
            "bar: &size {height: 44}",
            "bar: *size",
            "bar: {<<: {height: 44}}",
            "bar: !env {height: 44}",
            "bar: {reserve_space: yes}",
            "---\nbar: {height: 44}\n---\nbar: {height: 48}",
            "[bar]\nheight = 44",
            "bar: {modules: {tray: false}}\nmodules: {tray: true}\n",
            "bar: {clock: {show_seconds: true}}\nclock: {show_seconds: false}\n",
            "theme: {file: custom.yaml, background: '#123456'}",
            "theme: {file: ../custom.yaml}",
            "theme: {file: /tmp/custom.yaml}",
        ] {
            assert!(parse(invalid).is_err(), "{invalid}");
        }
        assert!(parse(&" ".repeat(watch::MAX_CONFIG_BYTES + 1)).is_err());
        assert_eq!(parse("# Defaults\n").unwrap(), Config::default());
    }

    #[test]
    fn feature_switches_default_on_and_accept_explicit_false() {
        let flags = |config: Config| {
            [
                config.osd.enabled,
                config.notifications.enabled,
                config.idle.enabled,
                config.lock_screen.enabled,
                config.night_light.enabled,
                config.clipboard.enabled,
                config.launcher.enabled,
            ]
        };
        assert_eq!(flags(parse("").unwrap()), [true; 7]);
        assert_eq!(flags(parse(EXAMPLE).unwrap()), [true; 7]);
        let off = [
            "osd",
            "notifications",
            "idle",
            "lock_screen",
            "night_light",
            "clipboard",
            "launcher",
        ]
        .map(|feature| format!("{feature}: {{enabled: false}}\n"))
        .concat();
        assert_eq!(flags(parse(&off).unwrap()), [false; 7]);
    }

    #[test]
    fn placement_is_ordered_and_defaults_only_omitted_regions() {
        let defaults = BarLayout::default();
        assert_eq!(parse("").unwrap().bar.layout, defaults);
        let placed = parse(
            "bar: {left: [], right: [\"session-menu\", \"|\", \"workspaces\", \"|\", \"audio\"]}\n",
        )
        .unwrap()
        .bar
        .layout;
        assert!(placed.left.is_empty());
        assert_eq!(placed.middle, defaults.middle);
        assert_eq!(
            placed.right,
            [
                BarItem::SessionMenu,
                BarItem::Divider,
                BarItem::Workspaces,
                BarItem::Divider,
                BarItem::Audio
            ]
        );
        assert!(!placed.contains(BarItem::ControlCenter));
        assert!(placed.contains(BarItem::Clock));

        for (source, diagnostic) in [
            (
                "bar: {left: [\"clock\"]}\n",
                "place the bar module 'clock' only once",
            ),
            (
                "bar: {right: [\"audio\", \"audio\"]}\n",
                "place the bar module 'audio' only once",
            ),
            ("bar: {left: [\"unknown\"]}\n", "unknown"),
            (
                "bar: {left: [], modules: {clock: false}}\n",
                "legacy bar.modules",
            ),
            (
                "bar: {right: []}\nmodules: {workspaces: false}\n",
                "legacy bar.modules",
            ),
        ] {
            let error = parse(source).unwrap_err().to_string();
            assert!(error.contains(diagnostic), "{error}");
        }
    }

    #[test]
    fn legacy_modules_preserve_ungrouped_controls_and_disabled_modules() {
        let grouped = parse("bar: {modules: {control_center: true}}").unwrap();
        assert!(grouped.bar.layout.contains(BarItem::Clipboard));
        assert!(grouped.bar.layout.contains(BarItem::Notifications));

        let source = "{workspaces: false, tray: false, control_center: false, bluetooth: false}";
        for config in [
            format!("modules: {source}"),
            format!("bar: {{modules: {source}}}"),
        ] {
            let layout = parse(&config).unwrap().bar.layout;
            assert_eq!(layout.left, [BarItem::Launcher]);
            assert_eq!(layout.middle, [BarItem::Clock]);
            assert_eq!(
                layout.right,
                [
                    BarItem::Wallpaper,
                    BarItem::Clipboard,
                    BarItem::NightLight,
                    BarItem::Notifications,
                    BarItem::KeepAwake,
                    BarItem::Audio,
                    BarItem::Network,
                    BarItem::SessionMenu,
                ]
            );
        }
    }

    #[test]
    fn nested_fonts_use_independent_defaults() {
        let fonts = parse(
            "fonts:\n  standard: {name: Inter SemiBold, size: 8}\n  monospace: {name: JetBrainsMono Nerd Font Mono}\n  nerd: {size: 24}\n",
        )
        .unwrap()
        .fonts;
        assert_eq!(fonts.standard, "Inter SemiBold");
        assert_eq!(fonts.monospace, "JetBrainsMono Nerd Font Mono");
        assert_eq!(fonts.nerd, Fonts::DEFAULT_NERD_FAMILY);
        assert_eq!(
            (fonts.standard_size, fonts.monospace_size, fonts.nerd_size),
            (8, 16, 24)
        );
        assert_eq!(
            parse("fonts: {standard: {}}\n").unwrap().fonts,
            Fonts::default()
        );
    }

    #[test]
    fn nested_fonts_validate_names_and_sizes() {
        for role in ["standard", "monospace", "nerd"] {
            for size in [7, 25] {
                let error = parse(&format!("fonts:\n  {role}: {{size: {size}}}"))
                    .unwrap_err()
                    .to_string();
                assert!(
                    error.contains(&format!("fonts.{role}.size must be 8–24")),
                    "{error}"
                );
            }
            let error = parse(&format!("fonts:\n  {role}: {{name: \"\"}}"))
                .unwrap_err()
                .to_string();
            assert!(
                error.contains(&format!("fonts.{role}.name must be")),
                "{error}"
            );
        }
    }

    #[test]
    fn fonts_reject_legacy_flat_and_invalid_nested_settings() {
        for role in ["standard", "monospace", "nerd"] {
            assert!(parse(&format!("fonts:\n  {role}: Inter\n")).is_err());
            assert!(parse(&format!("fonts:\n  {role}_size: 16\n")).is_err());
        }
        for invalid in [
            "fonts: {heading: {name: Inter}}",
            "fonts: {standard: {family: Inter}}",
            "fonts: {standard: {name: Inter, name: Cantarell}}",
            "fonts: {standard: {size: 16, size: 18}}",
        ] {
            assert!(parse(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn solar_night_light_validates_its_location_and_excludes_fixed_schedules() {
        let solar = "night_light: {solar: {latitude: -90, longitude: 180}}\n";
        let config = parse(solar).unwrap();
        assert_eq!(
            config.night_light.solar,
            Some(NightLightSolar::Coordinates(SolarCoordinates {
                latitude: -90.0,
                longitude: 180.0,
            }))
        );
        assert!(config.night_light.schedule.is_none());

        let geoclue = "night_light: {solar: {source: \"geoclue\"}}\n";
        assert_eq!(
            parse(geoclue).unwrap().night_light.solar,
            Some(NightLightSolar::GeoClue)
        );

        let fixed = "night_light: {schedule: {start: \"21:00\", end: \"07:00\"}}\n";
        assert!(parse(fixed).unwrap().night_light.solar.is_none());
        assert!(parse("night_light: {schedule: {start: \"21:00\", end: \"07:00\"}, solar: {latitude: 0, longitude: 0}}").is_err());
        assert!(parse("night_light: {schedule: {start: \"21:00\", end: \"07:00\"}, solar: {source: geoclue}}").is_err());

        for location in [
            "",
            "latitude: 0",
            "longitude: 0",
            "latitude: -90.1, longitude: 0",
            "latitude: 90.1, longitude: 0",
            "latitude: 0, longitude: -180.1",
            "latitude: 0, longitude: 180.1",
            "latitude: .nan, longitude: 0",
            "latitude: 0, longitude: .inf",
            "source: 'other'",
            "source: 'geoclue', latitude: 0",
            "source: 'geoclue', latitude: 0, longitude: 0",
        ] {
            assert!(
                parse(&format!("night_light: {{solar: {{{location}}}}}")).is_err(),
                "{location}"
            );
        }
    }

    #[test]
    fn idle_configuration_tracks_by_default_and_accepts_independent_timers() {
        let idle = parse("bar: {height: 40}\n").unwrap().idle;
        assert!(idle.enabled);
        assert_eq!(idle.status_seconds, 300);
        assert_eq!(idle.keep_awake_minutes, 30);
        assert!(idle.rules.is_empty());

        let idle = parse(
            "idle: {status_seconds: 1, keep_awake_minutes: 1440, rules: [{seconds: 86400, command: [\"true\", \"two words\"]}]}\n",
        )
        .unwrap()
        .idle;
        assert_eq!(idle.rules[0].command, ["true", "two words"]);
        assert!(idle.rules[0].resume.is_empty());

        let idle = parse(
            "idle:
  timers: {suspend_seconds: 60, lock_seconds: 90, blank_seconds: 180, inhibit_when: []}
  activity: {game_app_ids: ['fixture.game']}",
        )
        .unwrap()
        .idle;
        assert!(idle.timers.unwrap().inhibit_when.is_empty());
        assert_eq!(idle.activity.game_app_ids, ["fixture.game"]);

        for settings in [
            "timers: {blank_seconds: 900}",
            "timers: {suspend_seconds: 1800}",
            "timers: {lock_seconds: 60}",
            "timers: {blank_seconds: 900, lock_after_blank_seconds: 0, suspend_seconds: 900}",
        ] {
            assert!(parse(&format!("idle:\n  {settings}")).is_ok(), "{settings}");
        }
    }

    #[test]
    fn idle_configuration_rejects_invalid_deadlines_and_commands() {
        for settings in [
            "status_seconds: 0",
            "status_seconds: 86401",
            "keep_awake_minutes: 0",
            "keep_awake_minutes: 1441",
        ] {
            assert!(
                parse(&format!("idle: {{{settings}}}")).is_err(),
                "{settings}"
            );
        }

        for settings in [
            "seconds: 0, command: ['true']",
            "seconds: 86401, command: ['true']",
            "seconds: 1, command: []",
            "seconds: 1, command: ['  ']",
            "seconds: 1, command: ['true'], resume: ['']",
            "seconds: 1, command: ['true', \"\\u0000\"]",
        ] {
            assert!(
                parse(&format!("idle: {{rules: [{{{settings}}}]}}")).is_err(),
                "{settings}"
            );
        }

        let rule = "    - {seconds: 600, command: ['true']}\n";
        assert!(parse(&format!("idle:\n  rules:\n{}", rule.repeat(32))).is_ok());
        assert!(parse(&format!("idle:\n  rules:\n{}", rule.repeat(33))).is_err());

        for (settings, diagnostic) in [
            ("timers: {lock_seconds: 0}", "lock_seconds must be in"),
            ("timers: {lock_seconds: 86401}", "lock_seconds must be in"),
            ("timers: {blank_seconds: 0}", "blank_seconds must be in"),
            (
                "timers: {blank_seconds: 60, lock_seconds: 90, lock_after_blank_seconds: 30}",
                "cannot be used together",
            ),
            (
                "timers: {lock_after_blank_seconds: 0}",
                "requires idle.timers.blank_seconds",
            ),
            (
                "timers: {blank_seconds: 10, lock_after_blank_seconds: 15, suspend_seconds: 24}",
                "blank and lock deadlines",
            ),
            ("activity: {game_app_ids: ['']}", "game_app_ids"),
        ] {
            let error = parse(&format!("idle:\n  {settings}")).unwrap_err();
            assert!(error.to_string().contains(diagnostic), "{error}");
        }
    }

    #[test]
    fn idle_configuration_validates_actions_and_safeguards() {
        let lock = "idle:\n  logind: {lock_unit: wm-lock.service}\n";
        let rule = "  rules:\n    - seconds: 60\n";
        let config = parse(&format!(
            "{lock}{rule}      action: suspend\n      inhibit_when: [playback, recording, media]"
        ))
        .unwrap();
        assert_eq!(config.idle.rules[0].action, Some(IdleAction::Suspend));
        assert_eq!(
            config.idle.rules[0].inhibit_when,
            [
                IdleInhibitor::Playback,
                IdleInhibitor::Recording,
                IdleInhibitor::Media
            ]
        );

        for invalid in [
            format!("lock_screen: {{enabled: false}}\nidle:\n{rule}      action: lock"),
            format!("{lock}{rule}      action: lock\n      command: ['true']"),
            format!("{lock}{rule}      action: suspend\n      inhibit_when: [video]"),
            "idle: {logind: {lock_unit: '-invalid.service'}}".into(),
            "idle: {logind: {lock_unit: wm-lock.target}}".into(),
        ] {
            assert!(parse(&invalid).is_err(), "{invalid}");
        }

        for stage in ["lock_seconds", "suspend_seconds"] {
            let error = parse(&format!(
                "lock_screen: {{enabled: false}}\nidle: {{timers: {{{stage}: 5}}}}"
            ))
            .unwrap_err();
            assert!(error.to_string().contains("lock_screen.enabled"), "{error}");
        }
    }

    #[test]
    fn osd_configuration_is_optional_and_defaults_independently() {
        let old_config = parse("bar: {height: 44}\n").unwrap();
        assert_eq!(old_config.bar.height, 44);
        assert_eq!(old_config.osd, Osd::default());

        let config = parse("osd: {enabled: false, lock_keys: false}\n").unwrap();
        assert!(!config.osd.enabled);
        assert!(!config.osd.lock_keys);
        assert!(config.osd.volume);
        assert!(config.osd.brightness);
        assert_eq!(config.osd.timeout_ms, 1500);
        assert_eq!(config.osd.bottom_margin, 80);
    }

    #[test]
    fn osd_configuration_enforces_timeout_and_margin_limits() {
        for (timeout, margin) in [(250, 0), (10_000, 240)] {
            assert!(
                parse(&format!(
                    "osd: {{timeout_ms: {timeout}, bottom_margin: {margin}}}"
                ))
                .is_ok()
            );
        }
        for settings in ["timeout_ms: 249", "timeout_ms: 10001", "bottom_margin: 241"] {
            assert!(
                parse(&format!("osd: {{{settings}}}")).is_err(),
                "{settings}"
            );
        }
    }
}
