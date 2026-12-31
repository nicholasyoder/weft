//! A figure's behaviour as data (ADR-0100): the states its `Animator` can be
//! in, each a clip or a blend of clips by a parameter, and what takes it
//! from one to another.

use std::collections::BTreeMap;
use std::sync::Arc;

use engine_assets::animation::{AnimationClip, GroundMotion};
use engine_core::scheduler::SystemError;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::components::clip_hash_in;
use crate::events::Pass;
use crate::system::{advance, motion_over};

/// Chooses and mixes the clips of the [`crate::Animator`] beside it (ADR-0100),
/// from `parameters` a controller, a system or a script writes. It runs in
/// `animation_step`, before the pose is sampled, and takes the `Animator`'s
/// `clip`, `time` and `looping` over (they show what's mostly playing);
/// its `fade` and `sync` aren't used. `playing = false` holds it all, and
/// `speed` scales every state's.
///
/// A tick takes at most one transition: the first of `any`, then of the
/// current state's own, whose conditions have all held for its `after`.
/// Crossfades can overlap: a state left while it's still fading in goes on
/// from the mix it was, with no jump.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "StateMachineFields")]
pub struct StateMachine {
    pub states: BTreeMap<String, AnimationState>,
    /// Transitions from whatever state it's in, but the one they go to.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub any: Vec<Transition>,
    /// The state it's in. Writing another goes there at once, cutting.
    pub state: String,
    /// What the conditions and blends read, by name. Yes and no are 1 and
    /// 0 (and a scene can write `true`).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub parameters: BTreeMap<String, f32>,
    /// Written by the body's controller: the ground velocity (world x and
    /// z, m/s) it moves at in a state whose clip doesn't `carry` it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub velocity: Option<[f32; 2]>,
    /// Written by `animation_step`: the seconds each transition's
    /// conditions have held, `any`'s first, then the state's own.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub held: Vec<f32>,
    /// Written by `animation_step`: the states in the pose, the oldest
    /// first, each fading in over the ones before.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub playing: Vec<PlayingState>,
}

/// One thing a figure can be doing: exactly one of `clip` and `blend`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationState {
    /// The clip it plays, by name in the `Animator`'s set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clip: Option<String>,
    /// Or the clips it mixes by a parameter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blend: Option<Blend>,
    /// Without it, it plays once, holds its last frame, and `ended` is
    /// true.
    #[serde(default = "yes")]
    pub looping: bool,
    #[serde(default = "one")]
    pub speed: f32,
    /// How far through (0 to 1) it starts, unless the transition into it
    /// says otherwise.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub start: f32,
    /// Whether the clips' ground motion moves the figure (ADR-0088), as it
    /// does unless told not to. In the air, say, it goes on at the
    /// machine's `velocity`.
    #[serde(default = "yes")]
    pub carry: bool,
    /// What turns a controller's figure in it.
    #[serde(default)]
    pub steer: Steer,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transitions: Vec<Transition>,
}

/// What turns the figure in a state, for its controller to follow.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Steer {
    /// The controller, toward where it's asked to go.
    #[default]
    Free,
    /// The clip's own turn (ADR-0096), scaled to end the right way.
    Clip,
    /// Nothing: it keeps its facing.
    Hold,
}

/// Clips laid along a parameter, the two either side of its value mixed
/// (ADR-0100). They play in phase, each as far through as the others, so
/// their feet come down together.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Blend {
    pub parameter: String,
    /// In order of `at`.
    pub clips: Vec<BlendClip>,
    /// For a parameter that is a ground speed (m/s): how much slower and
    /// faster than authored they may play for the mix to cover the ground
    /// at just that speed. Without it they play as authored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub match_speed: Option<[f32; 2]>,
    /// The most the mix follows the parameter by, in its units a second, so
    /// a foot that's down isn't swept from one clip's stance to the other's.
    /// Without it, it follows at once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate: Option<f32>,
}

/// A clip of a [`Blend`], alone at the parameter's value `at`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlendClip {
    pub clip: String,
    pub at: f32,
}

/// A way out of a state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Transition {
    pub to: String,
    /// All of which must hold.
    #[serde(default)]
    pub when: Vec<Condition>,
    /// Seconds they must have held for.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub after: f32,
    /// Seconds it crossfades over; 0 cuts.
    #[serde(default)]
    pub fade: f32,
    #[serde(default)]
    pub enter: Enter,
}

