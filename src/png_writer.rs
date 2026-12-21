//! Writes PNG images, still or animated, without losing anything: compressed on all cores, with
//! the filter that suits the image. Drawn blocks repeat their textures exactly, which the usual
//! choice of a filter for each line hides from the compression.

use std::cell::RefCell;
use std::io::Write;

use anyhow::Result;
use flate2::{Compress, Compression, Crc, FlushCompress, Status};
use rayon::prelude::*;

/// Each band of lines is compressed on its own.
const BAND_BYTES: usize = 1 << 20;
const LEVEL: u32 = 6;

/// Lines of each sample the filters are tried on, at most.
const SAMPLE_LINES: usize = 48;
const SAMPLES: usize = 4;
/// Images of fewer lines, such as the tiles of a map, only have one sample.
const LARGE_IMAGE: usize = 512;

/// What is stored of each byte of a pixel.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Filter {
    Itself = 0,
    /// Its difference with the pixel on the left.
    FromLeft = 1,
    /// With the pixel above.
    FromAbove = 2,
}

/// The pixels of an image, as PNG lays them out.
struct Pixels {
    bytes: Vec<u8>,
    channels: usize,
    width: usize,
}

impl Pixels {
    /// A single channel for images in shades of grey.
    fn of_grey(rgba: &[u8], width: usize) -> Option<Pixels> {
        let is_grey = |pixel: &[u8]| pixel[0] == pixel[1] && pixel[1] == pixel[2] && pixel[3] == 255;
        let bytes = || rgba.par_chunks(4).map(|pixel| pixel[0]).collect();
        rgba.par_chunks(4).all(is_grey).then(|| Pixels { bytes: bytes(), channels: 1, width })
    }

    /// Images without transparency leave out their alpha.
    fn of_rgba(rgba: &[u8], width: usize) -> Pixels {
        if rgba.par_chunks(4).any(|pixel| pixel[3] != 255) {
            return Pixels { bytes: rgba.to_vec(), channels: 4, width };
        }
        let mut bytes = vec![0; rgba.len() / 4 * 3];
        bytes.par_chunks_mut(3 * 4096).zip(rgba.par_chunks(4 * 4096)).for_each(|(out, pixels)| {
            for (out, pixel) in out.chunks_mut(3).zip(pixels.chunks(4)) {
                out.copy_from_slice(&pixel[..3]);
            }
        });
        Pixels { bytes, channels: 3, width }
    }

    fn line_bytes(&self) -> usize {
        self.width * self.channels
    }

    fn line_count(&self) -> usize {
        self.bytes.len() / self.line_bytes().max(1)
    }

    fn filtered(&self, filter: Filter, lines: std::ops::Range<usize>) -> Vec<u8> {
        let size = self.line_bytes();
        let mut out = Vec::with_capacity(lines.len() * (size + 1));
        for y in lines {
            let line = &self.bytes[y * size..][..size];
            out.push(filter as u8);
            match filter {
                Filter::FromLeft => {
                    out.extend_from_slice(&line[..self.channels]);
                    out.extend(line[self.channels..].iter().zip(line).map(|(byte, left)| byte.wrapping_sub(*left)));
                }
                Filter::FromAbove if y > 0 => {
                    let above = &self.bytes[(y - 1) * size..][..size];
                    out.extend(line.iter().zip(above).map(|(byte, above)| byte.wrapping_sub(*above)));
                }
                _ => out.extend_from_slice(line),
            }
        }
        out
    }

    /// The filter that compresses samples of the image best.
    fn best_filter(&self) -> Result<Filter> {
        let lines = self.line_count();
        let samples = if lines < LARGE_IMAGE { 1 } else { SAMPLES };
        let sample_lines = SAMPLE_LINES.min(lines.div_ceil(8));
        let filters = [Filter::Itself, Filter::FromLeft, Filter::FromAbove];
        let sizes: Vec<usize> = filters
            .par_iter()
            .map(|&filter| {
                let sample = |i: usize| {
                    let start = (lines * (2 * i + 1) / (2 * samples)).min(lines - sample_lines);
                    Ok(deflate(&self.filtered(filter, start..start + sample_lines), true)?.len())
                };
                (0..samples).into_par_iter().map(sample).sum::<Result<usize>>()
            })
            .collect::<Result<_>>()?;
        let best = (0..filters.len()).min_by_key(|&i| sizes[i]).unwrap_or(0);
        Ok(filters[best])
    }

