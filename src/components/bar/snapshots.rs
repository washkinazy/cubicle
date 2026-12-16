use iced::{
    Color, Element, Event, Font, Pixels, Rectangle, Size, Theme,
    advanced::{
        Layout, Shell, clipboard, layout, mouse,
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
            bar.view(panel, &controls, false, false).unwrap(),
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
            bar.view(id, &controls, false, false).unwrap(),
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

fn inspect_right_controls(
    mut element: Element<'_, Message>,
    logical: Size,
    expected_controls: usize,
    click_index: Option<usize>,
) -> (f32, Vec<Message>) {
    let renderer = iced::Renderer::new(Font::DEFAULT, Pixels(15.0));
    let mut tree = Tree::new(element.as_widget());
    let node = element.as_widget_mut().layout(
        &mut tree,
        &renderer,
        &layout::Limits::new(logical, logical),
    );
    let controls: Vec<_> = right_controls(Layout::new(&node)).children().collect();
    assert_eq!(controls.len(), expected_controls);
    let controls_width = controls[0].bounds().width;
    let mut messages = Vec::new();
    if let Some(index) = click_index {
        let cursor = mouse::Cursor::Available(controls[index].bounds().center());
        let viewport = Rectangle::with_size(logical);
        for button_event in [
            mouse::Event::ButtonPressed(mouse::Button::Left),
            mouse::Event::ButtonReleased(mouse::Button::Left),
        ] {
            let mut shell = Shell::new(&mut messages);
            element.as_widget_mut().update(
                &mut tree,
                &Event::Mouse(button_event),
                Layout::new(&node),
                cursor,
                &renderer,
                &mut clipboard::Null,
                &mut shell,
                &viewport,
            );
        }
    }
    (controls_width, messages)
}

#[test]
fn grouped_idle_indicator_only_shows_active_inhibition_and_opens_controls() {
    use idle::Phase;

    let width = 1200;
    let logical = Size::new(width as f32, 36.0);
    let (mut bar, id) = fixture(Position::Top, width);
    let mut controls = ControlCenter::new(&Config::default());
    let mut plain_controls_width = None;
    for (phase, activity_paused, indicated) in [
        (Phase::Connecting, true, false),
        (Phase::Unavailable, true, false),
        (Phase::Active, false, false),
        (Phase::Idle, false, false),
        (Phase::Active, true, true),
        (Phase::Idle, true, true),
        (Phase::Awake { timed: false }, false, true),
        (Phase::Awake { timed: true }, false, true),
        (Phase::Awake { timed: true }, true, true),
    ] {
        let status = idle::Status {
            phase,
            activity_paused,
            ..Default::default()
        };
        bar.set_idle_status(status);
        controls.idle = status;
        let (width, messages) = inspect_right_controls(
            bar.view(id, &controls, false, false).unwrap(),
            logical,
            2 + usize::from(indicated),
            indicated.then_some(1),
        );
        assert_eq!(width, *plain_controls_width.get_or_insert(width));
        if indicated {
            assert!(
                matches!(messages.as_slice(), [Message::OpenControlCenter]),
                "{phase:?}: {messages:?}"
            );
        }
    }

    // The ungrouped bar still provides the direct toggle when no inhibitor is active.
    bar.settings.modules.control_center = false;
    bar.set_idle_status(idle::Status {
        phase: Phase::Active,
        ..Default::default()
    });
    let (_, messages) = inspect_right_controls(
        bar.view(id, &controls, false, false).unwrap(),
        logical,
        5,
        Some(3),
    );
    assert!(
        matches!(messages.as_slice(), [Message::ToggleAwake(false)]),
        "{messages:?}"
    );
}

#[test]
fn tray_pixmaps_share_the_bar_background_and_leave_no_empty_section() {
    let width = 1200;
    let height = 36;
    let first = [239, 75, 94, 255];
    let second = [70, 210, 153, 255];
    let background = [29, 47, 69, 255];
    let controls = ControlCenter::new(&Config::default());

    let logical = Size::new(width as f32, height as f32);
    for (grouped, controls_count) in [(true, 2), (false, 5)] {
        let (mut bar, id) = fixture(Position::Top, width);
        bar.settings.modules.control_center = grouped;
        let (_, messages) = inspect_right_controls(
            bar.view(id, &controls, false, false).unwrap(),
            logical,
            controls_count,
            Some(controls_count - 1),
        );
        assert!(
            matches!(messages.as_slice(), [Message::OpenSession]),
            "{messages:?}"
        );
        snapshot(
            bar.view(id, &controls, false, false).unwrap(),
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

        let (_, messages) = inspect_right_controls(
            bar.view(id, &controls, false, false).unwrap(),
            logical,
            controls_count + 1,
            Some(controls_count),
        );
        assert!(
            matches!(messages.as_slice(), [Message::OpenSession]),
            "{messages:?}"
        );
        let right = width - u32::from(bar.settings.padding);
        let mut group_left = 0;
        let mut group_right = 0;
        let frame = snapshot(
            bar.view(id, &controls, false, false).unwrap(),
            width,
            height,
            1.0,
            |layout| {
                let controls = right_controls(layout);
                assert_eq!(controls.children().count(), controls_count + 1);
                let group = controls
                    .children()
                    .nth(controls_count - 1)
                    .unwrap()
                    .bounds();
                let session = controls.children().last().unwrap().bounds();
                assert_eq!(group.width, (5 + 18 + 8 + 18 + 5) as f32);
                assert!(
                    (group.x + group.width + bar.settings.spacing as f32 - session.x).abs() < 0.1
                );
                assert!((session.x + session.width - right as f32).abs() < 0.1);
                group_left = group.x.floor() as u32;
                group_right = (group.x + group.width).floor() as u32;
            },
        );

        let first_x = group_left + 5;
        let second_x = first_x + 18 + 8;
        let icon_edges = [first_x, first_x + 18, second_x, second_x + 18];
        let pixels = frame.as_chunks::<4>().0;
        for y in 0..height {
            let icon_row = (9..27).contains(&y);
            for x in group_left..group_right {
                // Font metrics can put the tray at a fractional x position.
                // Rasterization may place each edge on either adjacent column.
                if icon_row && icon_edges.iter().any(|&edge| x == edge || x + 1 == edge) {
                    continue;
                }
                let expected = match (icon_row, x) {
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
