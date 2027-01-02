//! [`Combustion`]s a game asks for by name: guns' muzzle flashes, and
//! explosions by their size. Each is only a `Combustion`, to change as one
//! likes.

use glam::{Quat, Vec3};

use crate::{Combustion, Debris, FireLight, FireSource, Sparks};

/// What a gun lets out at its muzzle in a shot.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MuzzleFlash {
    /// Metres a side of the box its gas is in.
    pub size: f32,
    /// m/s out of the bore, and how wide that is, metres from its middle.
    pub jet: f32,
    pub bore: f32,
    /// Which ways gas is let out of its flash hider or brake, 1 being
    /// `side` m/s: +x right, +y up, -z ahead.
    pub ports: &'static [[f32; 3]],
    pub side: f32,
    /// Seconds it's let out for.
    pub lasts: f32,
    /// How much of its powder burns in the open: the rest of it is smoke.
    pub burns: f32,
    /// How much smoke trickles out of the bore after.
    pub smoke: f32,
    pub brightness: f32,
    /// How bright it lights the scene, and metres it does.
    pub gain: f32,
    pub range: f32,
}

impl MuzzleFlash {
    /// A 5.56 mm carbine with a birdcage flash hider: an M4A1.
    pub const CARBINE: Self = Self {
        size: 0.9,
        jet: 62.0,
        bore: 0.012,
        ports: &[[1.0, 0.1, -0.5], [-1.0, 0.1, -0.5], [0.0, 1.0, -0.5]],
        side: 19.0,
        lasts: 0.014,
        burns: 0.9,
        smoke: 0.9,
        brightness: 8.0,
        gain: 10.0,
        range: 9.0,
    };
    /// A 5.45 mm rifle with a two-chamber muzzle brake, which throws as
    /// much to its sides as ahead: an AK-74.
    pub const BRAKED_RIFLE: Self = Self {
        size: 1.1,
        jet: 58.0,
        bore: 0.013,
        ports: &[
            [1.0, 0.25, 0.1],
            [-1.0, 0.25, 0.1],
            [0.9, 0.1, -0.5],
            [-0.9, 0.1, -0.5],
        ],
        side: 34.0,
        lasts: 0.014,
        burns: 1.0,
        smoke: 1.2,
        brightness: 8.0,
        gain: 11.0,
        range: 11.0,
    };
    /// A 12-gauge with an open bore: a Benelli M4. Long, wide and smoky.
    pub const SHOTGUN: Self = Self {
        size: 1.5,
        jet: 80.0,
        bore: 0.026,
        ports: &[],
        side: 0.0,
        lasts: 0.018,
        burns: 1.0,
        smoke: 2.2,
        brightness: 7.0,
        gain: 7.0,
        range: 13.0,
    };
    /// A 9 mm pistol: a Glock 19. Short and round, out of a short barrel.
    pub const PISTOL: Self = Self {
        size: 0.6,
        jet: 30.0,
        bore: 0.011,
        ports: &[],
        side: 0.0,
        lasts: 0.014,
        burns: 0.9,
        smoke: 0.7,
        brightness: 8.0,
        gain: 14.0,
        range: 7.0,
    };
    /// A drone's small fast gun: a star of four and a short jet.
    pub const DRONE_GUN: Self = Self {
        size: 0.7,
        jet: 42.0,
        bore: 0.010,
        ports: &[
            [0.7, 0.7, -0.4],
            [-0.7, 0.7, -0.4],
            [0.7, -0.7, -0.4],
            [-0.7, -0.7, -0.4],
        ],
        side: 20.0,
        lasts: 0.014,
        burns: 0.9,
        smoke: 0.4,
        brightness: 9.0,
        gain: 14.0,
        range: 9.0,
    };