/// Where in the new state a transition begins.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Enter {
    /// At its `start`.
    #[default]
    Start,
    /// As far through as the old one was: a stride carried on.
    Phase,
    /// As many seconds in as the old one was: a clip whose first moments
    /// are the old one's.
    Time,
}

/// A test of one parameter, written `"grounded"`, `"!grounded"` or
/// `"speed > 2.2"` (with `<`, `<=`, `>` or `>=`). Besides the machine's
/// `parameters` there are the state's own `ended` (played to its end, for
/// one that doesn't loop), `time` (seconds into its clip), `phase` (0 to
/// 1) and `elapsed` (seconds since it was entered).
#[derive(Debug, Clone, PartialEq)]
pub struct Condition {
    pub parameter: String,
    pub test: Test,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Test {
    /// True (not 0), or not.
    Is(bool),
    Below(f32),
    AtMost(f32),
    Above(f32),
    AtLeast(f32),
}

/// The conditions' own names, which no parameter can take.
const BUILT_IN: [&str; 4] = ["ended", "time", "phase", "elapsed"];

/// A state in the pose.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlayingState {
    pub state: String,
    /// How far through it is, 0 to 1.
    pub phase: f32,
    /// Seconds since it was entered.
    pub elapsed: f32,
    /// Seconds it fades in over.
    pub fade: f32,
    /// A blend's parameter; once it's left, what it was then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<f32>,
}

fn yes() -> bool {
    true
}

fn one() -> f32 {
    1.0
}

fn is_zero(value: &f32) -> bool {
    *value == 0.0
}

fn is_name(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

impl std::str::FromStr for Condition {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let bad = || {
            format!("condition '{text}' isn't \"name\", \"!name\" or \"name > 1.5\" (or <, <=, >=)")
        };
        let text = text.trim();
        let (name, test) = if let Some(at) = text.find(['<', '>']) {
            let (name, rest) = text.split_at(at);
            let (or_equal, number) = match rest[1..].strip_prefix('=') {
                Some(number) => (true, number),
                None => (false, &rest[1..]),
            };
            let value: f32 = number.trim().parse().map_err(|_| bad())?;
            if !value.is_finite() {
                return Err(bad());
            }
            let test = match (rest.starts_with('<'), or_equal) {
                (true, false) => Test::Below(value),
                (true, true) => Test::AtMost(value),
                (false, false) => Test::Above(value),
                (false, true) => Test::AtLeast(value),
            };
            (name.trim(), test)
        } else if let Some(name) = text.strip_prefix('!') {
            (name.trim(), Test::Is(false))
        } else {
            (text, Test::Is(true))
        };
        if !is_name(name) {
            return Err(bad());
        }
        Ok(Condition {
            parameter: name.to_string(),
            test,
        })
    }
}

impl std::fmt::Display for Condition {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let name = &self.parameter;
        match self.test {
            Test::Is(true) => write!(f, "{name}"),
            Test::Is(false) => write!(f, "!{name}"),
            Test::Below(v) => write!(f, "{name} < {v}"),
            Test::AtMost(v) => write!(f, "{name} <= {v}"),
            Test::Above(v) => write!(f, "{name} > {v}"),
            Test::AtLeast(v) => write!(f, "{name} >= {v}"),
        }
    }
}

impl Serialize for Condition {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Condition {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d)?.parse().map_err(D::Error::custom)
    }
}

