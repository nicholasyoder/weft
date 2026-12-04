-- Hides the key (ADR-0060) at tick 30, as picking it up would: it keeps
-- its MeshRef, with `visible` false.
function on_tick(components, tick, dt)
    if tick ~= 30 then
        return nil
    end
    local mesh = components.MeshRef
    mesh.visible = false
    return { MeshRef = mesh }
end
