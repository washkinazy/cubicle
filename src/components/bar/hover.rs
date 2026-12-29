use std::time::Duration;

use iced::{
    Element, Length, Task,
    advanced::text::Wrapping,
    task,
    widget::{column, container, mouse_area, text},
    window::{self, Id},
};
use iced_exwlshell::reexport::{
    Anchor, KeyboardInteractivity, Layer, LayerSize, Margin, NewLayerShellSettings, OutputOption,
};

use crate::{
    config::{Bar, Position, Theme},
    ui::{fonts, style},
};

use super::Message;

const TITLE_SIZE: u16 = 13;
const DETAIL_SIZE: u16 = 12;
const LINE_HEIGHT: f32 = 1.25;
const VERTICAL_PADDING: u16 = 5;
const HORIZONTAL_PADDING: u16 = 9;
const SPACING: f32 = 3.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    Launcher,
    Calendar,
    Controls,
    Audio,
    Idle,
    NightLight,
    Network,
    Wallpaper,
    Clipboard,
    Notifications,
    DoNotDisturb,
    Session,
    Bluetooth,
}

impl Target {
    const fn title(self) -> &'static str {
        match self {
            Self::Launcher => "Launcher",
            Self::Calendar => "Calendar",
            Self::Controls => "Control Center",
            Self::Audio => "Audio",
            Self::Idle => "Keep Awake",
            Self::NightLight => "Night Light",
            Self::Network => "Network",
            Self::Wallpaper => "Wallpaper",
            Self::Clipboard => "Clipboard history",
            Self::Notifications => "Notification history",
            Self::DoNotDisturb => "Do Not Disturb",
            Self::Session => "Session menu",
            Self::Bluetooth => "Bluetooth",
        }
    }

    const fn has_detail(self) -> bool {
        matches!(
            self,
            Self::Controls
                | Self::Audio
                | Self::Idle
                | Self::NightLight
                | Self::Bluetooth
                | Self::Network
        )
    }
}

pub(super) fn area<'a>(
    target: Target,
    content: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    mouse_area(content)
        .on_enter(Message::HoverEnter(target))
        .on_exit(Message::HoverExit(target))
        .into()
}

#[derive(Default)]
pub(super) struct Hover {
    current: Current,
    cursor_x: Option<f32>,
    revision: u64,
}

#[derive(Default)]
enum Current {
    #[default]
    Closed,
    Pending {
        target: Target,
        _timer: task::Handle,
    },
    Open {
        target: Target,
        id: Id,
    },
}

impl Hover {
    pub(super) fn cursor(&mut self, x: f32) {
        self.cursor_x = Some(x);
    }

    pub(super) fn cursor_position(&self) -> Option<f32> {
        self.cursor_x
    }

    pub(super) fn target(&self) -> Option<Target> {
        match self.current {
            Current::Closed => None,
            Current::Pending { target, .. } | Current::Open { target, .. } => Some(target),
        }
    }

    pub(super) fn id(&self) -> Option<Id> {
        match self.current {
            Current::Open { id, .. } => Some(id),
            _ => None,
        }
    }

    pub(super) fn enter(&mut self, target: Target) -> Task<Message> {
        if self.target() == Some(target) {
            return Task::none();
        }
        let close = self.dismiss();
        self.revision = self.revision.wrapping_add(1);
        let revision = self.revision;
        let (delay, handle) = Task::perform(
            async { tokio::time::sleep(Duration::from_millis(350)).await },
            move |()| Message::HoverReady(revision),
        )
        .abortable();
        self.current = Current::Pending {
            target,
            _timer: handle.abort_on_drop(),
        };
        Task::batch([close, delay])
    }

    pub(super) fn dismiss(&mut self) -> Task<Message> {
        let id = self.id();
        self.current = Current::Closed;
        id.map_or_else(Task::none, window::close)
    }

    pub(super) fn closed(&mut self, id: Id) {
        if self.id() == Some(id) {
            self.current = Current::Closed;
        }
    }

    pub(super) fn ready(
        &mut self,
        revision: u64,
        bar: &Bar,
        panel_width: f32,
        output: Option<&str>,
    ) -> Option<(Id, NewLayerShellSettings)> {
        let Current::Pending { target, .. } = self.current else {
            return None;
        };
        if revision != self.revision || panel_width <= 0.0 {
            return None;
        }
        let id = Id::unique();
        self.current = Current::Open { target, id };
        Some((
            id,
            settings(
                target,
                self.cursor_x.unwrap_or(0.0),
                bar,
                panel_width,
                output,
            ),
        ))
    }
}

