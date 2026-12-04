-- Shows the curtain (ADR-0060), hidden in the scene file, at tick 60.
function on_tick(components, tick, dt)
    if tick ~= 60 then
        return nil
    end
    local mesh = components.MeshRef
    mesh.visible = true
    return { MeshRef = mesh }
end
