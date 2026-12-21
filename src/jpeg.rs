//! A small JPEG writer, for images several times lighter than PNG: it drops details the eye
//! hardly sees.
//!
//! The image is cut into squares of 16 × 16 pixels. Each gives four 8 × 8 blocks of brightness
//! and, at half the size, one for each of the two colour channels. A cosine transform turns
//! blocks into frequencies, rounded more coarsely the finer they are, then packed with Huffman
//! codes made for the image. Every row of squares can be read on its own ("restart" markers),
//! so rows are written on all cores.

use std::io::Write;
use std::sync::LazyLock;

use anyhow::{Context, Result, bail, ensure};
use rayon::prelude::*;

/// From 1 to 100: differences with the original are hard to see from about 85.
const QUALITY: f32 = 88.0;

const SQUARE: usize = 16;

/// The order frequencies are stored in, the coarsest first.
const ZIGZAG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21, 28, 35,
    42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// The rounding steps the JPEG standard suggests at quality 50, for brightness then colour.
const STEPS: [[u8; 64]; 2] = [
    [
        16, 11, 10, 16, 24, 40, 51, 61, 12, 12, 14, 19, 26, 58, 60, 55, 14, 13, 16, 24, 40, 57, 69, 56, 14, 17, 22, 29, 51, 87,
        80, 62, 18, 22, 37, 56, 68, 109, 103, 77, 24, 35, 55, 64, 81, 104, 113, 92, 49, 64, 78, 87, 103, 121, 120, 101, 72, 92,
        95, 98, 112, 100, 103, 99,
    ],
    [
        17, 18, 24, 47, 99, 99, 99, 99, 18, 21, 26, 66, 99, 99, 99, 99, 24, 26, 56, 99, 99, 99, 99, 99, 47, 66, 99, 99, 99, 99,
        99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
        99, 99, 99, 99,
    ],
];

fn steps(table: usize) -> [u8; 64] {
    let scale = if QUALITY < 50.0 { 50.0 / QUALITY } else { 2.0 - QUALITY / 50.0 };
    STEPS[table].map(|step| (step as f32 * scale).round().clamp(1.0, 255.0) as u8)
}

/// The channel of each block of a square: brightness four times, then the two of colour.
const CHANNELS: [usize; 6] = [0, 0, 0, 0, 1, 2];

/// Frequencies of a block, rounded, in zigzag order.
type Block = [i16; 64];

/// `COSINES[f][x]`: the share of frequency `f` at pixel `x`.
static COSINES: LazyLock<[[f32; 8]; 8]> = LazyLock::new(|| {
    std::array::from_fn(|f| {
        let scale = if f == 0 { (1.0f32 / 8.0).sqrt() } else { 0.5 };
        std::array::from_fn(|x| scale * ((2 * x + 1) as f32 * f as f32 * std::f32::consts::PI / 16.0).cos())
    })
});

fn frequencies(pixels: &[f32; 64], steps: &[u8; 64]) -> Block {
    let cosines = &*COSINES;
    let mut rows = [0.0f32; 64];
    for y in 0..8 {
        for f in 0..8 {
            rows[y * 8 + f] = (0..8).map(|x| pixels[y * 8 + x] * cosines[f][x]).sum();
        }
    }
    let mut both = [0.0f32; 64];
    for f in 0..8 {
        for y in 0..8 {
            for x in 0..8 {
                both[f * 8 + x] += rows[y * 8 + x] * cosines[f][y];
            }
        }
    }
    std::array::from_fn(|i| {
        let place = ZIGZAG[i];
        let value = both[place] / steps[place] as f32;
        (value + 0.5f32.copysign(value)) as i16
    })
}

/// Shown behind what is transparent, which a JPEG cannot be.
const BACKGROUND: [u8; 3] = [20, 23, 27];

/// Brightness and colour channels, centred on 0.
fn channels_of(pixel: &[u8]) -> [f32; 3] {
    let opacity = pixel[3] as f32 / 255.0;
    let [r, g, b] = std::array::from_fn(|k| pixel[k] as f32 * opacity + BACKGROUND[k] as f32 * (1.0 - opacity));
    [
        0.299 * r + 0.587 * g + 0.114 * b - 128.0,
        -0.168_736 * r - 0.331_264 * g + 0.5 * b,
        0.5 * r - 0.418_688 * g - 0.081_312 * b,
    ]
}

