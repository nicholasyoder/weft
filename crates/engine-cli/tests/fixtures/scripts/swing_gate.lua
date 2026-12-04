-- Swings a gate leaf (ADR-0059) 90 degrees about +Y, from tick 30 to 90,
-- by writing its Transform: physics moves its collider to match.
function on_tick(components, tick, dt)
    local t = math.min(math.max(tick - 30, 0), 60) / 60
    local half = t * math.pi / 4
    local transform = components.Transform
    transform.rotation = { 0.0, math.sin(half), 0.0, math.cos(half) }
    return { Transform = transform }
end