    /// The zlib stream of the whole image.
    fn compressed(&self) -> Result<Vec<u8>> {
        let filter = self.best_filter()?;
        let lines = self.line_count();
        let band = (BAND_BYTES / (self.line_bytes() + 1)).max(1);
        let bands: Vec<(Vec<u8>, u32, usize)> = (0..lines.div_ceil(band))
            .into_par_iter()
            .map(|i| {
                let filtered = self.filtered(filter, i * band..((i + 1) * band).min(lines));
                let is_last = (i + 1) * band >= lines;
                Ok((deflate(&filtered, is_last)?, adler32(&filtered), filtered.len()))
            })
            .collect::<Result<_>>()?;
        let mut out = vec![0x78, 0x9C];
        let mut checksum = 1;
        for (compressed, band_checksum, length) in &bands {
            out.extend_from_slice(compressed);
            checksum = joined_adler32(checksum, *band_checksum, *length);
        }
        out.extend_from_slice(&checksum.to_be_bytes());
        Ok(out)
    }
}

thread_local! {
    /// Its tables are large: each thread keeps its own.
    static COMPRESS: RefCell<Compress> = RefCell::new(Compress::new(Compression::new(LEVEL), false));
}

/// `data` in raw deflate blocks, which others may follow unless it `is_last`.
fn deflate(data: &[u8], is_last: bool) -> Result<Vec<u8>> {
    COMPRESS.with_borrow_mut(|compress| deflate_with(compress, data, is_last))
}

fn deflate_with(compress: &mut Compress, data: &[u8], is_last: bool) -> Result<Vec<u8>> {
    compress.reset();
    let mut out = Vec::with_capacity(data.len() / 2 + 1024);
    let flush = if is_last { FlushCompress::Finish } else { FlushCompress::Sync };
    loop {
        let status = compress.compress_vec(&data[compress.total_in() as usize..], &mut out, flush)?;
        let is_done = if is_last {
            status == Status::StreamEnd
        } else {
            // Room left means nothing is held back.
            compress.total_in() as usize == data.len() && out.len() < out.capacity()
        };
        if is_done {
            return Ok(out);
        }
        out.reserve(out.capacity().max(1024));
    }
}

const ADLER_BASE: u32 = 65_521;

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    // As many bytes as fit in 32 bits before the remainder.
    for chunk in data.chunks(5552) {
        for &byte in chunk {
            a += byte as u32;
            b += a;
        }
        a %= ADLER_BASE;
        b %= ADLER_BASE;
    }
    b << 16 | a
}

/// The checksum of two pieces of data put together, the second `length` bytes long.
fn joined_adler32(first: u32, second: u32, length: usize) -> u32 {
    let base = ADLER_BASE as u64;
    let ([a1, b1], [a2, b2]) = ([first & 0xFFFF, first >> 16].map(u64::from), [second & 0xFFFF, second >> 16].map(u64::from));
    let a = (a1 + a2 + base - 1) % base;
    let b = (b1 + b2 + (length as u64 % base) * (a1 + base - 1)) % base;
    (b << 16 | a) as u32
}

fn write_chunk(out: &mut impl Write, kind: &[u8; 4], parts: &[&[u8]]) -> Result<()> {
    let length: usize = parts.iter().map(|part| part.len()).sum();
    out.write_all(&u32::try_from(length)?.to_be_bytes())?;
    let mut crc = Crc::new();
    for part in std::iter::once(&kind[..]).chain(parts.iter().copied()) {
        out.write_all(part)?;
        crc.update(part);
    }
    out.write_all(&crc.sum().to_be_bytes())?;
    Ok(())
}

fn write_header(out: &mut impl Write, (width, height): (usize, usize), channels: usize) -> Result<()> {
    out.write_all(b"\x89PNG\r\n\x1a\n")?;
    let color_type = match channels {
        1 => 0,
        3 => 2,
        _ => 6,
    };
    let size = [u32::try_from(width)?.to_be_bytes(), u32::try_from(height)?.to_be_bytes()].concat();
    write_chunk(out, b"IHDR", &[&size, &[8, color_type, 0, 0, 0]])
}