fn settings(
    target: Target,
    cursor_x: f32,
    bar: &Bar,
    panel_width: f32,
    output: Option<&str>,
) -> NewLayerShellSettings {
    const GAP: i32 = 4;
    let (width, height) = tooltip_size(target, panel_width);
    let left = (cursor_x - width / 2.0)
        .clamp(0.0, (panel_width - width).max(0.0))
        .round() as i32;
    let margin = bar.height as i32 + GAP;
    let (edge, margin) = match bar.position {
        Position::Top => (
            Anchor::Top,
            Margin {
                top: margin,
                left,
                ..Margin::default()
            },
        ),
        Position::Bottom => (
            Anchor::Bottom,
            Margin {
                bottom: margin,
                left,
                ..Margin::default()
            },
        ),
    };
    NewLayerShellSettings {
        size: LayerSize::px(width as u32, height),
        layer: Layer::Overlay,
        anchor: edge | Anchor::Left,
        exclusive_zone: Some(-1),
        margin: Some(margin),
        keyboard_interactivity: KeyboardInteractivity::None,
        output_option: output.map_or(OutputOption::LastOutput, |name| {
            OutputOption::OutputName(name.to_owned())
        }),
        events_transparent: true,
        namespace: Some("cubicle-tooltip".into()),
        ..Default::default()
    }
}

fn tooltip_size(target: Target, panel_width: f32) -> (f32, u32) {
    let title = fonts::standard_size(TITLE_SIZE).0;
    let detail = fonts::standard_size(DETAIL_SIZE).0;
    let title_width = target.title().len() as f32 * title * 0.75;
    let (detail_width, detail_lines) = match target {
        Target::Bluetooth => (17.0 * detail, 1.0),
        Target::Idle => (24.0 * detail, 4.0),
        _ if target.has_detail() => (20.0 * detail, 2.0),
        _ => (0.0, 0.0),
    };
    let side_padding = 2.0 * f32::from(HORIZONTAL_PADDING);
    let width = (title_width.max(detail_width) + side_padding)
        .ceil()
        .min(panel_width.floor())
        .max(1.0);
    // Keep room for wrap on narrow outputs and leave the longer idle status
    // enough space to update while the tooltip remains under the pointer.
    let text_width = (width - side_padding).max(detail * 5.0);
    let title_rows = (title_width / text_width).ceil().max(1.0);
    let detail_rows = detail_lines * (detail_width / text_width).max(1.0);
    let mut height = title_rows * title * LINE_HEIGHT + 2.0 * f32::from(VERTICAL_PADDING);
    if detail_lines != 0.0 {
        height += SPACING + detail_rows.ceil() * detail * LINE_HEIGHT;
    }
    (width, height.ceil() as u32)
}

pub(super) fn view(target: Target, detail: Option<String>, theme: &Theme) -> Element<'_, Message> {
    let mut lines = column![
        text(target.title())
            .size(fonts::standard_size(TITLE_SIZE))
            .line_height(LINE_HEIGHT)
            .wrapping(Wrapping::WordOrGlyph)
    ]
    .spacing(SPACING);
    if let Some(detail) = detail {
        lines = lines.push(
            text(detail)
                .size(fonts::standard_size(DETAIL_SIZE))
                .line_height(LINE_HEIGHT)
                .wrapping(Wrapping::WordOrGlyph),
        );
    }
    container(lines)
        .width(Length::Fill)
        .height(Length::Fill)
        .padding([VERTICAL_PADDING, HORIZONTAL_PADDING])
        .style(move |_| style::panel(theme))
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tooltip_is_passive_and_points_inward_from_each_bar_edge() {
        for position in [Position::Top, Position::Bottom] {
            let bar = Bar {
                position,
                height: 36,
                ..Bar::default()
            };
            let tooltip = settings(Target::Session, 2.0, &bar, 900.0, Some("fixture"));
            let margin = tooltip.margin.unwrap();
            assert_eq!(margin.left, 0);
            match position {
                Position::Top => {
                    assert_eq!(tooltip.anchor, Anchor::Top | Anchor::Left);
                    assert_eq!(margin.top, 40);
                }
                Position::Bottom => {
                    assert_eq!(tooltip.anchor, Anchor::Bottom | Anchor::Left);
                    assert_eq!(margin.bottom, 40);
                }
            };
            assert!(tooltip.events_transparent);
            assert_eq!(tooltip.exclusive_zone, Some(-1));
            assert_eq!(tooltip.keyboard_interactivity, KeyboardInteractivity::None);
            assert_eq!(
                tooltip.output_option,
                OutputOption::OutputName("fixture".into())
            );
        }
    }

    #[test]
    fn tooltips_reserve_height_for_details_and_narrow_outputs() {
        let (_, title_height) = tooltip_size(Target::Session, 900.0);
        let (bluetooth_width, bluetooth_height) = tooltip_size(Target::Bluetooth, 900.0);
        let (_, idle_height) = tooltip_size(Target::Idle, 900.0);
        let (narrow_width, narrow_height) = tooltip_size(Target::Idle, 100.0);

        assert!(title_height < bluetooth_height);
        assert!(bluetooth_height < idle_height);
        assert!(bluetooth_width < tooltip_size(Target::Controls, 900.0).0);
        assert_eq!(narrow_width, 100.0);
        assert!(idle_height < narrow_height);
    }

    #[test]
    fn switching_targets_ignores_the_previous_hover_deadline() {
        let mut hover = Hover::default();
        drop(hover.enter(Target::Controls));
        drop(hover.enter(Target::Session));
        assert_eq!(hover.target(), Some(Target::Session));
        assert!(hover.ready(1, &Bar::default(), 900.0, None).is_none());
        assert!(hover.ready(2, &Bar::default(), 900.0, None).is_some());
        drop(hover.dismiss());
        assert!(hover.id().is_none());
    }
}
