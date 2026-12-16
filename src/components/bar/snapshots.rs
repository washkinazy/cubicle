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
use crate::{components::tray::Pixmap, compositor, config::Rgb};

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

fn right_controls(layout: Layout<'_>) -> Layout<'_> {
    let row = layout.children().next().unwrap();
    let right = row.children().nth(2).unwrap();
    let scrollable = right.children().next().unwrap();
    scrollable.children().next().unwrap()
}

#[test]
fn tray_pixmaps_share_the_bar_background_and_leave_no_empty_section() {
    let width = 1200;
    let height = 36;
    let first = [239, 75, 94, 255];
    let second = [70, 210, 153, 255];
    let background = [29, 47, 69, 255];
    let controls = ControlCenter::new(&Config::default());

    for (grouped, controls_count) in [(true, 1), (false, 4)] {
        let (mut bar, id) = fixture(Position::Top, width);
        bar.settings.modules.control_center = grouped;
        snapshot(
            bar.view(id, &controls, false).unwrap(),
            width,
            height,
            1.0,
            |layout| {
                let controls = right_controls(layout);
                assert_eq!(controls.children().count(), controls_count);
                let last = controls.children().last().unwrap().bounds();
                assert_eq!(
                    last.x + last.width,
                    (width - u32::from(bar.settings.padding)) as f32
                );
            },
        );

        bar.tray_items = [first, second]
            .into_iter()
            .enumerate()
            .map(|(index, color)| {
                TrayItem::new(tray::Item::pixmap_fixture(
                    index as u32 + 1,
                    Pixmap {
                        width: 32,
                        height: 32,
                        rgba: color.repeat(32 * 32),
                    },
                ))
            })
            .collect();

        let right = width - u32::from(bar.settings.padding);
        let group_left = right - (5 + 18 + 8 + 18 + 5);
        let frame = snapshot(
            bar.view(id, &controls, false).unwrap(),
            width,
            height,
            1.0,
            |layout| {
                let controls = right_controls(layout);
                assert_eq!(controls.children().count(), controls_count + 1);
                let group = controls.children().last().unwrap().bounds();
                assert_eq!(group.x, group_left as f32);
                assert_eq!(group.x + group.width, right as f32);
            },
        );

        let first_x = group_left + 5;
        let second_x = first_x + 18 + 8;
        let pixels = frame.as_chunks::<4>().0;
        for y in 0..height {
            for x in group_left..right {
                let expected = match ((9..27).contains(&y), x) {
                    (true, x) if (first_x..first_x + 18).contains(&x) => first,
                    (true, x) if (second_x..second_x + 18).contains(&x) => second,
                    _ => background,
                };
                assert_eq!(
                    pixels[(y * width + x) as usize],
                    expected,
                    "pixel ({x}, {y})"
                );
            }
        }
    }
}
