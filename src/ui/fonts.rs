use std::sync::OnceLock;

use iced::{
    Alignment, Element, Font, Pixels,
    advanced::graphics::text::{cosmic_text::fontdb, font_system},
    font::{Family, Weight},
    widget::{Row, Text, container, text, text::IntoFragment},
};

use crate::config::Fonts;

use super::style::BAR_ICON_SLOT;

// Iced requires process-lifetime family names. Resolve them once at startup.
static FONTS: OnceLock<ResolvedFonts> = OnceLock::new();

struct ResolvedFonts {
    standard: Option<TextFace>,
    monospace: Option<TextFace>,
    icons: Option<IconFont>,
    standard_size: u16,
    monospace_size: u16,
    nerd_size: u16,
}

struct TextFace {
    family: String,
    weight: Weight,
}

struct IconFont {
    family: String,
    supported: Vec<Icon>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Icon {
    Launcher,
    Controls,
    Power,
    Wallpaper,
    Clipboard,
    Notifications,
    NotificationsMuted,
    KeepAwake,
    KeepAwakeTimed,
    IdlePaused,
    Idle,
    NightLight,
    NightLightPaused,
    Previous,
    Next,
    VolumeLow,
    VolumeMedium,
    VolumeHigh,
    VolumeMuted,
    Microphone,
    MicrophoneMuted,
    Brightness,
    Keyboard,
    Bluetooth,
    BluetoothOff,
    BluetoothConnected,
    WifiLow,
    WifiMedium,
    Wifi,
    Ethernet,
    NetworkOff,
}

impl Icon {
    const ALL: [Self; 31] = [
        Self::Launcher,
        Self::Controls,
        Self::Power,
        Self::Wallpaper,
        Self::Clipboard,
        Self::Notifications,
        Self::NotificationsMuted,
        Self::KeepAwake,
        Self::KeepAwakeTimed,
        Self::IdlePaused,
        Self::Idle,
        Self::NightLight,
        Self::NightLightPaused,
        Self::Previous,
        Self::Next,
        Self::VolumeLow,
        Self::VolumeMedium,
        Self::VolumeHigh,
        Self::VolumeMuted,
        Self::Microphone,
        Self::MicrophoneMuted,
        Self::Brightness,
        Self::Keyboard,
        Self::Bluetooth,
        Self::BluetoothOff,
        Self::BluetoothConnected,
        Self::WifiLow,
        Self::WifiMedium,
        Self::Wifi,
        Self::Ethernet,
        Self::NetworkOff,
    ];

    pub(crate) fn speaker(percent: u16, muted: bool) -> Self {
        if muted {
            return Self::VolumeMuted;
        }
        match percent {
            0..=33 => Self::VolumeLow,
            34..=66 => Self::VolumeMedium,
            _ => Self::VolumeHigh,
        }
    }