/// The blocks of the row of squares starting at line `top`; the last pixels are repeated
/// beyond the edges of the image.
fn blocks_of_row(rgba: &[u8], (width, height): (usize, usize), top: usize, steps: &[[u8; 64]; 2]) -> Vec<Block> {
    let mut blocks = Vec::with_capacity(width.div_ceil(SQUARE) * CHANNELS.len());
    for left in (0..width).step_by(SQUARE) {
        let mut pixels = [[0.0f32; 64]; 6];
        for y in 0..SQUARE {
            let line = (top + y).min(height - 1) * width;
            for x in 0..SQUARE {
                let [brightness, blue, red] = channels_of(&rgba[(line + (left + x).min(width - 1)) * 4..][..4]);
                pixels[y / 8 * 2 + x / 8][y % 8 * 8 + x % 8] = brightness;
                let place = y / 2 * 8 + x / 2;
                pixels[4][place] += blue / 4.0;
                pixels[5][place] += red / 4.0;
            }
        }
        blocks.extend(pixels.iter().enumerate().map(|(i, pixels)| frequencies(pixels, &steps[(i >= 4) as usize])));
    }
    blocks
}

/// Calls `put(table, symbol, extra bits, their count)` for what a row of squares stores. Tables:
/// 0 and 1 for the mean of blocks, 2 and 3 for their other frequencies, of brightness then colour.
fn each_symbol(blocks: &[Block], mut put: impl FnMut(usize, u8, u32, u32)) {
    // A value is stored as its count of bits, then those bits.
    let bits_of = |value: i32| {
        let count = 32 - value.unsigned_abs().leading_zeros();
        let bits = if value < 0 { value + (1 << count) - 1 } else { value };
        (count, bits as u32)
    };
    let mut means = [0i32; 3];
    for (i, block) in blocks.iter().enumerate() {
        let channel = CHANNELS[i % CHANNELS.len()];
        let table = (channel > 0) as usize;
        let (count, bits) = bits_of(block[0] as i32 - means[channel]);
        means[channel] = block[0] as i32;
        put(table, count as u8, bits, count);

        let mut zeros = 0;
        for &value in &block[1..] {
            if value == 0 {
                zeros += 1;
                continue;
            }
            while zeros > 15 {
                put(2 + table, 0xF0, 0, 0);
                zeros -= 16;
            }
            let (count, bits) = bits_of(value as i32);
            put(2 + table, (zeros << 4) as u8 | count as u8, bits, count);
            zeros = 0;
        }
        if zeros > 0 {
            put(2 + table, 0, 0, 0);
        }
    }
}

struct Huffman {
    /// How many codes have each length, from 1 to 16 bits.
    counts: [u8; 16],
    /// By length of their code.
    symbols: Vec<u8>,
    /// `(code, length)` of each symbol.
    codes: [(u32, u32); 256],
}

impl Huffman {
    /// The shortest codes for symbols met `frequencies` times (annex K.2 of the standard).
    fn new(frequencies: &[u32; 256]) -> Huffman {
        // One more symbol, so that no code is made of ones only.
        let mut weights: Vec<u64> = frequencies.iter().map(|&f| f as u64).chain([1]).collect();
        let mut lengths = [0usize; 257];
        let mut groups: Vec<Vec<usize>> = (0..257).map(|symbol| vec![symbol]).collect();
        loop {
            let lightest = |weights: &[u64], but: usize| {
                (0..257).rev().filter(|&i| i != but && weights[i] > 0).min_by_key(|&i| weights[i])
            };
            let Some(a) = lightest(&weights, usize::MAX) else { break };
            let Some(b) = lightest(&weights, a) else { break };
            weights[a] += weights[b];
            weights[b] = 0;
            let merged = std::mem::take(&mut groups[b]);
            groups[a].extend(merged);
            groups[a].iter().for_each(|&symbol| lengths[symbol] += 1);
        }
        let mut counts = [0usize; 257];
        lengths.iter().filter(|&&length| length > 0).for_each(|&length| counts[length] += 1);
        // Codes longer than 16 bits are moved up, two by two.
        for length in (17..257).rev() {
            while counts[length] > 0 {
                let Some(shorter) = (1..length - 1).rev().find(|&l| counts[l] > 0) else { break };
                counts[length] -= 2;
                counts[length - 1] += 1;
                counts[shorter + 1] += 2;
                counts[shorter] -= 1;
            }
        }
        if let Some(longest) = (1..=16).rev().find(|&length| counts[length] > 0) {
            counts[longest] -= 1;
        }
        let mut symbols: Vec<u8> = (0..256).filter(|&symbol| lengths[symbol] > 0).map(|symbol| symbol as u8).collect();
        symbols.sort_by_key(|&symbol| lengths[symbol as usize]);

        let mut codes = [(0, 0); 256];
        let (mut code, mut next) = (0, 0);
        for length in 1..=16 {
            for &symbol in &symbols[next..next + counts[length]] {
                codes[symbol as usize] = (code, length as u32);
                code += 1;
            }
            next += counts[length];
            code <<= 1;
        }
        Huffman { counts: std::array::from_fn(|i| counts[i + 1] as u8), symbols, codes }
    }
}

