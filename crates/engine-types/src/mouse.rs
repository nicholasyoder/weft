/// Raw relative mouse motion since the previous sim tick, in the device's
/// counts (+X right, +Y down): `Input::mouse_delta` (ADR-0089). Unlike the
/// held keys, this is a per-tick *delta*: the live loop hands all the
/// motion gathered since the last tick to the next tick, and zero to any
/// further ticks that frame, so motion is neither dropped on a frame that
/// runs no tick nor applied twice on a frame that runs several
/// (`engine_cli::live::run_due_ticks`). A batch command's ticks have a
/// recording's motion (ADR-0091), or none.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct MouseDelta {
    pub dx: f32,
    pub dy: f32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_zero() {
        let delta = MouseDelta::default();
        assert_eq!(delta, MouseDelta { dx: 0.0, dy: 0.0 });
    }
}
