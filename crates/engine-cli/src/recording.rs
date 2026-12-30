//! Recordings (ADR-0091): a scene or scenario, a seed, a tick count and
//! the input of every tick, in a file an agent can write by hand.
//!
//! ```toml
//! version = 1
//! scene = "../scenes/hiker.toml"     # against this file's directory
//! seed = 1
//! ticks = 240
//!
//! [[inputs]]                         # tick 0 to 159: W held
//! at = 0
//! for = 160
//! hold = ["W"]
//!
//! [[inputs]]                         # ticks 70 to 99: 40 counts right a tick
//! at = 70
//! for = 30
//! mouse = [40.0, 0.0]
//! ```
//!
//! Each entry applies to the ticks `at` to `at + for - 1` (`for` is 1 by
//! default), numbered as systems and scripts see them (the first tick
//! stepped is 0, ADR-0073). A tick's [`Input`] is every entry covering it
//! together: the keys in `hold` and the buttons in `buttons` held, and the
//! `mouse` motion and `scroll` lines added up, each being that tick's own
//! (a span of 30 ticks with `mouse = [40, 0]` moves 1,200 counts). A tick
//! no entry covers holds nothing and has no motion, and so does every tick
//! past the recording's `ticks` when a request runs on further.
//!
//! A file ending `.json` is read as JSON, any other as TOML: the same
//! fields either way.

use std::path::{Path, PathBuf};

use engine_core::{Input, KeyCode, MouseButton, MouseDelta};
use serde::Deserialize;

use crate::diagnostics::CliError;
use crate::SimSource;

/// A recording file, loaded and checked by [`Recording::load`].
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recording {
    pub version: u32,
    #[serde(default)]
    pub scenario: Option<String>,
    /// The scene file, as written; [`Recording::source`] resolves a
    /// relative one against the recording's directory.
    #[serde(default)]
    pub scene: Option<PathBuf>,
    pub seed: u64,
    pub ticks: u64,
    #[serde(default)]
    pub dump_every: Option<u64>,
    /// The input, as written: spans of ticks, each holding keys and
    /// buttons, or moving the mouse or the wheel.
    #[serde(default)]
    pub inputs: Vec<InputSpan>,
    /// The directory relative scene paths resolve against.
    #[serde(skip)]
    dir: PathBuf,
    /// `inputs`, checked and parsed.
    #[serde(skip)]
    track: InputTrack,
}

/// One `[[inputs]]` entry as written.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputSpan {
    /// The first tick it applies to.
    pub at: u64,
    /// How many ticks it applies to, from `at`. 1 by default.
    #[serde(rename = "for", default = "one")]
    pub ticks: u64,
    /// Keys held, by `KeyCode` name (`"W"`, `"LeftShift"`).
    #[serde(default)]
    pub hold: Vec<String>,
    /// Mouse buttons held, by `MouseButton` name (`"Left"`).
    #[serde(default)]
    pub buttons: Vec<String>,
    /// `[dx, dy]`: mouse motion each tick, in counts (+x right, +y down).
    #[serde(default)]
    pub mouse: Option<[f32; 2]>,
    /// Scroll each tick, in lines, positive away from the player.
    #[serde(default)]
    pub scroll: Option<f32>,
}

fn one() -> u64 {
    1
}

/// A recording's input, tick by tick: what every batch command inserts
/// into `Resources` (and hands to scripts) before each tick it steps. The
/// default holds nothing on any tick: a run with no recording.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InputTrack {
    spans: Vec<Span>,
}

#[derive(Debug, Clone, PartialEq)]
struct Span {
    from: u64,
    until: u64,
    input: Input,
}

impl InputTrack {
    /// The input of tick `tick` (the tick about to be stepped).
    pub fn input(&self, tick: u64) -> Input {
        self.spans
            .iter()
            .filter(|s| (s.from..s.until).contains(&tick))
            .fold(Input::default(), |all, s| all.union(&s.input))
    }

    /// Whether no tick has any input.
    pub fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }
}