fn pack(blocks: &[Block], tables: &[Huffman]) -> Vec<u8> {
    let mut out = Vec::with_capacity(blocks.len() * 16);
    let (mut pending, mut pending_bits) = (0u64, 0u32);
    let mut push = |bits: u32, count: u32| {
        pending = pending << count | bits as u64;
        pending_bits += count;
        while pending_bits >= 8 {
            pending_bits -= 8;
            let byte = (pending >> pending_bits) as u8;
            out.push(byte);
            if byte == 0xFF {
                // Tells it from a marker.
                out.push(0);
            }
        }
    };
    each_symbol(blocks, |table, symbol, bits, count| {
        let (code, length) = tables[table].codes[symbol as usize];
        push(code, length);
        push(bits, count);
    });
    // The last byte is filled with ones.
    push(0x7F, 7);
    out
}

fn write_segment(out: &mut impl Write, marker: u8, content: &[u8]) -> Result<()> {
    out.write_all(&[0xFF, marker])?;
    out.write_all(&u16::try_from(content.len() + 2)?.to_be_bytes())?;
    out.write_all(content)?;
    Ok(())
}

/// Transparent pixels show a dark background.
pub fn write(out: &mut impl Write, rgba: &[u8], (width, height): (usize, usize)) -> Result<()> {
    ensure!(width > 0 && height > 0, "nothing to draw");
    ensure!(width <= 0xFFFF && height <= 0xFFFF, "a JPEG cannot be larger than 65535 pixels: use a .png");
    let steps = [steps(0), steps(1)];
    let rows: Vec<Vec<Block>> =
        (0..height.div_ceil(SQUARE)).into_par_iter().map(|row| blocks_of_row(rgba, (width, height), row * SQUARE, &steps)).collect();
    let no_symbols = || [[0u32; 256]; 4];
    let frequencies = rows
        .par_iter()
        .fold(no_symbols, |mut frequencies, blocks| {
            each_symbol(blocks, |table, symbol, _, _| frequencies[table][symbol as usize] += 1);
            frequencies
        })
        .reduce(no_symbols, |a, b| std::array::from_fn(|t| std::array::from_fn(|s| a[t][s] + b[t][s])));
    let tables = frequencies.each_ref().map(Huffman::new);
    let packed: Vec<Vec<u8>> = rows.par_iter().map(|blocks| pack(blocks, &tables)).collect();

    out.write_all(&[0xFF, 0xD8])?;
    write_segment(out, 0xE0, b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0")?;
    for (i, steps) in steps.iter().enumerate() {
        write_segment(out, 0xDB, &[&[i as u8][..], &ZIGZAG.map(|place| steps[place])].concat())?;
    }
    let [h, w] = [height as u16, width as u16].map(u16::to_be_bytes);
    // Brightness at twice the size of the colour channels.
    write_segment(out, 0xC0, &[8, h[0], h[1], w[0], w[1], 3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1])?;
    for (table, id) in tables.iter().zip([0x00, 0x01, 0x10, 0x11]) {
        write_segment(out, 0xC4, &[&[id][..], &table.counts, &table.symbols].concat())?;
    }
    write_segment(out, 0xDD, &(width.div_ceil(SQUARE) as u16).to_be_bytes())?;
    write_segment(out, 0xDA, &[3, 1, 0x00, 2, 0x11, 3, 0x11, 0, 63, 0])?;
    for (i, row) in packed.iter().enumerate() {
        if i > 0 {
            out.write_all(&[0xFF, 0xD0 + ((i - 1) % 8) as u8])?;
        }
        out.write_all(row)?;
    }
    out.write_all(&[0xFF, 0xD9])?;
    out.flush()?;
    Ok(())
}

/// Reads back what [`write`] wrote (not any JPEG): the pixels, all opaque, and the size.
pub fn read(data: &[u8]) -> Result<(Vec<u8>, (usize, usize))> {
    ensure!(data.starts_with(&[0xFF, 0xD8]), "not a JPEG");
    let mut steps = [[1u8; 64]; 2];
    let mut tables: [Option<Lookup>; 4] = Default::default();
    let (mut size, mut at) = (None, 2);
    let rows = loop {
        let header = data.get(at..at + 4).context("truncated JPEG")?;
        let content = data.get(at + 4..at + 2 + u16::from_be_bytes([header[2], header[3]]) as usize).context("truncated JPEG")?;
        at += 4 + content.len();
        match (header[1], content) {
            (0xDB, [id @ 0..=1, zigzag @ ..]) if zigzag.len() == 64 => steps[*id as usize].copy_from_slice(zigzag),
            (0xC4, [id, rest @ ..]) if rest.len() >= 16 => {
                let table = (*id as usize >> 4) * 2 + (*id as usize & 15);
                *tables.get_mut(table).context("unexpected table")? = Some(Lookup::new(&rest[..16], &rest[16..])?);
            }
            (0xC0, [8, h1, h0, w1, w0, 3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1]) => {
                size = Some((u16::from_be_bytes([*w1, *w0]) as usize, u16::from_be_bytes([*h1, *h0]) as usize));
            }
            (0xE0 | 0xDD, _) => {}
            (0xDA, _) => break &data[at..],
            _ => bail!("a JPEG of another kind"),
        }
    };
    let (width, height) = size.filter(|&(width, height)| width > 0 && height > 0).context("no image")?;
    let [Some(a), Some(b), Some(c), Some(d)] = &tables else { bail!("missing table") };
    let tables = [a, b, c, d];
    let squares = width.div_ceil(SQUARE);
    let mut rgba = vec![255; width * height * 4];
    let mut bits = Bits { data: rows, pending: 0, count: 0 };
    for (i, lines) in rgba.chunks_mut(SQUARE * width * 4).enumerate() {
        if i > 0 {
            bits.next_row().context("truncated JPEG")?;
        }
        read_row(&mut bits, &tables, &steps, squares, width, lines).context("truncated JPEG")?;
    }
    Ok((rgba, (width, height)))
}

/// The symbol and the length of the code starting with any 16 bits.
struct Lookup(Vec<(u8, u8)>);

impl Lookup {
    fn new(counts: &[u8], symbols: &[u8]) -> Result<Lookup> {
        let mut entries = Vec::with_capacity(1 << 16);
        let mut symbols = symbols.iter();
        for (length, &count) in (1..=16u8).zip(counts) {
            for &symbol in symbols.by_ref().take(count as usize) {
                entries.extend(std::iter::repeat_n((symbol, length), 1 << (16 - length)));
            }
        }
        ensure!(entries.len() <= 1 << 16, "invalid table");
        entries.resize(1 << 16, (0, 0));
        Ok(Lookup(entries))
    }
}

struct Bits<'a> {
    data: &'a [u8],
    pending: u64,
    count: u32,
}

