//! A turntable: the camera going once round the scene, as an animated GIF or PNG.

use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

use anyhow::{Context, Result, ensure};

use crate::gif::{GifWriter, Palette};
use crate::png_writer::Animation;
use crate::render::Canvas;

/// The shortest a frame can last, in hundredths of a second: viewers slow down faster GIFs.
const SHORTEST_FRAME: f32 = 2.0;

/// Frames a GIF's palette is made from, spread over the turn.
const PALETTE_FRAMES: usize = 4;

/// Frames of a GIF compressed together, on all cores.
const FRAMES_AT_ONCE: usize = 16;

pub fn is_gif(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("gif"))
}

/// The shortest turn of `frame_count` frames, in seconds.
pub fn shortest_turn(frame_count: usize) -> f32 {
    frame_count as f32 * SHORTEST_FRAME / 100.0
}

/// How long frame `i` lasts, in hundredths of a second: rounded so that the whole turn lasts
/// `seconds`.
fn delay(i: usize, frame_count: usize, seconds: f32) -> u16 {
    let end = |i: usize| (i as f64 * seconds as f64 * 100.0 / frame_count as f64).round();
    (end(i + 1) - end(i)) as u16
}

/// Writes the `frame_count` views that `draw` gives, all of one size, by their share of the
/// turn (from 0 to 1), which lasts `seconds`: a GIF or a PNG, by the extension of `path`.
/// Returns that size.
pub fn write_turntable(
    path: &Path,
    frame_count: usize,
    seconds: f32,
    mut draw: impl FnMut(f32) -> Canvas,
) -> Result<(usize, usize)> {
    let mut frame = |i: usize| draw(i as f32 / frame_count as f32);
    let delay = |i: usize| delay(i, frame_count, seconds);
    let first = frame(0);
    let size = (first.width, first.height);
    ensure!(size.0 > 0 && size.1 > 0, "nothing to draw");
    let file = BufWriter::new(File::create(path).with_context(|| format!("creating {}", path.display()))?);

    if is_gif(path) {
        let step = frame_count.div_ceil(PALETTE_FRAMES);
        let mut sampled = vec![Some(first)];
        sampled.extend((step..frame_count).step_by(step).map(|i| Some(frame(i))));
        let pixels: Vec<&[u8]> = sampled.iter().flatten().map(|canvas| &canvas.rgba[..]).collect();
        let mut writer = GifWriter::new(file, Palette::of(&pixels), size)?;
        for start in (0..frame_count).step_by(FRAMES_AT_ONCE) {
            let range = start..(start + FRAMES_AT_ONCE).min(frame_count);
            let canvases: Vec<Canvas> = range
                .clone()
                .map(|i| if i % step == 0 { sampled[i / step].take() } else { None }.unwrap_or_else(|| frame(i)))
                .collect();
            let frames: Vec<(&[u8], u16)> = canvases.iter().zip(range).map(|(canvas, i)| (&canvas.rgba[..], delay(i))).collect();
            writer.write_frames(&frames)?;
        }
        writer.finish()?;
        return Ok(size);
    }

    let mut animation = Animation::new(file, size, frame_count)?;
    animation.write_frame(&first.rgba, delay(0))?;
    for i in 1..frame_count {
        animation.write_frame(&frame(i).rgba, delay(i))?;
    }
    animation.finish()?;
    Ok(size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_add_up_to_the_length_of_the_turn() {
        for (frame_count, seconds) in [(48, 4.8), (100, 4.8), (7, 10.0), (240, 60.0), (48, 0.96)] {
            let delays: Vec<u16> = (0..frame_count).map(|i| delay(i, frame_count, seconds)).collect();
            assert_eq!(delays.iter().sum::<u16>(), (seconds * 100.0).round() as u16, "{frame_count} {seconds}");
            assert!(delays.iter().all(|&delay| delay >= SHORTEST_FRAME as u16));
        }
    }
}
