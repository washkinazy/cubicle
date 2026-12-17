use iced::{
    Background, Color, Theme,
    widget::{button, container},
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

pub fn panel(config: &ThemeConfig) -> container::Style {
    container::Style::default()
        .background(color(config.surface))
        .color(color(config.foreground))
}

pub fn card(config: &ThemeConfig) -> container::Style {
    panel(config).border(iced::border::rounded(config.radius))
}

pub fn bar_control(
    config: &ThemeConfig,
    active: bool,
) -> impl Fn(&Theme, button::Status) -> button::Style + '_ {
    move |_, status| {
        let ink = match status {
            button::Status::Disabled => config.muted,
            button::Status::Active if !active => config.foreground,
            _ => config.accent,
        };
        button::Style {
            text_color: color(ink),
            ..button::Style::default()
        }
    }
}

pub fn workspace(
    config: &ThemeConfig,
    selected: bool,
) -> impl Fn(&Theme, button::Status) -> button::Style + '_ {
    move |theme, status| {
        if selected {
            return control(config, true)(theme, status);
        }
        let mut appearance = bar_control(config, false)(theme, status);
        if matches!(status, button::Status::Hovered | button::Status::Pressed) {
            appearance.background = Some(color(config.accent).scale_alpha(ACCENT_TINT).into());
            appearance.border = iced::border::rounded(config.radius);
            appearance.text_color = color(config.foreground);
        }
        appearance
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use button::Status;

    #[test]
    fn bar_controls_use_only_text_color_for_every_state() {
        let config = ThemeConfig::default();
        for (active, status, ink) in [
            (false, Status::Active, config.foreground),
            (false, Status::Hovered, config.accent),
            (false, Status::Pressed, config.accent),
            (true, Status::Active, config.accent),
            (true, Status::Hovered, config.accent),
            (true, Status::Pressed, config.accent),
            (false, Status::Disabled, config.muted),
            (true, Status::Disabled, config.muted),
        ] {
            let style = bar_control(&config, active)(&Theme::Dark, status);
            assert_eq!(
                style,
                button::Style {
                    text_color: color(ink),
                    ..button::Style::default()
                }
            );
        }
    }

    #[test]
    fn workspaces_highlight_only_selection_or_interaction() {
        let config = ThemeConfig::default();
        let idle = workspace(&config, false);
        assert_eq!(idle(&Theme::Dark, Status::Active).background, None);
        assert_eq!(idle(&Theme::Dark, Status::Disabled).background, None);
        assert!(idle(&Theme::Dark, Status::Hovered).background.is_some());
        let selected = workspace(&config, true)(&Theme::Dark, Status::Active);
        assert_eq!(selected.background, Some(color(config.accent).into()));
        assert_eq!(selected.text_color, color(config.accent_foreground));
    }
}
