use std::collections::HashSet;

use crate::mouse::MouseDelta;

/// A general-purpose keyboard key set — letters, digits, arrows, and the
/// common control/modifier keys a real control scheme needs, not just the
/// WASD+Space+Escape set the first windowed/live milestone got away with
/// (see ADR-0010). Still a plain `engine-core` enum with no dependency on
/// `winit` or any other windowing crate (see ADR-0013) — extended further
/// on demand, same scoping precedent as `ColliderShape`/`MeshKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeyCode {
    A,
    B,
    C,
    D,
    E,
    F,
    G,
    H,
    I,
    J,
    K,
    L,
    M,
    N,
    O,
    P,
    Q,
    R,
    S,
    T,
    U,
    V,
    W,
    X,
    Y,
    Z,
    Digit0,
    Digit1,
    Digit2,
    Digit3,
    Digit4,
    Digit5,
    Digit6,
    Digit7,
    Digit8,
    Digit9,
    Up,
    Down,
    Left,
    Right,
    Space,
    Enter,
    Tab,
    Escape,
    LeftShift,
    RightShift,
    LeftControl,
    RightControl,
    LeftAlt,
    RightAlt,
}

/// Every `KeyCode` and its name: the variant's, exact case, as scripts
/// (`engine.key_held("LeftShift")`) and recordings (ADR-0091) write it.
const KEY_NAMES: [(KeyCode, &str); 50] = [
    (KeyCode::A, "A"),
    (KeyCode::B, "B"),
    (KeyCode::C, "C"),
    (KeyCode::D, "D"),
    (KeyCode::E, "E"),
    (KeyCode::F, "F"),
    (KeyCode::G, "G"),
    (KeyCode::H, "H"),
    (KeyCode::I, "I"),
    (KeyCode::J, "J"),
    (KeyCode::K, "K"),
    (KeyCode::L, "L"),
    (KeyCode::M, "M"),
    (KeyCode::N, "N"),
    (KeyCode::O, "O"),
    (KeyCode::P, "P"),
    (KeyCode::Q, "Q"),
    (KeyCode::R, "R"),
    (KeyCode::S, "S"),
    (KeyCode::T, "T"),
    (KeyCode::U, "U"),
    (KeyCode::V, "V"),
    (KeyCode::W, "W"),
    (KeyCode::X, "X"),
    (KeyCode::Y, "Y"),
    (KeyCode::Z, "Z"),
    (KeyCode::Digit0, "Digit0"),
    (KeyCode::Digit1, "Digit1"),
    (KeyCode::Digit2, "Digit2"),
    (KeyCode::Digit3, "Digit3"),
    (KeyCode::Digit4, "Digit4"),
    (KeyCode::Digit5, "Digit5"),
    (KeyCode::Digit6, "Digit6"),
    (KeyCode::Digit7, "Digit7"),
    (KeyCode::Digit8, "Digit8"),
    (KeyCode::Digit9, "Digit9"),
    (KeyCode::Up, "Up"),
    (KeyCode::Down, "Down"),
    (KeyCode::Left, "Left"),
    (KeyCode::Right, "Right"),
    (KeyCode::Space, "Space"),
    (KeyCode::Enter, "Enter"),
    (KeyCode::Tab, "Tab"),
    (KeyCode::Escape, "Escape"),
    (KeyCode::LeftShift, "LeftShift"),
    (KeyCode::RightShift, "RightShift"),
    (KeyCode::LeftControl, "LeftControl"),
    (KeyCode::RightControl, "RightControl"),
    (KeyCode::LeftAlt, "LeftAlt"),
    (KeyCode::RightAlt, "RightAlt"),
];

impl KeyCode {
    /// The key named `name` (the variant's name, exact case), if any.
    pub fn from_name(name: &str) -> Option<KeyCode> {
        KEY_NAMES.iter().find(|(_, n)| *n == name).map(|(k, _)| *k)
    }

