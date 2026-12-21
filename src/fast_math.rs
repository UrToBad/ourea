//! The few functions the ray tracer calls for every ray. The standard ones are slow for some
//! processors and systems, above all `exp` and `powf` on Windows.

use std::sync::LazyLock;

pub fn floor(x: f32) -> i32 {
    let truncated = x as i32;
    truncated - (truncated as f32 > x) as i32
}

/// `e^x` for `x` at 0 or below, within 0.02 %.
pub fn exp_below_zero(x: f32) -> f32 {
    let power = x * std::f32::consts::LOG2_E;
    if power < -126.0 {
        return 0.0;
    }
    let whole = floor(power);
    let f = power - whole as f32;
    let fraction = 1.0 + f * (std::f32::consts::LN_2 + f * (0.240_226_5 + f * (0.055_504_1 + f * (0.009_618_1 + f * 0.001_333_4))));
    f32::from_bits(((whole + 127) as u32) << 23) * fraction
}

pub fn srgb_to_linear(c: u8) -> f32 {
    decoded(c as f32 / 255.0)
}

fn decoded(c: f32) -> f32 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

/// The closest sRGB level.
pub fn linear_to_srgb(c: f32) -> u8 {
    const SHARES: usize = 1024;
    /// The linear value each level starts from, and the level of some values along the way.
    static LEVELS: LazyLock<([f32; 256], [u8; SHARES + 1])> = LazyLock::new(|| {
        let starts = std::array::from_fn(|level| if level == 0 { 0.0 } else { decoded((level as f32 - 0.5) / 255.0) });
        let level = |c: f32| starts.iter().rposition(|&start| start <= c).unwrap_or(0) as u8;
        (starts, std::array::from_fn(|share| level(share as f32 / SHARES as f32)))
    });
    let c = c.clamp(0.0, 1.0);
    let (starts, levels) = &*LEVELS;
    let mut level = levels[(c * SHARES as f32) as usize];
    while level < 255 && starts[level as usize + 1] <= c {
        level += 1;
    }
    level
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_functions_agree_with_the_standard_ones() {
        for i in -4000..4000 {
            let x = i as f32 * 0.013;
            assert_eq!(floor(x), x.floor() as i32);
            assert!((exp_below_zero(-x.abs()) - (-x.abs()).exp()).abs() < 2e-4, "{x}");
        }
        assert_eq!(exp_below_zero(-1000.0), 0.0);
    }

    #[test]
    fn linear_values_take_the_closest_level() {
        for i in 0..=100_000 {
            let c = i as f32 / 100_000.0;
            let encoded = if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
            let level = linear_to_srgb(c) as f32;
            assert!((encoded * 255.0 - level).abs() < 0.501, "{c}: {level}");
        }
    }
}
