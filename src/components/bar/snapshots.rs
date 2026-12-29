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
    config
        .bar
        .layout
        .right
        .retain(|item| *item != BarItem::Divider);
    config.notifications.enabled = true;
    config.clipboard.enabled = true;
    config.theme.background = Rgb(29, 47, 69);
    config.theme.surface = Rgb(58, 71, 92);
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
fn wheel_switching_is_routed_only_from_the_workspace_strip() {
    let (bar, panel) = fixture(Position::Top, 800);
    let controls = ControlCenter::new(&Config::default());
    let mut element = bar.view(panel, &controls, None).unwrap();
    let renderer = iced::Renderer::new(Font::DEFAULT, Pixels(15.0));
    let mut tree = Tree::new(element.as_widget());
    let size = Size::new(800.0, 36.0);
    let node =
        element
            .as_widget_mut()
            .layout(&mut tree, &renderer, &layout::Limits::new(size, size));
    let delta = iced::mouse::ScrollDelta::Lines { x: 0.0, y: -1.0 };
    let event = Event::Mouse(iced::mouse::Event::WheelScrolled { delta });
    for (x, expects_switch) in [(20.0, true), (400.0, false), (780.0, false)] {
        let mut messages = Vec::new();
        element.as_widget_mut().update(
            &mut tree,
            &event,
            Layout::new(&node),
            mouse::Cursor::Available(iced::Point::new(x, 18.0)),
            &renderer,
            &mut clipboard::Null,
            &mut Shell::new(&mut messages),
            &Rectangle::with_size(size),
        );
        assert_eq!(
            messages.iter().any(|message| matches!(
                message,
                Message::ScrollWorkspaces(iced::mouse::ScrollDelta::Lines { x: 0.0, y: -1.0 })
            )),
            expects_switch,
            "wheel at x={x}",
        );
    }
}