    /// Its `Combustion`, for an entity that stays with the gun: its
    /// `Transform` is the muzzle's tip, -z of it turned by `aim` is ahead,
    /// and each shot is a [`Combustion::fire`]. For a gun that's a view
    /// model set `over_view_models`.
    pub fn combustion(&self) -> Combustion {
        let powder = FireSource {
            fuel: self.burns,
            temperature: 2500.0,
            uneven: 0.5,
            duration: Some(self.lasts),
            ..FireSource::default()
        };
        let mut sources = vec![FireSource {
            to: Some([0.0, 0.0, -1.5 * self.bore]),
            radius: self.bore,
            velocity: [0.0, 0.0, -self.jet],
            ..powder.clone()
        }];
        sources.extend(self.ports.iter().map(|way| {
            let way = Vec3::from(*way);
            let at = Vec3::new(0.0, 0.0, 0.02) + way * self.bore;
            FireSource {
                at: at.to_array(),
                to: Some((at + way * self.bore).to_array()),
                radius: 0.8 * self.bore,
                velocity: (way * self.side).to_array(),
                ..powder.clone()
            }
        }));
        sources.push(FireSource {
            radius: self.bore,
            fuel: 0.0,
            temperature: 900.0,
            smoke: self.smoke,
            velocity: [0.0, 0.1, -0.3],
            uneven: 0.3,
            start: 0.05,
            duration: Some(0.5),
            ..FireSource::default()
        });
        Combustion {
            fuel: "propellant".to_string(),
            size: [self.size; 3],
            cells: 64,
            anchor: [0.5; 3],
            ahead: 0.34 * self.size,
            aim: Quat::IDENTITY,
            sources,
            triggered: true,
            linger: Some(1.2),
            light: Some(FireLight {
                at: [0.0, 0.0, -0.15 * self.size],
                range: self.range,
                shadows: false,
                gain: self.gain,
            }),
            floor: false,
            substeps: 6,
            iterations: 12,
            detail: 0.5,
            brightness: self.brightness,
            ..Combustion::default()
        }
    }
}

impl Combustion {
    /// A charge going off in the air, whose fireball is about `radius`
    /// metres across from its middle, which is its `Transform`: it's lit as
    /// it's spawned, and takes its entity with it once its smoke is gone.
    /// 2 is a drone's, 4 a car's.
    pub fn explosion(radius: f32) -> Self {
        // Bigger ones go slower for their size.
        let quick = radius.max(0.1).sqrt();
        Self {
            fuel: "explosive".to_string(),
            size: [5.0 * radius; 3],
            cells: 80,
            // More over it than under.
            anchor: [0.5, 0.36, 0.5],
            sources: vec![FireSource {
                radius: 0.42 * radius,
                fuel: 1.0,
                temperature: 2600.0,
                blast: 15.0 * quick,
                uneven: 0.8,
                duration: Some(0.05),
                ..FireSource::default()
            }],
            linger: Some(5.0),
            despawn: true,
            debris: Some(Debris {
                count: 12,
                speed: [5.0 * quick, 11.0 * quick],
                radius: 0.05 * radius,
                life: 1.2,
            }),
            sparks: Some(Sparks {
                count: 500,
                speed: 13.0 * quick,
                life: 2.0,
                size: 0.02,
                burst: true,
            }),
            light: Some(FireLight {
                at: [0.0, 0.3 * radius, 0.0],
                range: 15.0 * radius,
                shadows: false,
                gain: 6.0,
            }),
            floor: false,
            substeps: 2,
            iterations: 20,
            detail: 0.7,
            brightness: 1.7,
            ..Self::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_is_one_that_can_be() {
        for gun in [
            MuzzleFlash::CARBINE,
            MuzzleFlash::BRAKED_RIFLE,
            MuzzleFlash::SHOTGUN,
            MuzzleFlash::PISTOL,
            MuzzleFlash::DRONE_GUN,
        ] {
            let it = gun.combustion();
            it.validate().unwrap();
            assert!(it.triggered && !it.despawn && it.grid() == [64; 3]);
        }
        for radius in [0.5, 2.0, 8.0] {
            let it = Combustion::explosion(radius);
            it.validate().unwrap();
            assert!(!it.triggered && it.despawn);
        }
    }
}
