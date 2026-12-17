use std::time::Duration;

use tokio::time::Instant;

use super::NEUTRAL_KELVIN;

const DURATION: Duration = Duration::from_millis(1200);
const FRAME: Duration = Duration::from_millis(40);

pub(super) struct Fade {
    displayed: u16,
    target: u16,
    progress: Option<Progress>,
}

struct Progress {
    from: u16,
    start: Instant,
    next_frame: Instant,
}

impl Default for Fade {
    fn default() -> Self {
        Self {
            displayed: NEUTRAL_KELVIN,
            target: NEUTRAL_KELVIN,
            progress: None,
        }
    }
}

impl Fade {
    pub(super) fn sample(
        &mut self,
        now: Instant,
        target: Option<u16>,
        animate: bool,
    ) -> Option<u16> {
        let target = target.unwrap_or(NEUTRAL_KELVIN);
        if animate && target != self.target {
            self.progress = (target != self.displayed).then_some(Progress {
                from: self.displayed,
                start: now,
                next_frame: now + FRAME,
            });
        }
        self.target = target;

        match &mut self.progress {
            None => self.displayed = target,
            Some(progress) if now >= progress.start + DURATION => {
                self.displayed = target;
                self.progress = None;
            }
            Some(progress) if now >= progress.next_frame => {
                let fraction = (now - progress.start).as_secs_f64() / DURATION.as_secs_f64();
                let eased = fraction * fraction * (3. - 2. * fraction);
                let from = f64::from(progress.from);
                self.displayed = (from + (f64::from(target) - from) * eased) as u16;
                progress.next_frame = (now + FRAME).min(progress.start + DURATION);
            }
            Some(_) => {}
        }

        (self.displayed < NEUTRAL_KELVIN).then_some(self.displayed)
    }

    pub(super) fn deadline(&self) -> Option<Instant> {
        self.progress.as_ref().map(|progress| progress.next_frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fades_in_and_out_before_releasing_the_neutral_ramp() {
        let start = Instant::now();
        let mut fade = Fade::default();
        assert_eq!(fade.sample(start, Some(4500), true), None);
        assert_eq!(fade.deadline(), Some(start + FRAME));
        assert_eq!(
            fade.sample(start + DURATION / 2, Some(4500), false),
            Some(5500)
        );
        assert_eq!(fade.sample(start + DURATION, Some(4500), false), Some(4500));
        assert_eq!(fade.deadline(), None);

        let off = start + DURATION;
        assert_eq!(fade.sample(off, None, true), Some(4500));
        assert_eq!(fade.sample(off + DURATION / 2, None, false), Some(5500));
        assert_eq!(fade.sample(off + DURATION - FRAME, None, false), Some(6493));
        assert_eq!(fade.sample(off + DURATION, None, false), None);
        assert_eq!(fade.deadline(), None);
    }

    #[test]
    fn reversing_starts_from_the_last_displayed_temperature() {
        let start = Instant::now();
        let mut fade = Fade::default();
        fade.sample(start, Some(4500), true);
        let expected = Some(5500);
        let halfway = start + DURATION / 2;
        assert_eq!(fade.sample(halfway, Some(4500), false), expected);

        let off = halfway + FRAME / 2;
        assert_eq!(fade.sample(off, None, true), expected);
        assert_eq!(fade.deadline(), Some(off + FRAME));
        assert_eq!(fade.sample(off + FRAME / 2, None, false), expected);
        assert_eq!(fade.sample(off + DURATION / 2, None, false), Some(6000));
    }

    #[test]
    fn schedule_updates_keep_the_deadline_when_resuming() {
        let start = Instant::now();
        let mut fade = Fade::default();
        fade.sample(start, Some(5500), true);
        let halfway = start + DURATION / 2;
        assert_eq!(fade.sample(halfway, Some(5500), false), Some(6000));

        // A new scheduled target can arrive while fading back to the schedule.
        assert_eq!(
            fade.sample(halfway + FRAME / 2, Some(5480), false),
            Some(6000)
        );
        assert_eq!(fade.deadline(), Some(halfway + FRAME));
        assert_eq!(fade.sample(start + DURATION, Some(5480), false), Some(5480));

        // The ordinary sunset ramp does not need a separate timer or new fade.
        assert_eq!(
            fade.sample(start + DURATION + DURATION, Some(5460), false),
            Some(5460)
        );
        assert_eq!(fade.deadline(), None);
    }

    #[test]
    fn identical_targets_do_not_restart_or_create_a_fade() {
        let start = Instant::now();
        let mut fade = Fade::default();
        assert_eq!(fade.sample(start, None, true), None);
        assert_eq!(fade.deadline(), None);
        fade.sample(start, Some(4500), true);
        let repeated = start + DURATION / 2;
        assert_eq!(fade.sample(repeated, Some(4500), true), Some(5500));
        assert_eq!(fade.sample(start + DURATION, Some(4500), false), Some(4500));
        assert_eq!(fade.deadline(), None);
    }
}