    // Material Design code points from the Nerd Fonts glyph registry.
    const fn glyph(self) -> char {
        match self {
            Self::Launcher => '\u{f14de}',
            Self::Controls => '\u{f062e}',
            Self::Power => '\u{f0425}',
            Self::Wallpaper => '\u{f02e9}',
            Self::Clipboard => '\u{f014d}',
            Self::Notifications => '\u{f009a}',
            Self::NotificationsMuted => '\u{f009b}',
            Self::KeepAwake => '\u{f0176}',
            Self::KeepAwakeTimed => '\u{f051b}',
            Self::IdlePaused => '\u{f03e6}',
            Self::Idle => '\u{f04b2}',
            Self::NightLight => '\u{f0594}',
            Self::NightLightPaused => '\u{f14e4}',
            Self::Previous => '\u{f0141}',
            Self::Next => '\u{f0142}',
            Self::VolumeLow => '\u{f057f}',
            Self::VolumeMedium => '\u{f0580}',
            Self::VolumeHigh => '\u{f057e}',
            Self::VolumeMuted => '\u{f0581}',
            Self::Microphone => '\u{f036c}',
            Self::MicrophoneMuted => '\u{f036d}',
            Self::Brightness => '\u{f00df}',
            Self::Keyboard => '\u{f030c}',
            Self::Bluetooth => '\u{f00af}',
            Self::BluetoothOff => '\u{f00b2}',
            Self::BluetoothConnected => '\u{f00b1}',
            Self::WifiLow => '\u{f091f}',
            Self::WifiMedium => '\u{f0922}',
            Self::Wifi => '\u{f0925}',
            Self::Ethernet => '\u{f0200}',
            Self::NetworkOff => '\u{f092d}',
        }
    }
}

pub(crate) fn initialize(config: &Fonts) -> Font {
    let fonts = FONTS.get_or_init(|| {
        let mut resolved = ResolvedFonts {
            standard: None,
            monospace: None,
            icons: None,
            standard_size: config.standard_size,
            monospace_size: config.monospace_size,
            nerd_size: config.nerd_size,
        };
        let Ok(mut system) = font_system().write() else {
            return resolved;
        };
        let raw = system.raw();
        resolved.standard = installed_text_face(raw.db(), &config.standard);
        resolved.monospace = installed_text_face(raw.db(), &config.monospace);
        resolved.icons = installed_nerd_family(raw.db(), &config.nerd).and_then(|family| {
            let id = raw.db().query(&fontdb::Query {
                families: &[fontdb::Family::Name(&family)],
                ..Default::default()
            })?;
            let font = raw.get_font(id, fontdb::Weight::NORMAL)?;
            let charmap = font.as_swash().charmap();
            let supported = Icon::ALL
                .into_iter()
                .filter(|icon| charmap.map(icon.glyph()) != 0)
                .collect();
            Some(IconFont { family, supported })
        });
        resolved
    });
    text_font(fonts.standard.as_ref(), Font::DEFAULT)
}

pub(crate) fn monospace() -> Font {
    text_font(
        FONTS.get().and_then(|fonts| fonts.monospace.as_ref()),
        Font::MONOSPACE,
    )
}

pub(crate) fn standard_size(size: u16) -> Pixels {
    scaled_size(size, |fonts| fonts.standard_size)
}

pub(crate) fn monospace_size(size: u16) -> Pixels {
    scaled_size(size, |fonts| fonts.monospace_size)
}

fn nerd_size(size: u16) -> Pixels {
    scaled_size(size, |fonts| fonts.nerd_size)
}

fn scaled_size(size: u16, role_size: impl FnOnce(&ResolvedFonts) -> u16) -> Pixels {
    let configured_size = FONTS.get().map_or(Fonts::BASE_SIZE, role_size);
    Pixels(f32::from(size) * f32::from(configured_size) / f32::from(Fonts::BASE_SIZE))
}

pub(crate) fn label<'a, Message: 'a>(
    icon: Icon,
    label: impl IntoFragment<'a>,
    size: u16,
) -> Row<'a, Message> {
    let row = Row::new().align_y(Alignment::Center).spacing(5);
    let row = if let Some(glyph) = icon_glyph(icon, size) {
        row.push(glyph)
    } else {
        row
    };
    row.push(text(label).size(standard_size(size)))
}

pub(crate) fn glyph(icon: Icon, fallback: &str, size: u16) -> Text<'_> {
    icon_glyph(icon, size).unwrap_or_else(|| text(fallback).size(standard_size(size)))
}

pub(crate) fn bar_text<'a>(label: impl IntoFragment<'a>) -> Text<'a> {
    text(label)
        .size(standard_size(Fonts::BASE_SIZE))
        .line_height(BAR_ICON_SLOT)
}

