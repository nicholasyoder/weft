//! Clip events (ADR-0100): named moments of a clip, a foot coming down or a
//! hand letting go, reported the tick the clip passes them.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// A named moment of a clip, in an `Animator`'s `events`: `at` is how far
/// through the clip it is, 0 to 1.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClipEvent {
    pub name: String,
    pub at: f32,
}

/// A [`ClipEvent`] passed this tick.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FiredEvent {
    pub name: String,
    /// The clip it's a moment of, by name.
    pub clip: String,
    /// How much of the pose that clip was, 0 to 1.
    pub weight: f32,
}

/// The last time an event of a name fired, while that's recent enough to
/// matter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecentEvent {
    pub name: String,
    pub clip: String,
    /// Seconds since.
    pub ago: f32,
}

/// What an [`crate::Animator`] with `events` passed this tick, written on
/// its entity by `animation_step` every tick: a system after "animation"
/// reads `fired` the same tick, a script the tick after.
///
/// Each pass of a clip over an event fires it once, however the ticks
/// fall. While clips are mixed, by a crossfade or a blend, each fires its
/// own from a quarter of the pose up, but an event of the same name from
/// another clip within 0.2 s of one is the same moment seen twice, and
/// doesn't fire again.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationEvents {
    pub fired: Vec<FiredEvent>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent: Vec<RecentEvent>,
}

/// The least share of the pose a clip fires its events from.
const LEAST_WEIGHT: f32 = 0.25;
/// Seconds within which another clip's event of the same name is the same
/// moment.
const SAME_MOMENT: f32 = 0.2;

/// What one clip played this tick.
#[derive(Debug, Clone)]
pub(crate) struct Pass {
    pub(crate) clip: String,
    /// How far through it was and is, 0 to 1.
    pub(crate) before: f32,
    pub(crate) after: f32,
    /// How many times it went round, negative backwards.
    pub(crate) wraps: i64,
    pub(crate) backward: bool,
    pub(crate) weight: f32,
    /// Seconds it had been playing by the end of the tick.
    pub(crate) playing_for: f32,
}

impl Pass {
    /// Whether it went over `at`. A tick covers from where it began up to
    /// but not including where it ended, which the next one begins with,
    /// so no event is passed twice or missed; a clip that has stopped at
    /// its end has passed that too.
    fn over(&self, at: f32) -> bool {
        let (from, to) = if self.backward {
            (self.after, self.before)
        } else {
            (self.before, self.after)
        };
        match self.wraps.abs() {
            // Round again: a loop's end is its start.
            0 => (from <= at && at < to) || (at >= 1.0 && to >= 1.0 && from < 1.0),
            1 => {
                let at = if at >= 1.0 { 0.0 } else { at };
                at >= from || at < to
            }
            _ => true,
        }
    }
}

impl AnimationEvents {
    /// This tick's events, of `table`, for what each clip in the pose
    /// played.
    pub(crate) fn step(
        &mut self,
        table: &BTreeMap<String, Vec<ClipEvent>>,
        mut passes: Vec<Pass>,
        dt: f32,
    ) {
        self.fired.clear();
        for recent in &mut self.recent {
            recent.ago += dt;
        }
        self.recent.retain(|r| r.ago < SAME_MOMENT);
        // Passed in one tick by two clips, it's the heavier one's.
        passes.sort_by(|a, b| b.weight.total_cmp(&a.weight));
        for pass in passes.iter().filter(|p| p.weight >= LEAST_WEIGHT) {
            for event in table.get(&pass.clip).into_iter().flatten() {
                if !pass.over(event.at) {
                    continue;
                }
                // Its own last pass is another moment; a clip's, or this
                // clip's from before it was started again, is this one.
                let same = self.recent.iter().any(|r| {
                    r.name == event.name
                        && (r.clip != pass.clip || r.ago == 0.0 || r.ago > pass.playing_for)
                });
                if same {
                    continue;
                }
                self.fired.push(FiredEvent {
                    name: event.name.clone(),
                    clip: pass.clip.clone(),
                    weight: pass.weight,
                });
                self.recent.retain(|r| r.name != event.name);
                self.recent.push(RecentEvent {
                    name: event.name.clone(),
                    clip: pass.clip.clone(),
                    ago: 0.0,
                });
            }
        }
    }
}

