-- ADR-0090: a sphere with no radius isn't a question physics can answer:
-- the call fails with PHYSICS_INVALID_QUERY in its message.
function on_tick(components, tick, dt)
  engine.shape_cast({kind = "sphere", radius = 0}, {0, 10, 2}, {0, -1, 0}, 20)
  return {}
end