#[test]
fn narrow_bar_and_calendar_render_at_mixed_output_scales() {
    for (edge, width, scale) in [(Position::Top, 284, 1.0), (Position::Bottom, 306, 1.5)] {
        let (mut bar, panel) = fixture(edge, width);
        let controls = ControlCenter::new(&Config::default());
        bar.settings.layout.right = vec![
            BarItem::ControlCenter,
            BarItem::Bluetooth,
            BarItem::SessionMenu,
        ];
        drop(bar.set_bluetooth_status(Some(bluetooth::Status::Connected(1))));
        let background = [29, 47, 69, 255];
        let surface = [58, 71, 92, 255];
        let panel = snapshot(
            bar.view(panel, &controls, Some(BarItem::ControlCenter))
                .unwrap(),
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
        assert!(!panel.as_chunks::<4>().0.contains(&surface));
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
            bar.view(id, &controls, None).unwrap(),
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
                .filter(|&&color| color == surface)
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
    grouped: bool,
    click_index: Option<usize>,
) -> (Vec<Rectangle>, Vec<Message>) {
    let renderer = iced::Renderer::new(Font::DEFAULT, Pixels(15.0));
    let mut tree = Tree::new(element.as_widget());
    let node = element.as_widget_mut().layout(
        &mut tree,
        &renderer,
        &layout::Limits::new(logical, logical),
    );
    let mut children = right_controls(Layout::new(&node)).children();
    let mut controls = Vec::new();
    if grouped {
        controls.extend(
            children
                .next()
                .unwrap()
                .children()
                .map(|child| child.bounds()),
        );
    }
    controls.extend(children.map(|child| child.bounds()));
    assert_eq!(controls.len(), expected_controls);
    let mut messages = Vec::new();
    if let Some(index) = click_index {
        let cursor = mouse::Cursor::Available(controls[index].center());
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
    (controls, messages)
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
        let mut inhibitors = idle::Inhibitors::default();
        if activity_paused {
            inhibitors.add(config::IdleInhibitor::Media, Some(true));
        }
        let status = idle::Status {
            phase,
            inhibitors,
            ..Default::default()
        };
        bar.set_idle_status(status);
        controls.idle = status;
        let (bounds, messages) = inspect_right_controls(
            bar.view(id, &controls, None).unwrap(),
            logical,
            3 + usize::from(indicated),
            true,
            indicated.then_some(1),
        );
        let width = bounds[0].width;
        assert_eq!(width, *plain_controls_width.get_or_insert(width));
        if indicated {
            assert!(
                matches!(messages.as_slice(), [Message::OpenControlCenter]),
                "{phase:?}: {messages:?}"
            );
        }
    }

    // The ungrouped bar still provides the direct toggle when no inhibitor is active.
    bar.settings.layout.right = vec![
        BarItem::Wallpaper,
        BarItem::Clipboard,
        BarItem::Notifications,
        BarItem::KeepAwake,
        BarItem::SessionMenu,
    ];
    bar.set_idle_status(idle::Status {
        phase: Phase::Active,
        ..Default::default()
    });
    let (_, messages) = inspect_right_controls(
        bar.view(id, &controls, None).unwrap(),
        logical,
        4,
        false,
        Some(2),
    );
    assert!(
        matches!(messages.as_slice(), [Message::ToggleAwake(false)]),
        "{messages:?}"
    );
}

#[test]
fn placed_controls_render_in_order_and_moved_clock_opens_at_the_pointer() {
    let width = 1200;
    let (mut bar, id) = fixture(Position::Top, width);
    bar.settings.layout.left.clear();
    bar.settings.layout.middle.clear();
    bar.settings.layout.right = vec![BarItem::SessionMenu, BarItem::Divider, BarItem::Clock];
    let controls = ControlCenter::new(&Config::default());
    let logical = Size::new(width as f32, 36.0);
    let (bounds, messages) = inspect_right_controls(
        bar.view(id, &controls, None).unwrap(),
        logical,
        3,
        false,
        Some(2),
    );
    assert!(matches!(messages.as_slice(), [Message::ShowCalendar]));
    assert_eq!(bounds[1].width, 1.0);
    assert!(bounds[0].x < bounds[1].x && bounds[1].x < bounds[2].x);
    drop(bar.update(Message::HoverCursor(bounds[2].center().x)));
    let Action::OpenPopup { settings, .. } = bar.update(Message::ShowCalendar) else {
        panic!("moved calendar popup did not open");
    };
    let PopupPlacement::Anchored { position, .. } = settings.placement else {
        panic!("calendar popup has no anchor");
    };
    assert_eq!(position.x, bounds[2].center().x.round() as i32);
}

#[test]
fn notification_indicator_has_no_empty_slot_and_opens_history_in_both_states() {
    let width = 1200;
    let logical = Size::new(width as f32, 36.0);
    let (mut bar, id) = fixture(Position::Top, width);
    bar.settings.layout.right = vec![BarItem::Notifications, BarItem::SessionMenu];
    let controls = ControlCenter::new(&Config::default());

    for indicator in [
        None,
        Some(NotificationIndicator::History),
        Some(NotificationIndicator::DoNotDisturb),
        None,
    ] {
        drop(bar.set_notification_indicator(indicator));
        let (_, messages) = inspect_right_controls(
            bar.view(id, &controls, None).unwrap(),
            logical,
            1 + usize::from(indicator.is_some()),
            false,
            Some(0),
        );
        if indicator.is_some() {
            assert!(matches!(
                messages.as_slice(),
                [Message::ToggleNotifications]
            ));
        } else {
            assert!(matches!(messages.as_slice(), [Message::OpenSession]));
        }
    }
}

const TRAY_FIRST: [u8; 4] = [239, 75, 94, 255];
const TRAY_SECOND: [u8; 4] = [70, 210, 153, 255];
const TRAY_ART_SIZE: u32 = 18;
const TRAY_ART_GAP: u32 = 8;
const TRAY_INSET: u32 = 3;
const TRAY_WIDTH: u32 = TRAY_INSET * 2 + TRAY_ART_SIZE * 2 + TRAY_ART_GAP;

fn tray_pixmaps() -> Vec<TrayItem> {
    [TRAY_FIRST, TRAY_SECOND]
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
        .collect()
}

#[test]
fn session_button_stays_after_tray_in_grouped_and_ungrouped_bars() {
    let width = 1200;
    let logical = Size::new(width as f32, 36.0);
    let controls = ControlCenter::new(&Config::default());

    for (grouped, controls_count) in [(true, 3), (false, 4)] {
        let (mut bar, id) = fixture(Position::Top, width);
        if !grouped {
            bar.settings.layout.right = vec![
                BarItem::Wallpaper,
                BarItem::Clipboard,
                BarItem::Notifications,
                BarItem::KeepAwake,
                BarItem::SystemTray,
                BarItem::SessionMenu,
            ];
        }
        let (_, messages) = inspect_right_controls(
            bar.view(id, &controls, None).unwrap(),
            logical,
            controls_count,
            grouped,
            Some(controls_count - 1),
        );
        assert!(
            matches!(messages.as_slice(), [Message::OpenSession]),
            "{messages:?}"
        );

        bar.tray_items = tray_pixmaps();
        let (bounds, messages) = inspect_right_controls(
            bar.view(id, &controls, None).unwrap(),
            logical,
            controls_count + 1,
            grouped,
            Some(controls_count),
        );
        assert!(
            matches!(messages.as_slice(), [Message::OpenSession]),
            "{messages:?}"
        );
        let tray = bounds[controls_count - 1];
        let session = bounds[controls_count];
        let gap = session.x - (tray.x + tray.width);
        let spacing = bar.settings.spacing as f32;
        assert!(
            gap >= 0.0 && (gap - spacing).abs() <= 1.0,
            "grouped={grouped}: tray {tray:?} and Session {session:?} have {gap}px gap, expected {spacing}px"
        );
    }
}

#[test]
fn tray_pixmaps_share_the_bar_background_and_leave_no_empty_section() {
    let background = [29, 47, 69, 255];
    let theme = config::Theme {
        background: Rgb(background[0], background[1], background[2]),
        ..Default::default()
    };
    assert!(tray_view::section(&[], &theme, TRAY_ART_SIZE as u8).is_none());

    // Render the section alone so text metrics and neighboring buttons cannot
    // shift the pixmaps or paint over the surrounding bar background.
    let items = tray_pixmaps();
    for height in [28, 36] {
        let section = tray_view::section(&items, &theme, TRAY_ART_SIZE as u8).unwrap();
        let bar_background = container(section)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_y(Alignment::Center)
            .style(|_| style::bar(&theme, config::BarBorder::default()));
        let frame = snapshot(bar_background.into(), TRAY_WIDTH, height, 1.0, |_| {});

        let pixels = frame.as_chunks::<4>().0;
        let center = (height / 2 * TRAY_WIDTH) as usize;
        let row = &pixels[center..center + TRAY_WIDTH as usize];
        let first = row.iter().position(|pixel| *pixel == TRAY_FIRST).unwrap() as u32;
        let second = row.iter().position(|pixel| *pixel == TRAY_SECOND).unwrap() as u32;
        assert!(first.abs_diff(TRAY_INSET) <= 1);
        assert!(second.abs_diff(first + TRAY_ART_SIZE + TRAY_ART_GAP) <= 1);

        let pixel = |x, y| pixels[(y * TRAY_WIDTH + x) as usize];
        let top = (height - TRAY_ART_SIZE) / 2;
        let bottom = top + TRAY_ART_SIZE;
        for (start, color) in [(first, TRAY_FIRST), (second, TRAY_SECOND)] {
            let end = (start + TRAY_ART_SIZE) as usize;
            assert!(row[start as usize..end].iter().all(|&pixel| pixel == color));
            assert_eq!(
                row.iter().filter(|&&pixel| pixel == color).count(),
                TRAY_ART_SIZE as usize
            );
            let middle = start + TRAY_ART_SIZE / 2;
            assert_eq!(pixel(middle, top), color);
            assert_eq!(pixel(middle, bottom - 1), color);
            assert_eq!(pixel(middle, top - 1), background);
            assert_eq!(pixel(middle, bottom), background);
        }
        let gap = (first + TRAY_ART_SIZE + second) / 2;
        for x in [0, gap, TRAY_WIDTH - 1] {
            assert_eq!(row[x as usize], background, "{height}px bar at x={x}");
        }
    }
}
