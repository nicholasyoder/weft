-- Full auto: a round every `every` ticks, `rounds` of them, over and over.
local first, every, rounds, pause = 30, 6, 10, 120

function on_tick(components, tick, dt, self_id)
    local t = tick - first
    if t < 0 then
        return nil
    end
    t = t % (every * rounds + pause)
    if t % every == 0 and t < every * rounds then
        return { Combustion = { fire = true } }
    end
end
