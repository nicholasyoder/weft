-- Carries a placed sound (ADR-0062) past the listener, from 10 m to its
-- left to 10 m to its right, 2 m in front, over ticks 0 to 60.
function on_tick(components, tick, dt)
    local t = math.min(tick, 60) / 60
    local transform = components.Transform
    transform.position[1] = -10 + 20 * t
    return { Transform = transform }
end
