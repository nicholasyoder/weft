-- One metre up each tick.
function on_tick(components, tick, dt)
  local p = components.Transform.position
  return { Transform = { position = {p[1], p[2] + 1, p[3]} } }
end
