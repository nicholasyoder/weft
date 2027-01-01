-- Leaves the floor at 6 m/s at tick 30, if nothing solid is over it: the
-- trigger zone it sits under isn't (ADR-0119).
function on_tick(components, tick, dt)
  if tick ~= 30 then return nil end
  local p = components.Transform.position
  if engine.raycast(p, {0, 2, 0}, 10.0) ~= nil then
    error("something is over it")
  end
  return { InitialVelocity = { linear = {0, 6, 0} } }
end
