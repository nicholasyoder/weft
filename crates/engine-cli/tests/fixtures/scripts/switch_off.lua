-- ADR-0080: at tick 30 the source stops, by returning only `playing`.
function on_tick(components, tick, dt)
    if tick ~= 30 then
        return nil
    end
    return { AudioSource = { playing = false } }
end
