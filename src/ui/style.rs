use iced::{
    Background, Border, Color, Pixels, Theme,
    widget::{button, container, scrollable},
};

use crate::config::{BarBorder, Rgb, Theme as ThemeConfig, background_alpha};

pub(super) const ACCENT_TINT: f32 = 0.19;
pub(super) const ACTIVE_ACCENT_ALPHA: f32 = 0.82;
pub(crate) const BAR_ICON_SLOT: Pixels = Pixels(24.0);
pub(crate) const BAR_CONTROL_PADDING: [u16; 2] = [2, 2];

pub fn color(Rgb(red, green, blue): Rgb) -> Color {
    Color::from_rgb8(red, green, blue)
}

fn surface(config: &ThemeConfig, fill: Rgb, transparency: u8) -> container::Style {
    let mut background = color(fill);
    background.a = background_alpha(transparency);
    container::Style::default()
        .background(background)
        .color(color(config.foreground))
}

pub(crate) fn bar(config: &ThemeConfig, border: BarBorder) -> container::Style {
    surface(config, config.background, config.transparency.bar).border(
        Border::default()
            .width(u32::from(border.width))
            .color(color(border.color.unwrap_or(config.accent))),
    )
}

fn menu_surface(config: &ThemeConfig, fill: Rgb, transparency: u8) -> container::Style {
    surface(config, fill, transparency)
        .border(Border::default().width(1).color(color(config.accent)))
}

pub fn panel_backdrop(config: &ThemeConfig) -> container::Style {
    menu_surface(config, config.background, config.transparency.panels)
}

pub fn panel(config: &ThemeConfig) -> container::Style {
    menu_surface(config, config.surface, config.transparency.panels)
}

pub fn notification_toast(config: &ThemeConfig) -> container::Style {
    surface(config, config.surface, config.transparency.notifications)
        .border(iced::border::rounded(config.radius))
}

pub fn notification_history(config: &ThemeConfig) -> container::Style {
    menu_surface(config, config.background, config.transparency.notifications)
}

pub fn osd(config: &ThemeConfig) -> container::Style {
    surface(config, config.surface, config.transparency.osd)
}

pub fn card(config: &ThemeConfig) -> container::Style {
    surface(config, config.surface, 0).border(iced::border::rounded(config.radius))
}

pub fn panel_scrollbar() -> scrollable::Direction {
    scrollable::Direction::Vertical(
        scrollable::Scrollbar::new()
            .width(8)
            .scroller_width(4)
            .spacing(6),
    )
}

pub fn panel_scroll(
    config: &ThemeConfig,
) -> impl Fn(&Theme, scrollable::Status) -> scrollable::Style + '_ {
    move |theme, status| {
        let active = matches!(
            status,
            scrollable::Status::Hovered {
                is_vertical_scrollbar_hovered: true,
                ..
            } | scrollable::Status::Dragged {
                is_vertical_scrollbar_dragged: true,
                ..
            }
        );
        let mut style = scrollable::default(theme, status);
        style.vertical_rail.background = None;
        style.vertical_rail.border = iced::Border::default();
        style.vertical_rail.scroller.background = if active {
            color(config.accent)
        } else {
            color(config.muted).scale_alpha(0.58)
        }
        .into();
        style.vertical_rail.scroller.border = iced::border::rounded(2);
        style
    }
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
    fn surface_transparency_does_not_change_foreground_or_inner_cards() {
        use crate::config::Transparency;

        let config = ThemeConfig {
            transparency: Transparency {
                bar: 50,
                osd: 100,
                notifications: 25,
                panels: 75,
            },
            ..Default::default()
        };
        for (style, alpha) in [
            (bar(&config, BarBorder::default()), 0.50),
            (osd(&config), 0.0),
            (notification_toast(&config), 0.75),
            (notification_history(&config), 0.75),
            (panel(&config), 0.25),
            (panel_backdrop(&config), 0.25),
            (card(&config), 1.0),
        ] {
            let Some(Background::Color(background)) = style.background else {
                panic!("expected a solid surface color");
            };
            assert_eq!(background.a, alpha);
            assert_eq!(style.text_color, Some(color(config.foreground)));
        }
    }

    #[test]
    fn menus_share_a_square_accent_border_independent_of_the_bar() {
        let config = ThemeConfig {
            radius: 8,
            ..Default::default()
        };
        let menu_border = Border::default().width(1).color(color(config.accent));
        for style in [
            panel(&config),
            panel_backdrop(&config),
            notification_history(&config),
        ] {
            assert_eq!(style.border, menu_border);
        }
        assert_eq!(bar(&config, BarBorder::default()).border.width, 0.0);
        assert_eq!(card(&config).border.width, 0.0);
        assert_eq!(notification_toast(&config).border.width, 0.0);
        assert_eq!(osd(&config).border.width, 0.0);

        let custom = BarBorder {
            width: 2,
            color: Some(Rgb(17, 34, 51)),
        };
        assert_eq!(
            bar(&config, custom).border,
            Border::default().width(2).color(color(Rgb(17, 34, 51)))
        );
    }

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
