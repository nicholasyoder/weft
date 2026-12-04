-- Switches the arm from its "bend" clip to "wave" at tick 30, from the
-- start of "wave" (ADR-0061). The Animator's `fade` makes it a crossfade.
local WAVE = "f8e3c0d55588bd1951f4f2cb19664718a5335f71edc572d65320a4a08be68746"

function on_tick(components, tick, dt)
    if tick ~= 30 then
        return nil
    end
    local animator = components.Animator
    animator.clip = WAVE
    animator.time = 0
    return { Animator = animator }
end