pub fn write(out: &mut impl Write, rgba: &[u8], (width, height): (usize, usize)) -> Result<()> {
    let pixels = Pixels::of_grey(rgba, width).unwrap_or_else(|| Pixels::of_rgba(rgba, width));
    write_header(out, (width, height), pixels.channels)?;
    write_chunk(out, b"IDAT", &[&pixels.compressed()?])?;
    write_chunk(out, b"IEND", &[])?;
    out.flush()?;
    Ok(())
}

/// An animated PNG that loops, its frames opaque.
pub struct Animation<W: Write> {
    out: W,
    size: (usize, usize),
    /// Numbers the chunks of the animation.
    sequence: u32,
}

impl<W: Write> Animation<W> {
    pub fn new(mut out: W, size: (usize, usize), frame_count: usize) -> Result<Animation<W>> {
        write_header(&mut out, size, 3)?;
        write_chunk(&mut out, b"acTL", &[&u32::try_from(frame_count)?.to_be_bytes(), &[0; 4]])?;
        Ok(Animation { out, size, sequence: 0 })
    }

    fn next_number(&mut self) -> [u8; 4] {
        self.sequence += 1;
        (self.sequence - 1).to_be_bytes()
    }

    /// A frame shown for `delay` hundredths of a second.
    pub fn write_frame(&mut self, rgba: &[u8], delay: u16) -> Result<()> {
        let is_first = self.sequence == 0;
        let data = Pixels::of_rgba(rgba, self.size.0).compressed()?;
        let number = self.next_number();
        let [width, height] = [self.size.0 as u32, self.size.1 as u32].map(u32::to_be_bytes);
        let [delay, unit] = [delay, 100].map(u16::to_be_bytes);
        write_chunk(&mut self.out, b"fcTL", &[&number, &width, &height, &[0; 8], &delay, &unit, &[0, 0]])?;
        if is_first {
            return write_chunk(&mut self.out, b"IDAT", &[&data]);
        }
        let number = self.next_number();
        write_chunk(&mut self.out, b"fdAT", &[&number, &data])
    }

    pub fn finish(mut self) -> Result<()> {
        write_chunk(&mut self.out, b"IEND", &[])?;
        self.out.flush()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Noise on part of a gradient, opaque or not.
    fn image(width: usize, height: usize, alpha: u8) -> Vec<u8> {
        let mut noise = 1u32;
        (0..width * height)
            .flat_map(|i| {
                noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let grain = if i % 7 == 0 { (noise >> 24) as u8 } else { 0 };
                [(i % width) as u8, (i / width) as u8 ^ grain, grain, if i == 5 { alpha } else { 255 }]
            })
            .collect()
    }

    #[test]
    fn images_are_read_back_whole() {
        // Large enough for several bands.
        for (width, height, alpha) in [(900, 1000, 255), (37, 11, 12), (1, 1, 255)] {
            let rgba = image(width, height, alpha);
            let mut file = Vec::new();
            write(&mut file, &rgba, (width, height)).unwrap();
            let mut reader = png::Decoder::new(&file[..]).read_info().unwrap();
            let mut read = vec![0; reader.output_buffer_size()];
            let info = reader.next_frame(&mut read).unwrap();
            let is_opaque = rgba.chunks(4).all(|pixel| pixel[3] == 255);
            assert_eq!(info.color_type, if is_opaque { png::ColorType::Rgb } else { png::ColorType::Rgba });
            let expected: Vec<u8> = if is_opaque { rgba.chunks(4).flat_map(|p| p[..3].to_vec()).collect() } else { rgba };
            assert!(read == expected, "{width} × {height}");
        }
    }

    #[test]
    fn animations_are_read_back_whole() {
        let frames = [image(40, 30, 255), vec![255; 40 * 30 * 4], image(40, 30, 255)];
        let mut file = Vec::new();
        let mut animation = Animation::new(&mut file, (40, 30), frames.len()).unwrap();
        frames.iter().for_each(|frame| animation.write_frame(frame, 7).unwrap());
        animation.finish().unwrap();
        let mut reader = png::Decoder::new(&file[..]).read_info().unwrap();
        assert_eq!(reader.info().animation_control().unwrap().num_frames, 3);
        for frame in &frames {
            let mut read = vec![0; reader.output_buffer_size()];
            reader.next_frame(&mut read).unwrap();
            assert_eq!(reader.info().frame_control().unwrap().delay_num, 7);
            assert!(read == frame.chunks(4).flat_map(|p| p[..3].to_vec()).collect::<Vec<u8>>());
        }
    }
}
