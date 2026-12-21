//! What lights the world at each hour: the sun, the moon facing it, and the colours of the sky.

use std::f32::consts::PI;

use glam::{Quat, Vec3};

pub const NOON: f32 = 12.0;
pub const MIDNIGHT: f32 = 0.0;

/// How far the sun's path leans to the south, and turns from due east: shadows are never
/// lined up with the blocks.
const PATH_LEAN: f32 = 0.50;
const PATH_TURN: f32 = 0.35;

/// Linear colours.
#[derive(Debug, Clone, Copy)]
pub struct Daylight {
    pub towards_sun: Vec3,
    /// Of the sun, or of the moon once it has set; the one that casts the shadows.
    pub towards_light: Vec3,
    pub direct_light: Vec3,
    /// Light of the sky, reaching shadows too.
    pub sky_light: Vec3,
    pub zenith: Vec3,
    pub horizon: Vec3,
    /// Around the sun, near the horizon.
    pub sun_glow: Vec3,
    /// From 0 to 1.
    pub stars: f32,
    /// Light of blocks (torches, lava) at their brightest, and how bright those blocks are.
    pub block_light: Vec3,
    pub glow: f32,
}

struct Moment {
    /// Height of the sun, from -1 to 1 (straight up).
    sun_height: f32,
    sun: [f32; 3],
    sky_light: [f32; 3],
    /// sRGB, like the next two.
    zenith: [u8; 3],
    horizon: [u8; 3],
    sun_glow: [u8; 3],
}

/// From night to full day, the colours in between being mixed.
const MOMENTS: [Moment; 6] = [
    Moment {
        sun_height: -0.28,
        sun: [0.0; 3],
        sky_light: [0.062, 0.088, 0.170],
        zenith: [8, 12, 32],
        horizon: [26, 37, 74],
        sun_glow: [0; 3],
    },
    Moment {
        sun_height: -0.09,
        sun: [0.0; 3],
        sky_light: [0.130, 0.140, 0.240],
        zenith: [28, 36, 82],
        horizon: [96, 84, 122],
        sun_glow: [150, 70, 50],
    },
    Moment {
        sun_height: 0.02,
        sun: [0.90, 0.36, 0.13],
        sky_light: [0.290, 0.250, 0.340],
        zenith: [58, 76, 138],
        horizon: [206, 146, 130],
        sun_glow: [190, 100, 40],
    },
    Moment {
        sun_height: 0.16,
        sun: [1.95, 1.10, 0.52],
        sky_light: [0.350, 0.320, 0.400],
        zenith: [78, 112, 180],
        horizon: [232, 190, 160],
        sun_glow: [170, 95, 35],
    },
    Moment {
        sun_height: 0.38,
        sun: [1.55, 1.24, 0.84],
        sky_light: [0.290, 0.325, 0.415],
        zenith: [84, 140, 215],
        horizon: [184, 208, 232],
        sun_glow: [70, 50, 25],
    },
    Moment {
        sun_height: 0.80,
        sun: [1.28, 1.14, 0.90],
        sky_light: [0.265, 0.315, 0.410],
        zenith: [88, 150, 228],
        horizon: [168, 204, 240],
        sun_glow: [30, 28, 20],
    },
];

const MOONLIGHT: Vec3 = Vec3::new(0.085, 0.115, 0.205);
const NIGHT_BLOCK_LIGHT: Vec3 = Vec3::new(1.60, 1.02, 0.50);
const NIGHT_GLOW: f32 = 1.5;

impl Daylight {
    /// The sun rises at 6 and sets at 18.
    pub fn at(hour: f32) -> Daylight {
        let towards_sun = towards_sun(hour);
        let height = towards_sun.y;
        let after = MOMENTS.iter().position(|moment| moment.sun_height >= height).unwrap_or(MOMENTS.len() - 1).max(1);
        let (before, after) = (&MOMENTS[after - 1], &MOMENTS[after]);
        let share = ((height - before.sun_height) / (after.sun_height - before.sun_height)).clamp(0.0, 1.0);
        let mixed = |a: [f32; 3], b: [f32; 3]| Vec3::from(a).lerp(Vec3::from(b), share);
        let mixed_srgb = |a: [u8; 3], b: [u8; 3]| mixed(a.map(srgb_to_linear), b.map(srgb_to_linear));

        let night = smoothstep(0.10, -0.15, height);
        // Sun and moon both fade out on the horizon: shadows change sides unnoticed.
        let (towards_light, direct_light) = if height > 0.0 {
            (towards_sun, mixed(before.sun, after.sun) * smoothstep(0.0, 0.07, height))
        } else {
            (-towards_sun, MOONLIGHT * smoothstep(0.0, -0.20, height))
        };
        Daylight {
            towards_sun,
            towards_light,
            direct_light,
            sky_light: mixed(before.sky_light, after.sky_light),
            zenith: mixed_srgb(before.zenith, after.zenith),
            horizon: mixed_srgb(before.horizon, after.horizon),
            sun_glow: mixed_srgb(before.sun_glow, after.sun_glow),
            stars: smoothstep(-0.05, -0.25, height),
            block_light: NIGHT_BLOCK_LIGHT * night,
            glow: 1.0 + (NIGHT_GLOW - 1.0) * night,
        }
    }
}

fn towards_sun(hour: f32) -> Vec3 {
    let angle = (hour - 6.0) / 12.0 * PI;
    let path = Vec3::new(angle.cos(), angle.sin(), 0.0);
    Quat::from_rotation_y(-PATH_TURN) * Quat::from_rotation_x(PATH_LEAN) * path
}

/// `14:30`.
pub fn clock(hour: f32) -> String {
    let minutes = (hour.rem_euclid(24.0) * 60.0) as u32;
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

/// From 0 at `from` to 1 at `to`, which may be the lower one.
fn smoothstep(from: f32, to: f32, value: f32) -> f32 {
    let t = ((value - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn srgb_to_linear(channel: u8) -> f32 {
    (channel as f32 / 255.0).powf(2.2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sun_goes_from_east_to_west() {
        assert!(towards_sun(7.0).x > 0.8 && towards_sun(17.0).x < -0.8);
        assert!(towards_sun(6.0).y.abs() < 1e-6 && towards_sun(18.0).y.abs() < 1e-6);
        assert!(towards_sun(NOON).y > 0.85 && towards_sun(MIDNIGHT).y < -0.85);
        // To the south at noon, as in the northern hemisphere.
        assert!(towards_sun(NOON).z > 0.3);
    }

    #[test]
    fn the_light_always_comes_from_above_and_changes_smoothly() {
        let hours = (0..24_000).map(|i| Daylight::at(i as f32 / 1000.0));
        let next_hours = (1..=24_000).map(|i| Daylight::at(i as f32 / 1000.0));
        for (now, next) in hours.zip(next_hours) {
            assert!(now.towards_light.y >= 0.0);
            for (a, b) in [(now.direct_light, next.direct_light), (now.sky_light, next.sky_light), (now.horizon, next.horizon)] {
                assert!((a - b).abs().max_element() < 0.01, "{now:?} {next:?}");
            }
        }
    }

    #[test]
    fn clocks_show_hours_and_minutes() {
        assert_eq!(clock(14.5), "14:30");
        assert_eq!(clock(24.25), "00:15");
    }
}
