-- ADR-0073 fixture: draws engine.random inside `pairs` over string keys, so
-- its result follows `pairs` order, which plain Lua varies between runs.
-- Writes the tick it sees as y: 0 in the first tick, as systems see it.
local WEIGHTS = { alder = 1, birch = 2, cedar = 3, damson = 4, elder = 5, fir = 6, gorse = 7, hazel = 8 }

function on_tick(components, tick, dt)
    local x = 0
    for _, weight in pairs(WEIGHTS) do
        x = x * 0.5 + weight * engine.random(0, 1)
    end
    return { Transform = { position = { x, tick, 0 } } }
end