    /// This key's name, as [`KeyCode::from_name`] reads it.
    pub fn name(self) -> &'static str {
        KEY_NAMES
            .iter()
            .find(|(k, _)| *k == self)
            .map(|(_, n)| *n)
            .expect("every KeyCode is in KEY_NAMES")
    }

    /// Every key's name, in declaration order: what an error lists.
    pub fn names() -> impl Iterator<Item = &'static str> {
        KEY_NAMES.iter().map(|(_, n)| *n)
    }
}

/// A mouse button (ADR-0063). Like `KeyCode`, a plain enum with no
/// windowing-crate dependency; the live loop maps winit's buttons onto it.
/// `Back`/`Forward` are the thumb buttons; anything else winit reports
/// is ignored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

/// Every `MouseButton` and its name, as [`KEY_NAMES`] for keys.
const BUTTON_NAMES: [(MouseButton, &str); 5] = [
    (MouseButton::Left, "Left"),
    (MouseButton::Right, "Right"),
    (MouseButton::Middle, "Middle"),
    (MouseButton::Back, "Back"),
    (MouseButton::Forward, "Forward"),
];

impl MouseButton {
    /// The button named `name` (the variant's name, exact case), if any.
    pub fn from_name(name: &str) -> Option<MouseButton> {
        BUTTON_NAMES
            .iter()
            .find(|(_, n)| *n == name)
            .map(|(b, _)| *b)
    }

    /// This button's name, as [`MouseButton::from_name`] reads it.
    pub fn name(self) -> &'static str {
        BUTTON_NAMES
            .iter()
            .find(|(b, _)| *b == self)
            .map(|(_, n)| *n)
            .expect("every MouseButton is in BUTTON_NAMES")
    }

    /// Every button's name, in declaration order.
    pub fn names() -> impl Iterator<Item = &'static str> {
        BUTTON_NAMES.iter().map(|(_, n)| *n)
    }
}

/// Everything the player did for one tick: the keys and mouse buttons
/// held, and the mouse motion and scroll since the previous tick (ADR-0089).
/// Not an ECS component (one per `Sim`, like `rng`/a physics resource, not
/// per-entity) and never scene-authored or `engine inspect`-dumped — input
/// is wall-clock live state, not simulation state. Lives in `Resources`
/// (see ADR-0008); scripts get the same value through `DispatchCtx`.
///
/// Held keys and buttons are state; the motion and scroll are per-tick
/// deltas, gathered between two ticks and handed whole to the next one by
/// the live loop. One `Input` per tick is the whole of a tick's input.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Input {
    held: HashSet<KeyCode>,
    buttons: HashSet<MouseButton>,
    mouse_delta: MouseDelta,
    scroll: f32,
}

impl Input {
    pub fn is_held(&self, key: KeyCode) -> bool {
        self.held.contains(&key)
    }

    pub fn set_held(&mut self, key: KeyCode, held: bool) {
        if held {
            self.held.insert(key);
        } else {
            self.held.remove(&key);
        }
    }

    /// Whether `button` is held this tick. Same shape as `is_held`: there
    /// are no press/release edges here, a system that wants one compares
    /// with the previous tick (ADR-0063).
    pub fn is_button_held(&self, button: MouseButton) -> bool {
        self.buttons.contains(&button)
    }

    pub fn set_button_held(&mut self, button: MouseButton, held: bool) {
        if held {
            self.buttons.insert(button);
        } else {
            self.buttons.remove(&button);
        }
    }

    /// Raw relative mouse motion this tick, in the device's counts: +X
    /// right, +Y down. Zero with no mouse, as in every batch command.
    pub fn mouse_delta(&self) -> MouseDelta {
        self.mouse_delta
    }

    pub fn set_mouse_delta(&mut self, delta: MouseDelta) {
        self.mouse_delta = delta;
    }