impl Bits<'_> {
    /// Keeps at least 16 bits ahead: zeros after the end of a row.
    fn fill(&mut self) {
        while self.count <= 48 {
            let byte = match self.data {
                [0xFF, 0, rest @ ..] => {
                    self.data = rest;
                    0xFF
                }
                [0xFF, ..] | [] => 0,
                [byte, rest @ ..] => {
                    self.data = rest;
                    *byte
                }
            };
            self.pending = self.pending << 8 | byte as u64;
            self.count += 8;
        }
    }

    fn take(&mut self, count: u32) -> u32 {
        self.fill();
        self.count -= count;
        (self.pending >> self.count) as u32 & ((1u32 << count) - 1)
    }

    fn symbol(&mut self, table: &Lookup) -> Option<u8> {
        self.fill();
        let (symbol, length) = table.0[(self.pending >> (self.count - 16)) as usize & 0xFFFF];
        self.count -= length as u32;
        (length > 0).then_some(symbol)
    }

    fn value(&mut self, count: u32) -> i32 {
        let bits = self.take(count) as i32;
        if count > 0 && bits < 1 << (count - 1) { bits - (1 << count) + 1 } else { bits }
    }

    /// Past the marker between two rows.
    fn next_row(&mut self) -> Option<()> {
        let marker = self.data.windows(2).position(|pair| pair[0] == 0xFF && (0xD0..=0xD7).contains(&pair[1]))?;
        *self = Bits { data: &self.data[marker + 2..], pending: 0, count: 0 };
        Some(())
    }
}

