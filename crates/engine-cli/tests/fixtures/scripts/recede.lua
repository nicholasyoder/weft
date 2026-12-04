-- Carries a placed sound (ADR-0062) straight ahead of the listener, from
-- 1 m to 19 m away, over ticks 0 to 60.
function on_tick(components, tick, dt)
    local t = math.min(tick, 60) / 60
    local transform = components.Transform
    transform.position[3] = -1 - 18 * t
    return { Transform = transform }
end
