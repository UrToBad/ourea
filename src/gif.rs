//! A small animated GIF writer: one palette for the whole animation, and only what changes
//! from one frame to the next is stored.

use std::io::Write;

use anyhow::{Result, ensure};
use rayon::prelude::*;

/// The last index shows what the frame before left there.
const UNCHANGED: u8 = 255;
const PALETTE_COLORS: usize = 255;

/// Bits kept of each channel: to gather similar colours, then to look up the nearest one.
const GATHER_BITS: u32 = 5;
const LOOKUP_BITS: u32 = 6;

/// The eye tells greens apart better than blues.
const CHANNEL_WEIGHTS: [f32; 3] = [2.0, 4.0, 3.0];

/// How far, in levels of a channel, dithering moves colours to hide the steps of gradients.
const DITHER: f32 = 4.0;

/// Squared distance, with those weights, up to which a colour may stand for another when that
/// makes the file lighter.
const CLOSE: f32 = 1600.0;

pub struct Palette {
    colors: Vec<[u8; 3]>,
    /// The nearest colour, by the first bits of each channel.
    nearest: Vec<u8>,
    /// For each colour, those that may stand for it, the closest first.
    close: Vec<Vec<u8>>,
}

/// Colours that will share a palette entry.
struct Group {
    /// `(mean colour, pixels)`.
    colors: Vec<([f32; 3], f32)>,
    mean: [f32; 3],
    /// Squared error summed over the pixels, on each channel.
    error: [f32; 3],
}

impl Group {
    fn new(colors: Vec<([f32; 3], f32)>) -> Group {
        let pixels: f32 = colors.iter().map(|(_, count)| count).sum();
        let mean = std::array::from_fn(|k| colors.iter().map(|(c, count)| c[k] * count).sum::<f32>() / pixels.max(1.0));
        let error =
            std::array::from_fn(|k| CHANNEL_WEIGHTS[k] * colors.iter().map(|(c, count)| (c[k] - mean[k]).powi(2) * count).sum::<f32>());
        Group { colors, mean, error }
    }

    fn total_error(&self) -> f32 {
        if self.colors.len() < 2 { 0.0 } else { self.error.iter().sum() }
    }

    /// Cut at the mean of the channel that varies most.
    fn split(self) -> [Group; 2] {
        let k = (0..3).max_by(|&a, &b| self.error[a].total_cmp(&self.error[b])).unwrap_or(0);
        let (low, high) = self.colors.into_iter().partition(|(color, _)| color[k] <= self.mean[k]);
        [Group::new(low), Group::new(high)]
    }
}

impl Palette {
    /// The palette that suits the RGBA pixels of `frames` best.
    pub fn of(frames: &[&[u8]]) -> Palette {
        let bins = 1usize << (3 * GATHER_BITS);
        let mut sums = vec![([0.0f64; 3], 0.0f64); bins];
        for pixel in frames.iter().flat_map(|frame| frame.chunks(4)) {
            let (sum, count) = &mut sums[cell_of([pixel[0], pixel[1], pixel[2]], GATHER_BITS)];
            for k in 0..3 {
                sum[k] += pixel[k] as f64;
            }
            *count += 1.0;
        }
        let colors: Vec<([f32; 3], f32)> = sums
            .into_iter()
            .filter(|(_, count)| *count > 0.0)
            .map(|(sum, count)| (sum.map(|c| (c / count) as f32), count as f32))
            .collect();
        let mut groups = vec![Group::new(colors)];
        while groups.len() < PALETTE_COLORS {
            let worst = (0..groups.len()).max_by(|&a, &b| groups[a].total_error().total_cmp(&groups[b].total_error()));
            let Some(worst) = worst.filter(|&i| groups[i].total_error() > 0.0) else { break };
            let halves = groups.swap_remove(worst).split();
            groups.extend(halves);
        }
        let colors: Vec<[u8; 3]> = groups.iter().map(|group| group.mean.map(|c| c.round() as u8)).collect();

        let levels = 1usize << LOOKUP_BITS;
        let middle = |level: usize| (level as f32 + 0.5) * 256.0 / levels as f32;
        let nearest = (0..levels.pow(3))
            .into_par_iter()
            .map(|cell| {
                let color = [middle(cell / levels / levels), middle(cell / levels % levels), middle(cell % levels)];
                let distance = |c: &[u8; 3]| (0..3).map(|k| CHANNEL_WEIGHTS[k] * (c[k] as f32 - color[k]).powi(2)).sum::<f32>();
                (0..colors.len()).min_by(|&a, &b| distance(&colors[a]).total_cmp(&distance(&colors[b]))).unwrap_or(0) as u8
            })
            .collect();
        let close = colors
            .iter()
            .enumerate()
            .map(|(i, color)| {
                let distance = |c: &[u8; 3]| -> f32 {
                    (0..3).map(|k| CHANNEL_WEIGHTS[k] * (c[k] as f32 - color[k] as f32).powi(2)).sum()
                };
                let others = colors.iter().enumerate().filter(|&(other, _)| other != i).map(|(other, c)| (distance(c), other as u8));
                let mut close: Vec<(f32, u8)> = others.filter(|(distance, _)| *distance < CLOSE).collect();
                close.sort_by(|a, b| a.0.total_cmp(&b.0));
                close.into_iter().map(|(_, other)| other).collect()
            })
            .collect();
        Palette { colors, nearest, close }
    }

