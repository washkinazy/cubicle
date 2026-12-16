use iced::{
    Background, Color, Theme,
    widget::{button, container, text_input},
};

use crate::config::{Rgb, Theme as ThemeConfig};

pub(super) const ACCENT_TINT: f32 = 0.19;
pub(super) const ACTIVE_ACCENT_ALPHA: f32 = 0.82;

pub fn color(Rgb(red, green, blue): Rgb) -> Color {
    Color::from_rgb8(red, green, blue)
}

pub fn backdrop(config: &ThemeConfig) -> container::Style {
    let mut background = color(config.background);
    background.a = config.opacity;
    container::Style::default()
        .background(background)
        .color(color(config.foreground))
}

pub fn card(config: &ThemeConfig) -> container::Style {
    container::Style::default()
        .background(color(config.surface))
        .color(color(config.foreground))
        .border(iced::border::rounded(config.radius))
}

pub fn control(
    config: &ThemeConfig,
    emphasized: bool,
) -> impl Fn(&Theme, button::Status) -> button::Style + '_ {
    move |_, status| {
        let engaged = matches!(status, button::Status::Hovered | button::Status::Pressed);
        let default = color(config.surface);
        let accent = color(config.accent);
        let (background, text_color) = match (emphasized, engaged) {
            (true, true) => (
                accent.scale_alpha(ACTIVE_ACCENT_ALPHA),
                color(config.accent_foreground),
            ),
            (true, false) => (accent, color(config.accent_foreground)),
            (false, true) => (accent.scale_alpha(ACCENT_TINT), color(config.foreground)),
            (false, false) => (default, color(config.foreground)),
        };
        button::Style {
            background: Some(Background::Color(background)),
            text_color,
            border: iced::border::rounded(config.radius),
            ..button::Style::default()
        }
    }
}

pub fn selection(config: &ThemeConfig) -> Color {
    color(config.accent).scale_alpha(ACCENT_TINT)
}

pub fn input(
    config: &ThemeConfig,
) -> impl Fn(&Theme, text_input::Status) -> text_input::Style + '_ {
    move |_, status| {
        let outline = match status {
            text_input::Status::Focused { .. } => color(config.accent),
            text_input::Status::Hovered => color(config.muted),
            _ => color(config.muted).scale_alpha(0.35),
        };
        text_input::Style {
            background: Background::Color(color(config.background)),
            border: iced::border::rounded(config.radius).color(outline).width(1),
            icon: color(config.muted),
            placeholder: color(config.muted),
            value: color(config.foreground),
            selection: selection(config),
        }
    }
}
