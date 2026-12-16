use std::sync::OnceLock;

use iced::{
    Alignment, Font, Pixels,
    advanced::graphics::text::{cosmic_text::fontdb, font_system},
    font::Family,
    widget::{Row, Text, text, text::IntoFragment},
};

use crate::config::Fonts;

// Iced requires process-lifetime family names. Resolve them once at startup.
static FONTS: OnceLock<ResolvedFonts> = OnceLock::new();

struct ResolvedFonts {
    standard: Option<String>,
    monospace: Option<String>,
    icons: Option<IconFont>,
    standard_size: u16,
    monospace_size: u16,
    nerd_size: u16,
}

struct IconFont {
    family: String,
    supported: Vec<Icon>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Icon {
    Launcher,
    Controls,
    Wallpaper,
    Clipboard,
    Notifications,
    Previous,
    Next,
    Volume,
    Microphone,
    Brightness,
    Keyboard,
}

impl Icon {
    const ALL: [Self; 11] = [
        Self::Launcher,
        Self::Controls,
        Self::Wallpaper,
        Self::Clipboard,
        Self::Notifications,
        Self::Previous,
        Self::Next,
        Self::Volume,
        Self::Microphone,
        Self::Brightness,
        Self::Keyboard,
    ];

    // Material Design code points from the Nerd Fonts glyph registry.
    const fn glyph(self) -> char {
        match self {
            Self::Launcher => '\u{f14de}',
            Self::Controls => '\u{f062e}',
            Self::Wallpaper => '\u{f02e9}',
            Self::Clipboard => '\u{f014d}',
            Self::Notifications => '\u{f009a}',
            Self::Previous => '\u{f0141}',
            Self::Next => '\u{f0142}',
            Self::Volume => '\u{f057e}',
            Self::Microphone => '\u{f036c}',
            Self::Brightness => '\u{f00df}',
            Self::Keyboard => '\u{f030c}',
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
        resolved.standard = installed_family(raw.db(), &config.standard);
        resolved.monospace = installed_family(raw.db(), &config.monospace);
        resolved.icons = installed_family(raw.db(), &config.nerd).and_then(|family| {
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
    text_font(fonts.standard.as_deref(), Font::DEFAULT)
}

pub(crate) fn monospace() -> Font {
    text_font(
        FONTS.get().and_then(|fonts| fonts.monospace.as_deref()),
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
    let row = if let Some(font) = icon_font(icon) {
        row.push(text(icon.glyph()).font(font).size(nerd_size(size)))
    } else {
        row
    };
    row.push(text(label).size(standard_size(size)))
}

pub(crate) fn glyph(icon: Icon, fallback: &str, size: u16) -> Text<'_> {
    match icon_font(icon) {
        Some(font) => text(icon.glyph()).font(font).size(nerd_size(size)),
        None => text(fallback).size(standard_size(size)),
    }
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

fn text_font(name: Option<&'static str>, fallback: Font) -> Font {
    let family = match name {
        Some("sans-serif") => Family::SansSerif,
        Some("serif") => Family::Serif,
        Some("monospace") => Family::Monospace,
        Some("cursive") => Family::Cursive,
        Some("fantasy") => Family::Fantasy,
        Some(name) => Family::Name(name),
        None => return fallback,
    };
    Font { family, ..fallback }
}
