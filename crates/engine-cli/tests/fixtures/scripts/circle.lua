-- Round and round over the pool.
function on_tick(components, tick, dt, self_id)
    local a = tick * dt * 3.0
    return { Transform = { position = { 2.0 * math.cos(a), 1.1 + 0.3 * math.sin(a * 0.7), 1.5 + 2.0 * math.sin(a) } } }
end