/// What a scene's `events` are checked for at load.
pub(crate) fn validate(table: &BTreeMap<String, Vec<ClipEvent>>) -> Result<(), String> {
    for (clip, events) in table {
        for event in events {
            if event.name.is_empty() {
                return Err(format!("events.{clip} has an event with an empty name"));
            }
            if !(0.0..=1.0).contains(&event.at) {
                return Err(format!(
                    "events.{clip}: '{}' is at {}, which must be from 0 (the clip's start) to 1 \
                     (its end)",
                    event.name, event.at
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f32 = 1.0 / 60.0;

    fn table() -> BTreeMap<String, Vec<ClipEvent>> {
        let step = |at| {
            vec![ClipEvent {
                name: "step".into(),
                at,
            }]
        };
        [
            ("start".to_string(), step(0.0)),
            ("end".to_string(), step(1.0)),
            ("walk".to_string(), step(0.3)),
            ("run".to_string(), step(0.35)),
        ]
        .into()
    }

    fn pass(clip: &str, before: f32, after: f32, wraps: i64, weight: f32) -> Pass {
        Pass {
            clip: clip.into(),
            before,
            after,
            wraps,
            backward: false,
            weight,
            playing_for: 10.0,
        }
    }

    /// Any step, a clip's length in no way a whole number of ticks: one
    /// each time round.
    #[test]
    fn each_time_round_fires_once() {
        for clip in ["start", "end", "walk"] {
            for step in [0.0071_f32, 0.013, 0.1, 0.3, 0.49] {
                let mut events = AnimationEvents::default();
                let (mut at, mut fired, mut rounds) = (0.0f32, 0i64, 0i64);
                for _ in 0..1000 {
                    let to = (at + step).rem_euclid(1.0);
                    let wraps = i64::from(to < at);
                    events.step(&table(), vec![pass(clip, at, to, wraps, 1.0)], DT);
                    fired += events.fired.len() as i64;
                    rounds += wraps;
                    at = to;
                }
                assert!(
                    (fired - rounds).abs() <= 1,
                    "{clip} {step}: {fired}/{rounds}"
                );
            }
        }
    }

    #[test]
    fn a_clip_that_stops_at_its_end_fires_it_once() {
        let mut events = AnimationEvents::default();
        events.step(&table(), vec![pass("end", 0.95, 1.0, 0, 1.0)], DT);
        assert_eq!(events.fired.len(), 1);
        for _ in 0..30 {
            events.step(&table(), vec![pass("end", 1.0, 1.0, 0, 1.0)], DT);
            assert!(events.fired.is_empty());
        }
    }

    #[test]
    fn backwards_it_fires_too() {
        let mut events = AnimationEvents::default();
        let back = Pass {
            backward: true,
            ..pass("walk", 0.32, 0.28, 0, 1.0)
        };
        events.step(&table(), vec![back], DT);
        assert_eq!(events.fired.len(), 1);
    }

    /// Two clips' feet come down a moment apart: one step, the first
    /// one's; the next, a cycle later, is another.
    #[test]
    fn mixed_clips_dont_fire_a_moment_twice() {
        let mut events = AnimationEvents::default();
        let mut fired = vec![];
        let (mut at, step) = (0.0f32, 0.02);
        for tick in 0..100 {
            let to = (at + step).rem_euclid(1.0);
            let wraps = i64::from(to < at);
            let mix = vec![
                pass("walk", at, to, wraps, 0.4),
                pass("run", at, to, wraps, 0.6),
            ];
            events.step(&table(), mix, DT);
            fired.extend(events.fired.iter().map(|e| (tick, e.clip.clone())));
            at = to;
        }
        let clips: Vec<&str> = fired.iter().map(|f| f.1.as_str()).collect();
        assert_eq!(clips, ["walk", "walk"], "{fired:?}");
    }

    #[test]
    fn a_faint_clip_is_silent_and_the_heavier_of_two_at_once_speaks() {
        let mut events = AnimationEvents::default();
        events.step(&table(), vec![pass("walk", 0.29, 0.31, 0, 0.2)], DT);
        assert!(events.fired.is_empty());
        let mix = vec![
            pass("walk", 0.2, 0.4, 0, 0.3),
            pass("run", 0.2, 0.4, 0, 0.7),
        ];
        events.step(&table(), mix, DT);
        assert_eq!(events.fired.len(), 1);
        assert_eq!(events.fired[0].clip, "run");
    }

    /// The same clip left and started again within the moment: the foot
    /// has only come down once.
    #[test]
    fn a_clip_started_again_doesnt_repeat_itself() {
        let mut events = AnimationEvents::default();
        events.step(&table(), vec![pass("start", 0.0, 0.02, 0, 1.0)], DT);
        assert_eq!(events.fired.len(), 1);
        let again = Pass {
            playing_for: DT,
            ..pass("start", 0.0, 0.02, 0, 1.0)
        };
        events.step(&table(), vec![], DT);
        events.step(&table(), vec![again.clone()], DT);
        assert!(events.fired.is_empty());
        for _ in 0..12 {
            events.step(&table(), vec![], DT);
        }
        events.step(&table(), vec![again], DT);
        assert_eq!(events.fired.len(), 1);
    }
}
