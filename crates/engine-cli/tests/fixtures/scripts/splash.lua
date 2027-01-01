-- Throws water at the wall on tick 5 and lays a pool of oil on tick 10
-- (ADR-0110).
function on_tick(components, tick, dt, self_id)
  if tick == 5 then
    engine.burst{ fluid = "water", position = {0, 1, 0.5}, direction = {0, 0, -1},
                  speed = 5, spread_degrees = 15, count = 40 }
  end
  if tick == 10 then
    engine.decal{ fluid = "oil", position = {0, 0, 1}, normal = {0, 1, 0}, size = 0.6, turn = 1.0 }
  end
end
