use std::collections::HashSet;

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

/// Which keys and mouse buttons are held this tick. Not an ECS
/// component (one per `Sim`, like `rng`/a physics resource, not per-entity)
/// and never scene-authored or `engine inspect`-dumped — input is wall-clock
/// live state, not simulation state. Lives in `Resources` (see ADR-0008)
/// exactly like `engine-physics`'s physics state, reusing that mechanism
/// with zero new plumbing.
#[derive(Debug, Default, Clone)]
pub struct Input {
    held: HashSet<KeyCode>,
    buttons: HashSet<MouseButton>,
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

    /// Everything held in `self` or in `other`. The live loop hands a tick
    /// the keys and buttons held now plus any pressed since the last tick,
    /// so a press and release between two ticks (a touchpad tap) still
    /// reaches one tick (ADR-0063).
    pub fn union(&self, other: &Input) -> Input {
        Input {
            held: self.held.union(&other.held).copied().collect(),
            buttons: self.buttons.union(&other.buttons).copied().collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
