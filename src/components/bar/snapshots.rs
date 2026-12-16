use iced::{
    Color, Element, Font, Pixels, Rectangle, Size, Theme,
    advanced::{
        Layout, layout, mouse,
        renderer::{Headless, Style},
        widget::Tree,
    },
};
use iced_exwlshell::reexport::PopupPlacement;

use super::*;
use crate::{compositor, config::Rgb};

fn snapshot(
    mut element: Element<'_, Message>,
    width: u32,
    height: u32,
    scale: f32,
    inspect: impl FnOnce(Layout<'_>),
) -> Vec<u8> {
    let mut renderer = iced::Renderer::new(Font::DEFAULT, Pixels(15.0));
    let mut tree = Tree::new(element.as_widget());
    let logical = Size::new(width as f32, height as f32);
    let node = element.as_widget_mut().layout(
        &mut tree,
        &renderer,
        &layout::Limits::new(logical, logical),
    );
    inspect(Layout::new(&node));
    element.as_widget().draw(
        &tree,
        &mut renderer,
        &Theme::Dark,
        &Style {
            text_color: Color::WHITE,
        },
        Layout::new(&node),
        mouse::Cursor::Unavailable,
        &Rectangle::with_size(logical),
    );
    renderer.screenshot(
        Size::new(
            (width as f32 * scale).round() as u32,
            (height as f32 * scale).round() as u32,
        ),
        scale,
        Color::TRANSPARENT,
    )
}

fn fixture(position: Position, width: u32) -> (Bar, Id) {
    let mut config = Config::default();
    config.bar.position = position;
    config.notifications.enabled = true;
    config.clipboard.enabled = true;
    config.theme.background = Rgb(29, 47, 69);
    config.theme.surface = Rgb(58, 71, 92);
    config.theme.opacity = 1.0;
    let (mut bar, _) = Bar::new(config, Discovery::from_env(Backend::None));
    drop(bar.monitor_changed(1));
    let super::Action::OpenPanel { id, .. } = bar.update(Message::OpenPanel) else {
        panic!("panel was not requested");
    };
    assert!(bar.panel_opened(id));
    bar.resized(id, Size::new(width as f32, 36.0));
    bar.now = Some(LocalTime {
        month: Month {
            year: 2026,
            month: 12,
        },
        day: 15,
        weekday: 2,
        hour: 18,
        minute: 42,
        second: 8,
    });
    bar.workspaces = (1..=12)
        .map(|index| compositor::Workspace {
            target: Target::Niri(index),
            label: index.to_string(),
            order: index as u32,
            output: None,
            active: index == 1,
        })
        .collect();
    (bar, id)
}

#[test]
fn narrow_bar_and_calendar_render_at_mixed_output_scales() {
    for (edge, width, scale) in [(Position::Top, 284, 1.0), (Position::Bottom, 306, 1.5)] {
        let (mut bar, panel) = fixture(edge, width);
        let controls = ControlCenter::new(&Config::default());
        let background = [29, 47, 69, 255];
        let panel = snapshot(
            bar.view(panel, &controls, false).unwrap(),
            width,
            36,
            scale,
            |layout| {
                let row = layout.children().next().unwrap();
                let clock = row.children().nth(1).unwrap().bounds();
                let midpoint = clock.x + clock.width / 2.0;
                assert!(
                    (midpoint - width as f32 / 2.0).abs() <= 1.0,
                    "{edge:?} {midpoint}"
                );
            },
        );
        assert_eq!(&panel[0..4], &background);
        assert_eq!(&panel[panel.len() - 4..], &background);
        assert!(
            panel
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|&&color| color != background)
                .count()
                > 100
        );

        let Action::OpenPopup { id, settings } = bar.open_calendar() else {
            panic!("calendar popup did not open");
        };
        let PopupPlacement::Anchored { position, .. } = settings.placement else {
            panic!("calendar popup has no anchor");
        };
        assert_eq!(position.x, width as i32 / 2);
        match edge {
            Position::Top => {
                assert_eq!(position.y, 35);
                assert_eq!(settings.anchor, PopupAnchor::Bottom);
                assert_eq!(settings.gravity, PopupGravity::Bottom);
            }
            Position::Bottom => {
                assert_eq!(position.y, 0);
                assert_eq!(settings.anchor, PopupAnchor::Top);
                assert_eq!(settings.gravity, PopupGravity::Top);
            }
        }
        let calendar = snapshot(
            bar.view(id, &controls, false).unwrap(),
            CALENDAR_WIDTH,
            clock::popup_height(),
            scale,
            |_| {},
        );
        assert!(
            calendar
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|&&color| color == [58, 71, 92, 255])
                .count()
                > 1000
        );
        assert!(calendar.as_chunks::<4>().0.contains(&[136, 192, 208, 255]));
    }
}
