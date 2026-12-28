use std::time::{Duration, Instant};

use iced::mouse::ScrollDelta;

use crate::compositor::{Target, Workspace};

const PIXELS_PER_STEP: f32 = 40.0;
const GESTURE_TIMEOUT: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Direction {
    Previous,
    Next,
}

#[derive(Default)]
pub(super) struct Scroll {
    distance: f32,
    last: Option<Instant>,
}

impl Scroll {
    pub(super) fn step(&mut self, delta: ScrollDelta, now: Instant) -> Option<Direction> {
        let axis = |x, y| if y != 0.0 { y } else { x };
        let delta = match delta {
            ScrollDelta::Lines { x, y } => axis(x, y),
            ScrollDelta::Pixels { x, y } => axis(x, y) / PIXELS_PER_STEP,
        };
        if !delta.is_finite() || delta == 0.0 {
            return None;
        }
        if self.last.is_none_or(|last| now - last >= GESTURE_TIMEOUT)
            || self.distance.signum() != delta.signum()
        {
            self.distance = 0.0;
        }
        self.last = Some(now);
        self.distance += delta.clamp(-1.0, 1.0);
        if self.distance >= 1.0 {
            self.distance -= 1.0;
            Some(Direction::Previous)
        } else if self.distance <= -1.0 {
            self.distance += 1.0;
            Some(Direction::Next)
        } else {
            None
        }
    }
}

pub(super) fn adjacent<'a>(
    workspaces: impl Iterator<Item = &'a Workspace> + Clone,
    direction: Direction,
) -> Option<Target> {
    let mut active = workspaces.clone().filter(|workspace| workspace.active);
    let current = active.next()?;
    if active.next().is_some() {
        return None;
    }
    let mut on_output = workspaces.filter(|workspace| workspace.output == current.output);
    let mut previous = None;
    for workspace in on_output.by_ref() {
        if workspace.target == current.target {
            break;
        }
        previous = Some(workspace);
    }
    match direction {
        Direction::Previous => previous,
        Direction::Next => on_output.next(),
    }
    .map(|workspace| workspace.target.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace(id: u64, output: &str, active: bool) -> Workspace {
        Workspace {
            target: Target::Niri(id),
            label: id.to_string(),
            order: 0,
            output: Some(output.into()),
            active,
        }
    }

    #[test]
    fn adjacent_respects_display_order_output_and_ends() {
        let mut workspaces = [
            workspace(21, "left", false),
            workspace(40, "right", false),
            workspace(17, "right", true),
            workspace(3, "right", false),
        ];
        assert_eq!(
            adjacent(workspaces.iter(), Direction::Previous),
            Some(Target::Niri(40))
        );
        assert_eq!(
            adjacent(workspaces.iter(), Direction::Next),
            Some(Target::Niri(3))
        );
        workspaces[2].active = false;
        workspaces[1].active = true;
        assert_eq!(adjacent(workspaces.iter(), Direction::Previous), None);
        workspaces[1].active = false;
        workspaces[3].active = true;
        assert_eq!(adjacent(workspaces.iter(), Direction::Next), None);
        workspaces[0].active = true;
        assert_eq!(adjacent(workspaces.iter(), Direction::Previous), None);
        assert_eq!(
            adjacent(
                workspaces
                    .iter()
                    .filter(|workspace| workspace.output.as_deref() == Some("right")),
                Direction::Previous,
            ),
            Some(Target::Niri(17))
        );
        workspaces[0].active = false;
        workspaces[3].active = false;
        assert_eq!(adjacent(workspaces.iter(), Direction::Next), None);
    }

    #[test]
    fn scroll_accumulates_small_updates_and_resets_between_gestures() {
        let mut scroll = Scroll::default();
        let now = Instant::now();
        let pixels = |y| ScrollDelta::Pixels { x: 0.0, y };
        let lines = |y| ScrollDelta::Lines { x: 0.0, y };
        assert_eq!(scroll.step(lines(0.5), now), None);
        assert_eq!(scroll.step(lines(0.5), now), Some(Direction::Previous));
        assert_eq!(scroll.step(pixels(-20.0), now), None);
        assert_eq!(scroll.step(pixels(20.0), now), None);
        let later = now + GESTURE_TIMEOUT;
        assert_eq!(scroll.step(pixels(20.0), later), None);
        assert_eq!(scroll.step(pixels(20.0), later), Some(Direction::Previous));
        assert_eq!(scroll.step(lines(-3.0), later), Some(Direction::Next));
        assert_eq!(
            scroll.step(ScrollDelta::Lines { x: -1.0, y: 0.0 }, later),
            Some(Direction::Next)
        );
    }
}
