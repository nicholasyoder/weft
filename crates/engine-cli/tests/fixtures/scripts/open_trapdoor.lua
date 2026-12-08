-- ADR-0080: at tick 30 the trapdoor becomes a sensor, by returning only
-- that field; physics rebuilds its collider and what rests on it falls.
function on_tick(components, tick, dt)
    if tick ~= 30 then
        return nil
    end
    return { Collider = { sensor = true } }
end