impl Recording {
    /// Reads and checks the recording at `path`: `RECORDING_READ_ERROR`,
    /// `RECORDING_PARSE_ERROR` (with `context.line` for TOML),
    /// `RECORDING_INVALID_SOURCE` (not exactly one of `scenario` and
    /// `scene`), `RECORDING_INVALID` (`context.field`, and `entry` for an
    /// input) and `RECORDING_UNKNOWN_INPUT` (a key or button name).
    pub fn load(path: &Path) -> Result<Self, CliError> {
        let path_str = path.display().to_string();
        let text = std::fs::read_to_string(path)
            .map_err(|e| CliError::recording_read_failed(&path_str, &e))?;
        let mut recording: Self = if path.extension().is_some_and(|e| e == "json") {
            serde_json::from_str(&text)
                .map_err(|e| CliError::recording_parse_failed(&path_str, &e, Some(e.line())))?
        } else {
            toml::from_str(&text).map_err(|e| {
                let line = e
                    .span()
                    .map(|span| text[..span.start].matches('\n').count() + 1);
                CliError::recording_parse_failed(&path_str, &e.message(), line)
            })?
        };
        if recording.scenario.is_some() == recording.scene.is_some() {
            return Err(CliError::recording_invalid_source(&path_str));
        }
        let invalid =
            |field: &str, why: String| Err(CliError::recording_invalid(&path_str, field, &why));
        if recording.version != 1 {
            return invalid(
                "version",
                format!("version {} isn't supported (only 1)", recording.version),
            );
        }
        if recording.dump_every == Some(0) {
            return invalid("dump_every", "dump_every must be greater than 0".into());
        }
        recording.track = InputTrack {
            spans: recording
                .inputs
                .iter()
                .enumerate()
                .map(|(i, span)| span.parse(i, recording.ticks, &path_str))
                .collect::<Result<_, _>>()?,
        };
        recording.dir = match path.parent() {
            Some(dir) if !dir.as_os_str().is_empty() => dir.to_path_buf(),
            _ => PathBuf::from("."),
        };
        Ok(recording)
    }

    /// The `Recording`'s source, resolved to a `SimSource`: a relative
    /// scene path against the recording's directory. `load` already
    /// validated that exactly one of `scenario`/`scene` is set.
    pub fn source(&self) -> SimSource {
        match (&self.scenario, &self.scene) {
            (Some(name), None) => SimSource::Scenario(name.clone()),
            (None, Some(path)) => SimSource::Scene(self.dir.join(path)),
            _ => unreachable!("Recording::load validates exactly one source is set"),
        }
    }

    /// Every tick's input.
    pub fn track(&self) -> &InputTrack {
        &self.track
    }
}

