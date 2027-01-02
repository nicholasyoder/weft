// ---------------------------------------------------------------------------
// combustion_look.wgsl — what burning gas gives off and hides (ADR-0130),
// the same where its light is found (combustion_sim.wgsl) and where it's
// drawn (combustion.wgsl).
//
// Gas is a vec4: x its heat over the air's, in 1,000 K; y fuel; z smoke;
// w soot that still glows.
// ---------------------------------------------------------------------------

// The air, 1,000 K.
const AIR: f32 = 0.3;

struct FireLook {
    // What a metre of glowing soot and of smoke hides, how white the smoke
    // is, and how bright it all glows.
    hides: vec4<f32>,
    // Ignition (1,000 K), premixed, blue; drawn, whether its box has a floor.
    burns: vec4<f32>,
};

// A black body's radiance at `t` thousand kelvin, in linear RGB: Planck's
// law at the three primaries' wavelengths, 1 at 1,900 K. Its color is as
// it is. Its brightness is that to the power of 0.55, as an eye or an
// exposure that has to take in both a dull red edge and a white core sees
// it: a true one spans 1 to 100,000 between 1,200 and 2,500 K.
fn planck(t: f32) -> vec3<f32> {
    if (t < 0.65) {
        return vec3<f32>(0.0);
    }
    let waves = vec3<f32>(0.611, 0.549, 0.464);
    let fifth = vec3<f32>(11.743, 20.051, 46.495);
    let b = fifth / (exp(min(vec3<f32>(14.388) / (waves * t), vec3<f32>(80.0))) - 1.0);
    let bright = dot(b, vec3<f32>(0.2126, 0.7152, 0.0722));
    return b / bright * pow(bright / 2.528e-5, 0.55);
}

// What's catching: how much of the fuel there has both heat and air.
fn fire_catches(gas: vec4<f32>, ignition: f32, premixed: f32) -> f32 {
    let hot = smoothstep(ignition * 0.8, ignition * 1.25, gas.x + AIR);
    let air = mix(clamp(1.0 - gas.y, 0.03, 1.0), 1.0, premixed);
    return hot * air;
}

// Soot there is, and what fuel with its own air is full of as it burns.
fn fire_soot(gas: vec4<f32>, look: FireLook) -> f32 {
    return gas.w + 4.0 * look.burns.y * gas.y * fire_catches(gas, look.burns.x, look.burns.y);
}

fn fire_hides(gas: vec4<f32>, look: FireLook) -> f32 {
    return look.hides.x * fire_soot(gas, look) + look.hides.y * gas.z;
}

// Radiance a metre of it adds.
fn fire_glows(gas: vec4<f32>, look: FireLook) -> vec3<f32> {
    let absorbs = look.hides.x * fire_soot(gas, look) + look.hides.y * (1.0 - look.hides.z) * gas.z;
    var glow = planck(gas.x + AIR) * absorbs;
    if (look.burns.z > 0.0) {
        let catches = gas.y * fire_catches(gas, look.burns.x, look.burns.y);
        glow += vec3<f32>(0.03, 0.15, 1.0) * (look.burns.z * look.hides.x * 0.35 * catches);
    }
    return glow * look.hides.w;
}
