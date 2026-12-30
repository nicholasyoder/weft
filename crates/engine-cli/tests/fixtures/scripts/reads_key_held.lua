-- ADR-0013 CLI-level proof: exercises engine.key_held through the full
-- batch (run_and_dump) path. With no recording every key reads as not
-- held; recordings/reads_key_held.json holds W for two ticks (ADR-0091),
-- and x is 1 on exactly those.
function on_tick(components, tick, dt)
    local x = engine.key_held("W") and 1.0 or 0.0
    return { Position = { x = x, y = 0.0, z = 0.0 } }
end