fn read_row(
    bits: &mut Bits,
    tables: &[&Lookup; 4],
    steps: &[[u8; 64]; 2],
    squares: usize,
    width: usize,
    lines: &mut [u8],
) -> Option<()> {
    let mut means = [0; 3];
    for square in 0..squares {
        let mut blocks = [[0.0f32; 64]; 6];
        for (pixels, channel) in blocks.iter_mut().zip(CHANNELS) {
            let table = (channel > 0) as usize;
            let mut frequencies = [0.0f32; 64];
            let count = bits.symbol(tables[table])? as u32;
            means[channel] += bits.value(count.min(16));
            frequencies[0] = (means[channel] * steps[table][0] as i32) as f32;
            let mut i = 1;
            while i < 64 {
                let symbol = bits.symbol(tables[2 + table])?;
                match (symbol >> 4, symbol & 15) {
                    (15, 0) => i += 16,
                    (_, 0) => break,
                    (zeros, count) => {
                        i += zeros as usize;
                        let value = bits.value(count as u32);
                        *frequencies.get_mut(*ZIGZAG.get(i)?)? = (value * steps[table][i] as i32) as f32;
                        i += 1;
                    }
                }
            }
            *pixels = pixels_of(&frequencies);
        }
        for (y, line) in lines.chunks_mut(width * 4).enumerate() {
            for x in 0..SQUARE.min(width - square * SQUARE) {
                let brightness = blocks[y / 8 * 2 + x / 8][y % 8 * 8 + x % 8] + 128.0;
                let place = y / 2 * 8 + x / 2;
                let (blue, red) = (blocks[4][place], blocks[5][place]);
                let color = [brightness + 1.402 * red, brightness - 0.344_136 * blue - 0.714_136 * red, brightness + 1.772 * blue];
                let pixel = &mut line[(square * SQUARE + x) * 4..][..3];
                (0..3).for_each(|k| pixel[k] = color[k].round().clamp(0.0, 255.0) as u8);
            }
        }
    }
    Some(())
}

/// The inverse of [`frequencies`].
fn pixels_of(frequencies: &[f32; 64]) -> [f32; 64] {
    let cosines = &*COSINES;
    let mut rows = [0.0f32; 64];
    for (f, line) in frequencies.chunks(8).enumerate().filter(|(_, line)| line.iter().any(|&value| value != 0.0)) {
        for x in 0..8 {
            rows[f * 8 + x] = (0..8).map(|g| line[g] * cosines[g][x]).sum();
        }
    }
    let mut pixels = [0.0f32; 64];
    for y in 0..8 {
        for f in 0..8 {
            for x in 0..8 {
                pixels[y * 8 + x] += rows[f * 8 + x] * cosines[f][y];
            }
        }
    }
    pixels
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn images_are_read_back() {
        let (width, height) = (83, 41);
        let pixels = (0..width * height).flat_map(|i| {
            let (x, y) = ((i % width) as u8, (i / width) as u8);
            [x * 3, y * 5, 200 - x, 255]
        });
        let rgba: Vec<u8> = pixels.collect();
        let mut file = Vec::new();
        write(&mut file, &rgba, (width, height)).unwrap();
        let (read, size) = read(&file).unwrap();
        assert_eq!(size, (width, height));
        let error: u32 = rgba.iter().zip(&read).map(|(a, b)| a.abs_diff(*b) as u32).sum();
        assert!((error as f32) < 2.0 * rgba.len() as f32, "{error}");
        assert!(super::read(&file[..file.len() / 2]).is_ok_and(|(_, read)| read == size) || super::read(&file[..200]).is_err());
    }

    #[test]
    fn huffman_codes_tell_symbols_apart() {
        // Weights like these would give codes of more than 16 bits.
        let mut frequencies = [0u32; 256];
        let (mut a, mut b) = (1, 1);
        for frequency in frequencies.iter_mut().take(30) {
            *frequency = a;
            (a, b) = (b, a + b);
        }
        let table = Huffman::new(&frequencies);
        assert_eq!(table.symbols.len(), 30);
        let codes: Vec<(u32, u32)> = table.symbols.iter().map(|&symbol| table.codes[symbol as usize]).collect();
        for (i, &(code, length)) in codes.iter().enumerate() {
            assert!((1..=16).contains(&length) && code < (1 << length) - 1, "{code:b} on {length} bits");
            for &(other, other_length) in &codes[i + 1..] {
                assert_ne!(other >> (other_length - length), code);
            }
        }
    }

    #[test]
    fn a_flat_block_only_has_a_mean() {
        let block = frequencies(&[100.0; 64], &[8; 64]);
        assert_eq!(block[0], 100);
        assert!(block[1..].iter().all(|&value| value == 0));
    }
}
