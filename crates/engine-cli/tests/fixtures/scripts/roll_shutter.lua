-- Rolls a shutter's curtain (ADR-0059) 2.2 m up, from tick 30 to 90, by
-- writing its Transform: physics moves its collider to match.
function on_tick(components, tick, dt)
    local t = math.min(math.max(tick - 30, 0), 60) / 60
    local transform = components.Transform
    transform.position[2] = 2.2 * t
    return { Transform = transform }
end