    /// The palette index of each RGBA pixel. The dithering depends on the place alone, so that
    /// what stands still does not flicker.
    fn indices(&self, rgba: &[u8], width: usize) -> Vec<u8> {
        let mut indices = vec![0; rgba.len() / 4];
        indices.par_chunks_mut(width).zip(rgba.par_chunks(width * 4)).enumerate().for_each(|(y, (line, pixels))| {
            for (x, (index, pixel)) in line.iter_mut().zip(pixels.chunks(4)).enumerate() {
                let shift = (dither_threshold(x, y) - 0.5) * DITHER;
                let color = std::array::from_fn(|k| (pixel[k] as f32 + shift).round().clamp(0.0, 255.0) as u8);
                *index = self.nearest[cell_of(color, LOOKUP_BITS)];
            }
        });
        indices
    }
}

fn cell_of(color: [u8; 3], bits: u32) -> usize {
    color.iter().fold(0, |cell, &c| cell << bits | (c >> (8 - bits)) as usize)
}

/// Ordered dithering (an 8 × 8 Bayer matrix), from 0 to 1.
fn dither_threshold(x: usize, y: usize) -> f32 {
    let mut value = 0;
    for bit in 0..3 {
        let (bx, by) = (x >> bit & 1, y >> bit & 1);
        value = value << 2 | (bx ^ by) << 1 | by;
    }
    (value as f32 + 0.5) / 64.0
}

pub struct GifWriter<W: Write> {
    out: W,
    palette: Palette,
    width: usize,
    height: usize,
    /// What the frames so far left on screen.
    shown: Vec<u8>,
}

impl<W: Write> GifWriter<W> {
    /// The animation loops.
    pub fn new(mut out: W, palette: Palette, (width, height): (usize, usize)) -> Result<GifWriter<W>> {
        ensure!(width <= 0xFFFF && height <= 0xFFFF, "a GIF cannot be larger than 65535 pixels");
        out.write_all(b"GIF89a")?;
        out.write_all(&(width as u16).to_le_bytes())?;
        out.write_all(&(height as u16).to_le_bytes())?;
        // A palette of 256 colours for all the frames.
        out.write_all(&[0xF7, 0, 0])?;
        for i in 0..256 {
            out.write_all(&palette.colors.get(i).copied().unwrap_or_default())?;
        }
        out.write_all(b"\x21\xFF\x0BNETSCAPE2.0\x03\x01\0\0\0")?;
        Ok(GifWriter { out, palette, width, height, shown: Vec::new() })
    }

    /// Frames in a row, each with the hundredths of a second it is shown for.
    pub fn write_frames(&mut self, frames: &[(&[u8], u16)]) -> Result<()> {
        ensure!(frames.iter().all(|(rgba, _)| rgba.len() == self.width * self.height * 4), "a frame of another size");
        let indices: Vec<Vec<u8>> = frames.par_iter().map(|(rgba, _)| self.palette.indices(rgba, self.width)).collect();
        let compressed: Vec<Vec<u8>> = (0..frames.len())
            .into_par_iter()
            .map(|i| {
                let before = if i > 0 { &indices[i - 1] } else { &self.shown };
                if before.is_empty() {
                    return compress(&indices[i], &self.palette.close);
                }
                let changes = indices[i].iter().zip(before).map(|(new, old)| if new == old { UNCHANGED } else { *new });
                compress(&changes.collect::<Vec<u8>>(), &self.palette.close)
            })
            .collect();
        for (data, (_, delay)) in compressed.iter().zip(frames) {
            self.write_image(data, *delay)?;
        }
        if let Some(last) = indices.into_iter().next_back() {
            self.shown = last;
        }
        Ok(())
    }

    fn write_image(&mut self, data: &[u8], delay: u16) -> Result<()> {
        // Frames stay under the next one, whose unchanged pixels are transparent.
        self.out.write_all(&[0x21, 0xF9, 4, 0b0000_0101])?;
        self.out.write_all(&delay.to_le_bytes())?;
        self.out.write_all(&[UNCHANGED, 0, 0x2C, 0, 0, 0, 0])?;
        self.out.write_all(&(self.width as u16).to_le_bytes())?;
        self.out.write_all(&(self.height as u16).to_le_bytes())?;
        self.out.write_all(&[0, 8])?;
        for block in data.chunks(255) {
            self.out.write_all(&[block.len() as u8])?;
            self.out.write_all(block)?;
        }
        self.out.write_all(&[0])?;
        Ok(())
    }