impl InputSpan {
    /// This entry, checked, as the `Input` it adds to each of its ticks.
    fn parse(&self, entry: usize, ticks: u64, path: &str) -> Result<Span, CliError> {
        let field = |name: &str| format!("inputs[{entry}].{name}");
        let invalid = |name: &str, why: String| {
            Err(CliError::recording_invalid_input(
                path,
                &field(name),
                entry,
                &why,
            ))
        };
        if self.ticks == 0 {
            return invalid("for", "an input must last at least 1 tick (`for`)".into());
        }
        let until = self.at.saturating_add(self.ticks);
        if until > ticks {
            return invalid(
                "at",
                format!(
                    "ticks {} to {} are past the recording's last tick, {}",
                    self.at,
                    until - 1,
                    ticks.saturating_sub(1)
                ),
            );
        }
        if self.hold.is_empty()
            && self.buttons.is_empty()
            && self.mouse.is_none()
            && self.scroll.is_none()
        {
            return invalid(
                "hold",
                "it does nothing: give it `hold`, `buttons`, `mouse` or `scroll`".into(),
            );
        }
        let mut input = Input::default();
        for name in &self.hold {
            let key = KeyCode::from_name(name).ok_or_else(|| {
                CliError::recording_unknown_input(
                    path,
                    &field("hold"),
                    entry,
                    name,
                    "key",
                    KeyCode::names(),
                )
            })?;
            input.set_held(key, true);
        }
        for name in &self.buttons {
            let button = MouseButton::from_name(name).ok_or_else(|| {
                CliError::recording_unknown_input(
                    path,
                    &field("buttons"),
                    entry,
                    name,
                    "mouse button",
                    MouseButton::names(),
                )
            })?;
            input.set_button_held(button, true);
        }
        if let Some([dx, dy]) = self.mouse {
            if !(dx.is_finite() && dy.is_finite()) {
                return invalid("mouse", format!("[{dx}, {dy}] isn't finite"));
            }
            input.set_mouse_delta(MouseDelta { dx, dy });
        }
        if let Some(lines) = self.scroll {
            if !lines.is_finite() {
                return invalid("scroll", format!("{lines} isn't finite"));
            }
            input.set_scroll(lines);
        }
        Ok(Span {
            from: self.at,
            until,
            input,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(name: &str, text: &str) -> Result<Recording, CliError> {
        let dir = std::env::temp_dir().join(format!("engine-cli-rec-unit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, text).unwrap();
        Recording::load(&path)
    }

    const HEAD: &str = "version = 1\nscenario = \"basic\"\nseed = 1\nticks = 100\n";

    #[test]
    fn spans_overlap_into_one_input_a_tick_and_end() {
        let r = load(
            "spans.toml",
            &format!(
                "{HEAD}inputs = [
                  {{ at = 0, for = 50, hold = [\"W\"] }},
                  {{ at = 10, for = 5, hold = [\"LeftShift\"], mouse = [3.0, -1.0] }},
                  {{ at = 12, mouse = [1.0, 0.0], scroll = -1.5, buttons = [\"Left\"] }},
                ]"
            ),
        )
        .unwrap();
        let track = r.track();
        assert!(track.input(0).is_held(KeyCode::W));
        assert!(!track.input(0).is_held(KeyCode::LeftShift));
        let t12 = track.input(12);
        assert!(t12.is_held(KeyCode::W) && t12.is_held(KeyCode::LeftShift));
        assert!(t12.is_button_held(MouseButton::Left));
        assert_eq!(t12.mouse_delta(), MouseDelta { dx: 4.0, dy: -1.0 });
        assert_eq!(t12.scroll(), -1.5);
        // Motion and scroll are each tick's own: they don't carry over.
        assert_eq!(track.input(13).scroll(), 0.0);
        assert_eq!(track.input(15).mouse_delta(), MouseDelta::default());
        assert!(track.input(49).is_held(KeyCode::W));
        assert_eq!(track.input(50), Input::default());
        assert_eq!(track.input(1_000), Input::default());
    }

    #[test]
    fn a_relative_scene_is_the_recordings_directorys() {
        let r = load(
            "scene.toml",
            "version = 1\nscene = \"scenes/a.toml\"\nseed = 1\nticks = 1\n",
        )
        .unwrap();
        match r.source() {
            SimSource::Scene(path) => {
                assert!(path.ends_with("scenes/a.toml"), "{}", path.display());
                assert!(path.starts_with(std::env::temp_dir()), "{}", path.display());
            }
            SimSource::Scenario(_) => panic!("a scene"),
        }
    }

    #[test]
    fn bad_inputs_name_their_entry_and_field() {
        for (input, code, field) in [
            (
                "{ at = 0, for = 0, hold = [\"W\"] }",
                "RECORDING_INVALID",
                "inputs[0].for",
            ),
            (
                "{ at = 95, for = 6, hold = [\"W\"] }",
                "RECORDING_INVALID",
                "inputs[0].at",
            ),
            (
                "{ at = 100, hold = [\"W\"] }",
                "RECORDING_INVALID",
                "inputs[0].at",
            ),
            ("{ at = 3 }", "RECORDING_INVALID", "inputs[0].hold"),
            (
                "{ at = 3, mouse = [nan, 0.0] }",
                "RECORDING_INVALID",
                "inputs[0].mouse",
            ),
            (
                "{ at = 3, scroll = inf }",
                "RECORDING_INVALID",
                "inputs[0].scroll",
            ),
            (
                "{ at = 3, hold = [\"w\"] }",
                "RECORDING_UNKNOWN_INPUT",
                "inputs[0].hold",
            ),
            (
                "{ at = 3, buttons = [\"Up\"] }",
                "RECORDING_UNKNOWN_INPUT",
                "inputs[0].buttons",
            ),
        ] {
            let e = load("bad.toml", &format!("{HEAD}inputs = [{input}]")).unwrap_err();
            assert_eq!(e.code, code, "{input}: {}", e.message);
            let context = e.context.clone();
            assert_eq!(context["field"], field, "{input}");
            assert_eq!(context["entry"], 0, "{input}");
        }
        let e = load(
            "bad.toml",
            &format!("{HEAD}inputs = [{{ at = 3, hold = [\"Shift\"] }}]"),
        )
        .unwrap_err();
        let context = e.context.clone();
        assert_eq!(context["name"], "Shift");
        assert!(context["available"]
            .as_array()
            .unwrap()
            .contains(&"LeftShift".into()));
    }

    #[test]
    fn a_parse_error_names_its_line() {
        let e = load(
            "parse.toml",
            &format!("{HEAD}inputs = [{{ at = 3, hodl = [] }}]"),
        )
        .unwrap_err();
        assert_eq!(e.code, "RECORDING_PARSE_ERROR");
        assert_eq!(e.context["line"], 5, "{}", e.message);
        let e = load(
            "parse.json",
            "{\"version\": 1,\n \"scenario\": \"basic\", \"bogus\": 1}",
        )
        .unwrap_err();
        assert_eq!(e.code, "RECORDING_PARSE_ERROR");
        assert_eq!(e.context["line"], 2);
    }
}