pub(crate) fn bar_glyph<'a, Message: 'a>(icon: Icon, fallback: &'a str) -> Element<'a, Message> {
    icon_font(icon).map_or_else(
        || bar_text(fallback).into(),
        |font| {
            container(
                text(icon.glyph())
                    .font(font)
                    .size(nerd_size(Fonts::BASE_SIZE))
                    .line_height(BAR_ICON_SLOT),
            )
            .center(BAR_ICON_SLOT)
            .into()
        },
    )
}

pub(crate) fn icon_glyph<'a>(icon: Icon, size: u16) -> Option<Text<'a>> {
    icon_font(icon).map(|font| text(icon.glyph()).font(font).size(nerd_size(size)))
}

pub(crate) fn glyph_size(icon: Icon, size: u16) -> Pixels {
    if icon_font(icon).is_some() {
        nerd_size(size)
    } else {
        standard_size(size)
    }
}

fn icon_font(icon: Icon) -> Option<Font> {
    let icons = FONTS.get()?.icons.as_ref()?;
    icons
        .supported
        .contains(&icon)
        .then(|| Font::with_name(&icons.family))
}

fn installed_nerd_family(database: &fontdb::Database, requested: &str) -> Option<String> {
    installed_family(database, requested).or_else(|| {
        if !requested.eq_ignore_ascii_case(Fonts::DEFAULT_NERD_FAMILY) {
            return None;
        }
        let mono_family = database
            .faces()
            .flat_map(|face| face.families.iter())
            .map(|(family, _)| family)
            .filter(|family| family.ends_with(" Nerd Font Mono"))
            .min()?;
        let stem = mono_family.strip_suffix(" Mono")?;
        Some(
            installed_family(database, &format!("{stem} Propo"))
                .unwrap_or_else(|| mono_family.clone()),
        )
    })
}

fn installed_family(database: &fontdb::Database, requested: &str) -> Option<String> {
    match requested {
        "sans-serif" | "serif" | "monospace" | "cursive" | "fantasy" => Some(requested.to_owned()),
        _ => database
            .faces()
            .flat_map(|face| face.families.iter())
            .find(|(family, _)| family.eq_ignore_ascii_case(requested))
            .map(|(family, _)| family.clone()),
    }
}

fn installed_text_face(database: &fontdb::Database, requested: &str) -> Option<TextFace> {
    if let Some(family) = installed_family(database, requested) {
        return Some(TextFace {
            family,
            weight: Weight::Normal,
        });
    }

    // Some fonts report weight-specific names to Fontconfig, but fontdb
    // groups those faces under the typographic family (Inter, for example).
    // Match the installed face's PostScript name for requests such as
    // "Inter SemiBold" and retain its weight when selecting the family.
    let name_bytes = |name: &str| {
        name.bytes()
            .filter(|byte| !byte.is_ascii_whitespace() && *byte != b'-')
            .map(|byte| byte.to_ascii_lowercase())
            .collect::<Vec<_>>()
    };
    let requested = name_bytes(requested);
    let face = database.faces().find(|face| {
        face.style == fontdb::Style::Normal
            && face.stretch == fontdb::Stretch::Normal
            && name_bytes(&face.post_script_name) == requested
    })?;
    let weight = match face.weight.0 {
        0..150 => Weight::Thin,
        150..250 => Weight::ExtraLight,
        250..350 => Weight::Light,
        350..450 => Weight::Normal,
        450..550 => Weight::Medium,
        550..650 => Weight::Semibold,
        650..750 => Weight::Bold,
        750..850 => Weight::ExtraBold,
        _ => Weight::Black,
    };
    Some(TextFace {
        family: face.families.first()?.0.clone(),
        weight,
    })
}

fn text_font(face: Option<&'static TextFace>, fallback: Font) -> Font {
    let Some(face) = face else {
        return fallback;
    };
    let family = match face.family.as_str() {
        "sans-serif" => Family::SansSerif,
        "serif" => Family::Serif,
        "monospace" => Family::Monospace,
        "cursive" => Family::Cursive,
        "fantasy" => Family::Fantasy,
        name => Family::Name(name),
    };
    Font {
        family,
        weight: face.weight,
        ..fallback
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn text_font_requests_can_select_named_weights() {
        let mut database = fontdb::Database::new();
        for (name, weight) in [
            ("Inter-Regular", fontdb::Weight::NORMAL),
            ("Inter-SemiBold", fontdb::Weight::SEMIBOLD),
        ] {
            database.push_face_info(fontdb::FaceInfo {
                id: fontdb::ID::dummy(),
                source: fontdb::Source::Binary(Arc::new(Vec::<u8>::new())),
                index: 0,
                families: vec![("Inter".into(), fontdb::Language::English_UnitedStates)],
                post_script_name: name.into(),
                style: fontdb::Style::Normal,
                weight,
                stretch: fontdb::Stretch::Normal,
                monospaced: false,
            });
        }
        let regular = installed_text_face(&database, "Inter").unwrap();
        assert_eq!(regular.family, "Inter");
        assert_eq!(regular.weight, Weight::Normal);
        let semibold = installed_text_face(&database, "Inter SemiBold").unwrap();
        assert_eq!(semibold.family, "Inter");
        assert_eq!(semibold.weight, Weight::Semibold);
        assert!(installed_text_face(&database, "Inter Bold").is_none());
    }

    #[test]
    fn missing_default_nerd_font_prefers_a_proportional_sibling() {
        let mut database = fontdb::Database::new();
        let add_family = |database: &mut fontdb::Database, family: &str| {
            database.push_face_info(fontdb::FaceInfo {
                id: fontdb::ID::dummy(),
                source: fontdb::Source::Binary(Arc::new(Vec::<u8>::new())),
                index: 0,
                families: vec![(family.into(), fontdb::Language::English_UnitedStates)],
                post_script_name: family.into(),
                style: fontdb::Style::Normal,
                weight: fontdb::Weight::NORMAL,
                stretch: fontdb::Stretch::Normal,
                monospaced: true,
            });
        };

        assert_eq!(
            installed_nerd_family(&database, Fonts::DEFAULT_NERD_FAMILY),
            None
        );
        for family in [
            "Zulu Nerd Font Mono",
            "Alpha Nerd Font",
            "Bravo Nerd Font Mono",
        ] {
            add_family(&mut database, family);
        }
        assert_eq!(
            installed_nerd_family(&database, Fonts::DEFAULT_NERD_FAMILY).as_deref(),
            Some("Bravo Nerd Font Mono"),
        );
        assert_eq!(
            installed_nerd_family(&database, "Zulu Nerd Font Mono").as_deref(),
            Some("Zulu Nerd Font Mono"),
        );
        assert_eq!(
            installed_nerd_family(&database, "Custom Missing Font"),
            None
        );
        add_family(&mut database, "Zulu Nerd Font Propo");
        assert_eq!(
            installed_nerd_family(&database, Fonts::DEFAULT_NERD_FAMILY).as_deref(),
            Some("Bravo Nerd Font Mono"),
        );
        add_family(&mut database, "Bravo Nerd Font Propo");
        assert_eq!(
            installed_nerd_family(&database, Fonts::DEFAULT_NERD_FAMILY).as_deref(),
            Some("Bravo Nerd Font Propo"),
        );
        assert_eq!(
            installed_nerd_family(&database, "Bravo Nerd Font Mono").as_deref(),
            Some("Bravo Nerd Font Mono"),
        );
        add_family(&mut database, Fonts::DEFAULT_NERD_FAMILY);
        assert_eq!(
            installed_nerd_family(&database, Fonts::DEFAULT_NERD_FAMILY).as_deref(),
            Some(Fonts::DEFAULT_NERD_FAMILY),
        );
    }

    #[test]
    fn speaker_glyph_tracks_levels_and_prioritizes_mute() {
        assert!(matches!(Icon::speaker(33, false), Icon::VolumeLow));
        assert!(matches!(Icon::speaker(34, false), Icon::VolumeMedium));
        assert!(matches!(Icon::speaker(66, false), Icon::VolumeMedium));
        assert!(matches!(Icon::speaker(67, false), Icon::VolumeHigh));
        assert!(matches!(Icon::speaker(100, true), Icon::VolumeMuted));
    }
}
