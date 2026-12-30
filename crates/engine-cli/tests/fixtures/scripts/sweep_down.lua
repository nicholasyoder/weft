-- ADR-0090: sweeps a 0.5 m sphere straight down from 10 m over the
-- pillar's top (y = 2) and records how far it went before touching as
-- this entity's height: 7.5. The trigger zone on the way is a sensor,
-- which a sweep passes through.
function on_tick(components, tick, dt)
  local hit = engine.shape_cast({kind = "sphere", radius = 0.5}, {0, 10, 2}, {0, -1, 0}, 20)
  if hit == nil then
    return { Transform = { position = {10, -1, 0} } }
  end
  return { Transform = { position = {10, hit.distance, 0} } }
end
