//! Where a game is between its launch and its end, going by what the watcher in `backend` sees.
//! A game without a phase doesn't run.

use crate::process::Seen;

/// The moments in it are on the window's clock.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Phase {
    /// Launched from this window, and not on screen yet. Only showing up or its runner's end
    /// changes that: what the watcher saw may be from before the launch.
    Starting(Start),
    /// There to play. `started` is when it was launched, or `None` for one found running.
    Running { started: Option<f64>, ready: f64 },
    /// An Android game without a window that is still looked after: it's about to end, or ALAS
    /// opens it again when it needs to.
    Background,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Start {
    pub(super) at: f64,
    /// How many seconds it should take, going by the last times.
    pub(super) expected: Option<f64>,
    /// What its time is kept under, going by how Waydroid was at the launch.
    pub(super) key: String,
}

impl Phase {
    /// The phase after a look at what runs, which found this about the game.
    pub(super) fn after_look(phase: Option<Phase>, seen: Option<Seen>, now: f64) -> Option<Phase> {
        match (phase, seen) {
            (Some(Phase::Starting(start)), Some(Seen::Ready)) => Some(Phase::Running { started: Some(start.at), ready: now }),
            (Some(starting @ Phase::Starting(_)), _) => Some(starting),
            (_, None) => None,
            (_, Some(Seen::Runner)) => Some(Phase::Background),
            (Some(running @ Phase::Running { .. }), Some(_)) => Some(running),
            (_, Some(_)) => Some(Phase::Running { started: None, ready: now }),
        }
    }

    /// The phase once the runner started here has ended. Whatever is seen after that goes on
    /// without it, and counts as any other game found running.
    pub(super) fn after_exit(phase: Option<Phase>, seen: Option<Seen>, now: f64) -> Option<Phase> {
        Phase::after_look(phase.filter(|p| !p.is_starting()), seen, now)
    }

    pub(super) fn is_starting(&self) -> bool {
        matches!(self, Phase::Starting(_))
    }

    pub(super) fn started(&self) -> Option<f64> {
        match self {
            Phase::Starting(start) => Some(start.at),
            Phase::Running { started, .. } => *started,
            Phase::Background => None,
        }
    }

    pub(super) fn ready(&self) -> Option<f64> {
        if let Phase::Running { ready, .. } = self { Some(*ready) } else { None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn starting() -> Option<Phase> {
        Some(Phase::Starting(Start { at: 1.0, expected: None, key: "moss".into() }))
    }

    const FOUND: Option<Phase> = Some(Phase::Running { started: None, ready: 9.0 });
    const EARLIER: Option<Phase> = Some(Phase::Running { started: Some(1.0), ready: 5.0 });

    #[test]
    fn a_start_lasts_until_the_game_shows_up() {
        for seen in [None, Some(Seen::Runner), Some(Seen::Running)] {
            assert_eq!(Phase::after_look(starting(), seen, 9.0), starting(), "{seen:?}");
        }
        assert_eq!(Phase::after_look(starting(), Some(Seen::Ready), 9.0), Some(Phase::Running { started: Some(1.0), ready: 9.0 }));
    }

    #[test]
    fn a_game_goes_from_phase_to_phase_as_it_is_seen() {
        for (phase, seen, next) in [
            (None, None, None),
            (None, Some(Seen::Runner), Some(Phase::Background)),
            (None, Some(Seen::Running), FOUND),
            (None, Some(Seen::Ready), FOUND),
            (EARLIER, None, None),
            (EARLIER, Some(Seen::Runner), Some(Phase::Background)),
            (EARLIER, Some(Seen::Running), EARLIER),
            (EARLIER, Some(Seen::Ready), EARLIER),
            (Some(Phase::Background), None, None),
            (Some(Phase::Background), Some(Seen::Runner), Some(Phase::Background)),
            (Some(Phase::Background), Some(Seen::Ready), FOUND),
        ] {
            assert_eq!(Phase::after_look(phase.clone(), seen, 9.0), next, "{phase:?} {seen:?}");
            assert_eq!(Phase::after_exit(phase.clone(), seen, 9.0), next, "{phase:?} {seen:?}, after an exit");
        }
    }

    #[test]
    fn a_start_ends_with_its_runner() {
        assert_eq!(Phase::after_exit(starting(), None, 9.0), None);
        assert_eq!(Phase::after_exit(starting(), Some(Seen::Running), 9.0), FOUND, "it goes on by itself");
        assert_eq!(Phase::after_exit(starting(), Some(Seen::Runner), 9.0), Some(Phase::Background), "another one has it");
    }
}
