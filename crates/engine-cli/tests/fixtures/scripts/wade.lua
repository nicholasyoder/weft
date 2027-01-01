-- Walks along x at 1.2 m/s, its middle half a metre over the bed.
function on_tick(components, tick, dt, self_id)
  local p = components.Transform.position
  local x = -2.0 + 1.2 * (tick + 1) * dt
  local hit = engine.raycast({x, 3.0, p[3]}, {0, -1, 0}, 20.0)
  local y = p[2]
  if hit then y = hit.point[2] + 0.8 end
  return { Transform = { position = {x, y, p[3]} } }
end