impl Test {
    fn holds(self, value: f32) -> bool {
        match self {
            Test::Is(yes) => (value != 0.0) == yes,
            Test::Below(v) => value < v,
            Test::AtMost(v) => value <= v,
            Test::Above(v) => value > v,
            Test::AtLeast(v) => value >= v,
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Parameter {
    Is(bool),
    Value(f32),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StateMachineFields {
    states: BTreeMap<String, AnimationState>,
    #[serde(default)]
    any: Vec<Transition>,
    state: String,
    #[serde(default)]
    parameters: BTreeMap<String, Parameter>,
    #[serde(default)]
    velocity: Option<[f32; 2]>,
    #[serde(default)]
    held: Vec<f32>,
    #[serde(default)]
    playing: Vec<PlayingState>,
}

impl TryFrom<StateMachineFields> for StateMachine {
    type Error = String;

    fn try_from(f: StateMachineFields) -> Result<Self, String> {
        let machine = StateMachine {
            states: f.states,
            any: f.any,
            state: f.state,
            parameters: f
                .parameters
                .into_iter()
                .map(|(name, value)| {
                    let value = match value {
                        Parameter::Is(yes) => f32::from(u8::from(yes)),
                        Parameter::Value(value) => value,
                    };
                    (name, value)
                })
                .collect(),
            velocity: f.velocity,
            held: f.held,
            playing: f.playing,
        };
        machine
            .validate()
            .map_err(|why| format!("StateMachine {why}"))?;
        Ok(machine)
    }
}

impl StateMachine {
    /// A machine in `state`, nothing playing yet.
    pub fn new(states: BTreeMap<String, AnimationState>, state: impl Into<String>) -> Self {
        Self {
            states,
            any: Vec::new(),
            state: state.into(),
            parameters: BTreeMap::new(),
            velocity: None,
            held: Vec::new(),
            playing: Vec::new(),
        }
    }

    /// Sets a parameter.
    pub fn set(&mut self, name: &str, value: f32) {
        match self.parameters.get_mut(name) {
            Some(current) => *current = value,
            None => {
                self.parameters.insert(name.to_string(), value);
            }
        }
    }

    /// Sets a yes-or-no parameter.
    pub fn set_flag(&mut self, name: &str, value: bool) {
        self.set(name, f32::from(u8::from(value)));
    }

    /// The state it's in.
    pub fn current(&self) -> Option<&AnimationState> {
        self.states.get(&self.state)
    }

    fn known(&self, state: &str) -> Result<(), String> {
        if self.states.contains_key(state) {
            return Ok(());
        }
        let states: Vec<&str> = self.states.keys().map(String::as_str).collect();
        Err(format!(
            "has no state '{state}' (states: {})",
            states.join(", ")
        ))
    }

    /// What a scene's machine is checked for at load, and one built in
    /// Rust each tick.
    pub fn validate(&self) -> Result<(), String> {
        self.known(&self.state)?;
        for playing in &self.playing {
            self.known(&playing.state)?;
        }
        for (name, state) in &self.states {
            let wrong = |why: String| format!("states.{name}: {why}");
            state.validate().map_err(wrong)?;
            for (i, transition) in state.transitions.iter().enumerate() {
                self.check(transition)
                    .map_err(|why| format!("states.{name}.transitions[{i}]: {why}"))?;
            }
        }
        for (i, transition) in self.any.iter().enumerate() {
            self.check(transition)
                .map_err(|why| format!("any[{i}]: {why}"))?;
        }
        for (name, value) in &self.parameters {
            if !is_name(name) {
                return Err(format!(
                    "parameters: '{name}' must be letters, digits and underscores"
                ));
            }
            if BUILT_IN.contains(&name.as_str()) {
                return Err(format!(
                    "parameters: '{name}' is the state's own (as are {})",
                    BUILT_IN.join(", ")
                ));
            }
            if !value.is_finite() {
                return Err(format!("parameters: {name} must be finite (got {value})"));
            }
        }
        Ok(())
    }

    fn check(&self, transition: &Transition) -> Result<(), String> {
        self.known(&transition.to)?;
        if transition.when.is_empty() {
            return Err("when is empty, so the state could never be stayed in".to_string());
        }
        for (name, value) in [("after", transition.after), ("fade", transition.fade)] {
            if !(value.is_finite() && value >= 0.0) {
                return Err(format!(
                    "{name} must be a finite, non-negative number of seconds (got {value})"
                ));
            }
        }
        Ok(())
    }

    /// Every clip its states name, with the state's name.
    pub(crate) fn clips(&self) -> impl Iterator<Item = (&str, &str)> {
        self.states.iter().flat_map(|(name, state)| {
            let blend = state.blend.iter().flat_map(|b| &b.clips).map(|c| &c.clip);
            let clips = state.clip.iter().chain(blend);
            clips.map(move |clip| (name.as_str(), clip.as_str()))
        })
    }

    fn parameter(&self, name: &str) -> Result<f32, SystemError> {
        self.parameters.get(name).copied().ok_or_else(|| {
            let known: Vec<&str> = self
                .parameters
                .keys()
                .map(String::as_str)
                .chain(BUILT_IN)
                .collect();
            SystemError::new(
                "ANIMATION_UNKNOWN_PARAMETER",
                format!(
                    "state '{}' reads parameter '{name}', which nothing has set (parameters: {})",
                    self.state,
                    known.join(", ")
                ),
            )
        })
    }

    /// One tick, on `clock`: takes a transition if one's due, and moves
    /// every state in the pose on. `clips` is the `Animator`'s set, and
    /// `read` reads one of its clips by name.
    pub(crate) fn step(
        &mut self,
        clips: &BTreeMap<String, String>,
        clock: Clock,
        mut read: impl FnMut(&str) -> Result<Arc<AnimationClip>, SystemError>,
    ) -> Result<Vec<Source>, SystemError> {
        let Clock { playing, speed, dt } = clock;
        self.validate()
            .map_err(|why| SystemError::new("ANIMATION_INVALID_STATE_MACHINE", why))?;
        for (state, clip) in self.clips() {
            clip_hash_in(clips, clip).map_err(|why| {
                let why =
                    format!("state '{state}' plays a clip its Animator doesn't have: it {why}");
                SystemError::new("ANIMATION_UNKNOWN_CLIP", why)
            })?;
        }
        // Started, or sent somewhere by another's hand.
        if self.playing.last().is_none_or(|p| p.state != self.state) {
            let phase = self.states[&self.state].start;
            self.playing.clear();
            self.enter(self.state.clone(), phase, 0.0);
        } else if playing {
            self.transition(dt, &mut read)?;
        }

        let last = self.playing.len() - 1;
        let step = if playing { dt * speed } else { 0.0 };
        let mut sources = Vec::with_capacity(self.playing.len());
        for i in 0..self.playing.len() {
            let state = &self.states[&self.playing[i].state];
            if let Some(blend) = state.blend.as_ref().filter(|_| i == last) {
                let mut value = self.parameter(&blend.parameter)?;
                if let (Some(rate), Some(was)) = (blend.rate, self.playing[i].value) {
                    let most = if playing { rate * dt } else { 0.0 };
                    value = value.clamp(was - most, was + most);
                }
                self.playing[i].value = Some(value);
            }
            let part = &mut self.playing[i];
            let mix = Mix::of(state, part.value, &mut read)?;
            let before = part.phase;
            let length = mix.duration.max(f32::EPSILON);
            let ahead = step * state.speed * mix.rate / length;
            part.phase = advance(before, ahead, 1.0, state.looping);
            if playing {
                part.elapsed += dt;
            }
            sources.push(Source {
                over: part.over(),
                looping: state.looping,
                carry: state.carry,
                before,
                ahead,
                after: part.phase,
                elapsed: part.elapsed,
                clips: mix.clips,
            });
        }
        // Whatever is under a state all the way in is gone.
        let base = sources.iter().rposition(|s| s.over >= 1.0).unwrap_or(0);
        self.playing.drain(..base);
        sources.drain(..base);
        sources[0].over = 1.0;

        Ok(sources)
    }

    fn enter(&mut self, state: String, phase: f32, fade: f32) {
        self.held.clear();
        self.playing.push(PlayingState {
            state,
            phase,
            elapsed: 0.0,
            fade,
            value: None,
        });
    }

    /// Takes the first transition whose conditions have held long enough.
    fn transition(
        &mut self,
        dt: f32,
        read: &mut impl FnMut(&str) -> Result<Arc<AnimationClip>, SystemError>,
    ) -> Result<(), SystemError> {
        let state = &self.states[&self.state];
        let now = self.playing.last().expect("the current state plays");
        let duration = Mix::of(state, now.value, read)?.duration;
        let time = now.phase * duration;
        let value = |name: &str| match name {
            "ended" => Ok(f32::from(u8::from(!state.looping && now.phase >= 1.0))),
            "time" => Ok(time),
            "phase" => Ok(now.phase),
            "elapsed" => Ok(now.elapsed),
            name => self.parameter(name),
        };
        let transitions = self.any.iter().chain(&state.transitions);
        let mut held = self.held.clone();
        held.resize(self.any.len() + state.transitions.len(), 0.0);
        let mut taken = None;
        for (i, transition) in transitions.enumerate() {
            if i < self.any.len() && transition.to == self.state {
                continue;
            }
            let mut holds = true;
            for condition in &transition.when {
                holds &= condition.test.holds(value(&condition.parameter)?);
            }
            held[i] = if holds {
                (held[i] + dt).min(transition.after)
            } else {
                0.0
            };
            if holds && held[i] >= transition.after {
                taken = Some(transition.clone());
                break;
            }
        }
        if let Some(Transition {
            to, fade, enter, ..
        }) = taken
        {
            let next = &self.states[&to];
            let phase = match enter {
                Enter::Start => next.start,
                Enter::Phase => now.phase,
                Enter::Time => {
                    // A blend's length is by its value, not read yet.
                    let value = next.blend.as_ref().map(|b| self.parameter(&b.parameter));
                    let length = Mix::of(next, value.transpose()?, read)?.duration;
                    let phase = time / length.max(f32::EPSILON);
                    advance(phase, 0.0, 1.0, next.looping)
                }
            };
            self.state = to.clone();
            self.enter(to, phase, fade);
        } else {
            // Nothing waiting is nothing to show.
            if held.iter().all(|h| *h == 0.0) {
                held.clear();
            }
            self.held = held;
        }
        Ok(())
    }
}

impl PlayingState {
    /// How much of the pose it is, over the states before it.
    fn over(&self) -> f32 {
        if self.elapsed >= self.fade {
            return 1.0;
        }
        let t = (self.elapsed / self.fade).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }
}

impl AnimationState {
    /// A looping state playing `clip`.
    pub fn new(clip: impl Into<String>) -> Self {
        Self {
            clip: Some(clip.into()),
            blend: None,
            looping: true,
            speed: 1.0,
            start: 0.0,
            carry: true,
            steer: Steer::Free,
            transitions: Vec::new(),
        }
    }

    fn validate(&self) -> Result<(), String> {
        match (&self.clip, &self.blend) {
            (Some(clip), None) if clip.is_empty() => return Err("clip is empty".to_string()),
            (Some(_), None) => {}
            (None, Some(blend)) => blend.validate().map_err(|why| format!("blend {why}"))?,
            _ => return Err("needs a clip or a blend, one of the two".to_string()),
        }
        if self.steer == Steer::Clip && self.clip.is_none() {
            return Err("steer = \"clip\" needs a clip, not a blend".to_string());
        }
        if !self.speed.is_finite() {
            return Err(format!(
                "speed must be a finite number (got {})",
                self.speed
            ));
        }
        if !(0.0..=1.0).contains(&self.start) {
            return Err(format!("start must be from 0 to 1 (got {})", self.start));
        }
        Ok(())
    }
}

impl Blend {
    fn validate(&self) -> Result<(), String> {
        if !is_name(&self.parameter) || BUILT_IN.contains(&self.parameter.as_str()) {
            return Err(format!(
                "parameter '{}' must name one of the machine's parameters",
                self.parameter
            ));
        }
        if self.clips.is_empty() {
            return Err("clips is empty".to_string());
        }
        if self.clips.iter().any(|c| !c.at.is_finite())
            || self.clips.windows(2).any(|w| w[1].at <= w[0].at)
        {
            return Err("clips must each be `at` a higher finite value than the last".to_string());
        }
        if let Some(rate) = self.rate.filter(|r| !(r.is_finite() && *r > 0.0)) {
            return Err(format!("rate must be a finite number above 0 (got {rate})"));
        }
        if let Some([least, most]) = self.match_speed {
            if !(least > 0.0 && least <= most && most.is_finite()) {
                return Err(format!(
                    "match_speed must be the least and most of its clips' own speed, above 0 \
                     (got [{least}, {most}])"
                ));
            }
        }
        Ok(())
    }
}

type Weighted = (String, Arc<AnimationClip>, f32);

/// What a state plays at a parameter's value: one clip, or two and the
/// second's share.
struct Mix {
    clips: Vec<Weighted>,
    /// Seconds once through.
    duration: f32,
    /// How much faster than authored.
    rate: f32,
}

impl Mix {
    fn of(
        state: &AnimationState,
        value: Option<f32>,
        read: &mut impl FnMut(&str) -> Result<Arc<AnimationClip>, SystemError>,
    ) -> Result<Self, SystemError> {
        let mut clips: Vec<Weighted> = Vec::with_capacity(2);
        let Some(blend) = &state.blend else {
            let name = state.clip.as_deref().unwrap_or_default();
            let clip = read(name)?;
            return Ok(Self {
                duration: clip.duration,
                rate: 1.0,
                clips: vec![(name.to_string(), clip, 1.0)],
            });
        };
        let first = blend.clips[0].at;
        let last = blend.clips[blend.clips.len() - 1].at;
        let value = value.unwrap_or(first);
        let within = value.clamp(first, last);
        let i = blend.clips.iter().rposition(|c| c.at <= within);
        let a = &blend.clips[i.unwrap_or(0)];
        clips.push((a.clip.clone(), read(&a.clip)?, 1.0));
        if let Some(b) = blend
            .clips
            .get(i.unwrap_or(0) + 1)
            .filter(|_| within > a.at)
        {
            let share = (within - a.at) / (b.at - a.at);
            clips[0].2 = 1.0 - share;
            clips.push((b.clip.clone(), read(&b.clip)?, share));
        }
        let mean = |of: &dyn Fn(&AnimationClip) -> f32| -> f32 {
            clips.iter().map(|(_, clip, share)| of(clip) * share).sum()
        };
        let duration = mean(&|c| c.duration);
        let rate = match blend.match_speed {
            None => 1.0,
            Some([least, most]) => {
                // How fast the mix goes over the ground as authored: its
                // clips' own way, or if they weren't stored with it, where
                // they are along the parameter.
                let ground = |c: &AnimationClip| {
                    let motion = c.root_motion.as_ref().map(|m| m.cycle());
                    motion.map_or(0.0, |m| m.translation().length())
                };
                let mut own = mean(&ground) / duration.max(f32::EPSILON);
                if clips.iter().any(|(_, c, _)| ground(c) < 1e-4) {
                    own = within;
                }
                if own > 1e-4 {
                    (value / own).clamp(least, most)
                } else {
                    1.0
                }
            }
        };
        Ok(Self {
            clips,
            duration,
            rate,
        })
    }
}

/// What a tick is to the clips: whether they play, how fast, and how long
/// it is.
#[derive(Clone, Copy)]
pub(crate) struct Clock {
    pub(crate) playing: bool,
    pub(crate) speed: f32,
    pub(crate) dt: f32,
}

/// A state's part of the pose this tick, for the sampler.
pub(crate) struct Source {
    /// How much of it lies over the sources before.
    pub(crate) over: f32,
    looping: bool,
    carry: bool,
    /// Where its clips were, how far they went and where they are, in
    /// clips' lengths.
    before: f32,
    ahead: f32,
    pub(crate) after: f32,
    elapsed: f32,
    pub(crate) clips: Vec<Weighted>,
}

impl Source {
    /// The clip that's most of it, how many seconds in it is, and whether
    /// it loops.
    pub(crate) fn mostly(&self) -> (&str, f32, bool) {
        let (name, clip, _) = match self.clips.as_slice() {
            [a, b] if b.2 > a.2 => b,
            clips => &clips[0],
        };
        (name, self.after * clip.duration, self.looping)
    }

    /// The ground its clips covered this tick, or `drift` if they don't
    /// carry the figure. Fails with the clip that has no motion stored.
    pub(crate) fn motion(&self, drift: GroundMotion) -> Result<GroundMotion, &str> {
        if !self.carry {
            return Ok(drift);
        }
        let mut motion: Option<GroundMotion> = None;
        for (name, clip, share) in &self.clips {
            let own = clip.root_motion.as_ref().ok_or(name.as_str())?;
            let d = clip.duration;
            let own = motion_over(own, d, self.before * d, self.ahead * d, self.looping);
            motion = Some(motion.map_or(own, |m| m.lerp(own, *share)));
        }
        Ok(motion.unwrap_or(GroundMotion::IDENTITY))
    }

    /// What each of its clips played this tick, `visible` being its share
    /// of the pose.
    pub(crate) fn passes(&self, visible: f32) -> impl Iterator<Item = Pass> + '_ {
        let wraps = if self.looping {
            (self.before + self.ahead - self.after).round() as i64
        } else {
            0
        };
        self.clips.iter().map(move |(name, _, share)| Pass {
            clip: name.clone(),
            before: self.before,
            after: self.after,
            wraps,
            backward: self.ahead < 0.0,
            weight: visible * share,
            playing_for: self.elapsed,
        })
    }
}
