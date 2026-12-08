-- ADR-0080: returns only the position; the rotation and scale stay.
function on_tick(components, tick, dt)
    return { Transform = { position = { tick * 0.1, 0.0, 0.0 } } }
end