    /// The vertical scroll this tick, in lines (a wheel's notch is one):
    /// positive away from the player (wheel forward, two fingers pushed
    /// up), negative toward them. A touchpad's pixels are converted at
    /// [`SCROLL_PIXELS_PER_LINE`] logical pixels a line (ADR-0089).
    pub fn scroll(&self) -> f32 {
        self.scroll
    }

    pub fn set_scroll(&mut self, lines: f32) {
        self.scroll = lines;
    }

    /// Everything held in `self` or in `other`, and both one's motion and
    /// scroll added together. The live loop hands a tick the keys and
    /// buttons held now plus any pressed since the last tick, so a press
    /// and release between two ticks (a touchpad tap) still reaches one
    /// tick (ADR-0063).
    pub fn union(&self, other: &Input) -> Input {
        Input {
            held: self.held.union(&other.held).copied().collect(),
            buttons: self.buttons.union(&other.buttons).copied().collect(),
            mouse_delta: MouseDelta {
                dx: self.mouse_delta.dx + other.mouse_delta.dx,
                dy: self.mouse_delta.dy + other.mouse_delta.dy,
            },
            scroll: self.scroll + other.scroll,
        }
    }
}

/// Logical pixels of touchpad (pixel-precise) scroll that make one line of
/// [`Input::scroll`]: what a browser scrolls a page for one line of text.
pub const SCROLL_PIXELS_PER_LINE: f32 = 20.0;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_and_button_round_trips_its_name() {
        for name in KeyCode::names() {
            assert_eq!(KeyCode::from_name(name).unwrap().name(), name);
        }
        for name in MouseButton::names() {
            assert_eq!(MouseButton::from_name(name).unwrap().name(), name);
        }
        assert_eq!(KeyCode::names().count(), 50);
        assert_eq!(KeyCode::from_name("w"), None, "exact case");
        assert_eq!(MouseButton::from_name("left"), None);
    }

    #[test]
    fn key_starts_unheld() {
        let input = Input::default();
        assert!(!input.is_held(KeyCode::W));
    }

    #[test]
    fn set_held_toggles_state() {
        let mut input = Input::default();
        input.set_held(KeyCode::W, true);
        assert!(input.is_held(KeyCode::W));
        input.set_held(KeyCode::W, false);
        assert!(!input.is_held(KeyCode::W));
    }

    #[test]
    fn buttons_start_unheld_and_toggle() {
        let mut input = Input::default();
        assert!(!input.is_button_held(MouseButton::Left));
        input.set_button_held(MouseButton::Left, true);
        assert!(input.is_button_held(MouseButton::Left));
        assert!(!input.is_button_held(MouseButton::Right));
        input.set_button_held(MouseButton::Left, false);
        assert!(!input.is_button_held(MouseButton::Left));
    }

    #[test]
    fn union_holds_what_either_holds() {
        let mut a = Input::default();
        a.set_held(KeyCode::W, true);
        let mut b = Input::default();
        b.set_held(KeyCode::E, true);
        b.set_button_held(MouseButton::Left, true);
        let both = a.union(&b);
        assert!(both.is_held(KeyCode::W));
        assert!(both.is_held(KeyCode::E));
        assert!(both.is_button_held(MouseButton::Left));
        assert!(!both.is_button_held(MouseButton::Right));
    }

    #[test]
    fn motion_and_scroll_start_at_zero_and_add_in_a_union() {
        let mut a = Input::default();
        assert_eq!(a.scroll(), 0.0);
        assert_eq!(a.mouse_delta(), MouseDelta::default());
        a.set_scroll(1.0);
        a.set_mouse_delta(MouseDelta { dx: 2.0, dy: -1.0 });
        let mut b = Input::default();
        b.set_scroll(-0.25);
        b.set_mouse_delta(MouseDelta { dx: 1.0, dy: 0.5 });
        let both = a.union(&b);
        assert_eq!(both.scroll(), 0.75);
        assert_eq!(both.mouse_delta(), MouseDelta { dx: 3.0, dy: -0.5 });
    }
}
