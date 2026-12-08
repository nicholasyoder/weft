-- ADR-0080: gives its entity a MeshRef without a Material, which the
-- registry's `require` refuses.
function on_tick(components, tick, dt)
    return { MeshRef = { mesh = { asset = "0000000000000000000000000000000000000000000000000000000000000000" } } }
end