    pub fn finish(mut self) -> Result<()> {
        self.out.write_all(&[0x3B])?;
        self.out.flush()?;
        Ok(())
    }
}

const CLEAR_CODE: u16 = 256;
const END_CODE: u16 = 257;
const MAX_CODES: u16 = 4096;

/// LZW with codes of 9 to 12 bits, as GIF wants it for 256 colours. A run goes on through the
/// colours `close` to the ones asked for when those would end it.
fn compress(indices: &[u8], close: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::with_capacity(indices.len() / 2);
    let (mut pending, mut pending_bits) = (0u32, 0u32);
    let mut put = |code: u16, bits: u32| {
        pending |= (code as u32) << pending_bits;
        pending_bits += bits;
        while pending_bits >= 8 {
            out.push(pending as u8);
            pending >>= 8;
            pending_bits -= 8;
        }
    };
    // For each known run and the index after it, the code of the longer run; 0 for none.
    let mut longer = vec![0u16; MAX_CODES as usize * 256];
    let (mut next_code, mut bits) = (END_CODE + 1, 9);
    put(CLEAR_CODE, bits);
    let mut run: Option<u16> = None;
    for &index in indices {
        let Some(code) = run else {
            run = Some(index as u16);
            continue;
        };
        let slot = code as usize * 256 + index as usize;
        let others = close.get(index as usize).into_iter().flatten().map(|&other| code as usize * 256 + other as usize);
        if let Some(code) = std::iter::once(slot).chain(others).map(|slot| longer[slot]).find(|&code| code != 0) {
            run = Some(code);
            continue;
        }
        put(code, bits);
        run = Some(index as u16);
        if next_code < MAX_CODES {
            longer[slot] = next_code;
            // The reader learns each code one step later.
            if next_code == 1 << bits {
                bits += 1;
            }
            next_code += 1;
        } else {
            put(CLEAR_CODE, bits);
            longer.fill(0);
            (next_code, bits) = (END_CODE + 1, 9);
        }
    }
    if let Some(code) = run {
        put(code, bits);
        if next_code < MAX_CODES && next_code == 1 << bits {
            bits += 1;
        }
    }
    put(END_CODE, bits);
    put(0, 7);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A plain LZW reader, as a viewer has.
    fn decompress(data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut table: Vec<Vec<u8>> = Vec::new();
        let (mut at, mut bits) = (0usize, 9usize);
        let mut previous: Option<Vec<u8>> = None;
        loop {
            let code = (0..bits).fold(0usize, |code, i| code | (data[(at + i) / 8] as usize >> ((at + i) % 8) & 1) << i);
            at += bits;
            if code == CLEAR_CODE as usize {
                table = (0..258usize).map(|i| if i < 256 { vec![i as u8] } else { Vec::new() }).collect();
                (bits, previous) = (9, None);
                continue;
            }
            if code == END_CODE as usize {
                return out;
            }
            let run = match (table.get(code), &previous) {
                (Some(run), _) => run.clone(),
                (None, Some(previous)) => {
                    assert_eq!(code, table.len(), "a code not known yet");
                    let mut run = previous.clone();
                    run.push(previous[0]);
                    run
                }
                (None, None) => panic!("a code not known yet"),
            };
            if let Some(mut longer) = previous.filter(|_| table.len() < MAX_CODES as usize) {
                longer.push(run[0]);
                table.push(longer);
                if table.len() == 1 << bits && bits < 12 {
                    bits += 1;
                }
            }
            out.extend_from_slice(&run);
            previous = Some(run);
        }
    }

    #[test]
    fn compressed_frames_read_back_the_same() {
        let mut state = 1u32;
        let mut noise = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 24) as u8
        };
        let varied: Vec<u8> = (0..60_000).map(|i| if i % 5 < 3 { (i / 700) as u8 } else { noise() }).collect();
        assert_eq!(decompress(&compress(&varied, &[])), varied);
        for length in [0, 1, 2, 254, 255, 256, 257, 700, 5000] {
            let flat = vec![7; length];
            assert_eq!(decompress(&compress(&flat, &[])), flat, "{length}");
            assert_eq!(decompress(&compress(&varied[..length], &[])), &varied[..length], "{length}");
        }
    }

    #[test]
    fn few_colours_are_kept_as_they_are() {
        let pixels = [[200u8, 30, 30, 255], [30, 200, 30, 255], [30, 30, 200, 255]].concat();
        let palette = Palette::of(&[&pixels]);
        let shown: Vec<[u8; 3]> = palette.indices(&pixels, 3).iter().map(|&i| palette.colors[i as usize]).collect();
        assert_eq!(shown, [[200, 30, 30], [30, 200, 30], [30, 30, 200]]);
    }
}
