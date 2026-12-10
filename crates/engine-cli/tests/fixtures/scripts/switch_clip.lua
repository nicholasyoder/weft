-- Switches the arm from its "bend" clip to "wave" at tick 30, from the
-- start of "wave" (ADR-0061), by its name in the Animator's clips
-- (ADR-0087). The Animator's `fade` makes it a crossfade.

function on_tick(components, tick, dt)
    if tick ~= 30 then
        return nil
    end
    local animator = components.Animator
    animator.clip = "wave"
    animator.time = 0
    return { Animator = animator }
end
