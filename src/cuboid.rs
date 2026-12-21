//! `.cuboid` files: schematics written as a list of blocks.
//!
//! Gzipped, big-endian, texts as Java writes them (length on 2 bytes, then UTF-8):
//!
//! - a version byte, 1 or 2, then the size and the number of blocks as 4-byte numbers;
//! - the blocks: their place (3 × 2 bytes), then a numeric id and its variant (version 1, 2 + 1
//!   bytes) or the material's name and a block string (version 2), and what they keep;
//! - named points and entities, left out here.
//!
//! Air is not written.

use std::collections::HashMap;
use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};

use crate::chunk::BlockState;
use crate::legacy;
use crate::nbt::Tag;
use crate::schematic::{Builder, Schematic, state_of_string};

pub const EXTENSION: &str = "cuboid";
const BANNER: u8 = 2;
const SIGN: u8 = 3;

pub fn is_cuboid(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case(EXTENSION))
}

pub fn read(path: &Path) -> Result<Schematic> {
    let file = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let mut data = Vec::new();
    decompress(&file, &mut data).with_context(|| format!("decompressing {}", path.display()))?;
    parse(&data).with_context(|| format!("schematic {}", path.display()))
}

/// Some writers know the number of blocks last, and put the header in a gzip stream of its own.
fn decompress(file: &[u8], data: &mut Vec<u8>) -> std::io::Result<usize> {
    flate2::read::MultiGzDecoder::new(file).read_to_end(data)
}

fn parse(data: &[u8]) -> Result<Schematic> {
    let mut input = Input(data);
    let version = input.byte()?;
    ensure!(matches!(version, 1 | 2), "unknown version: {version}");
    let size = [input.int()?, input.int()?, input.int()?];
    let mut builder = Builder::new(size.map(|side| side.max(0) as usize))?;
    for _ in 0..input.int()? {
        let place = [input.short()?, input.short()?, input.short()?].map(i64::from);
        let state = if version == 1 {
            let (id, variant) = (input.short()? as u16, input.byte()?);
            BlockState { name: legacy::modern_name(id, variant), properties: Vec::new() }
        } else {
            let (material, text) = (input.text()?, input.text()?);
            if text.is_empty() { state_of_string(&material.to_ascii_lowercase()) } else { state_of_string(&text) }
        };
        let state = builder.state(state);
        builder.set(place, state);
        if input.byte()? != 0 {
            let length = input.int()?;
            if let Some(kept) = kept_data(Input(input.bytes(length.max(0) as usize)?)) {
                builder.keep(place, kept);
            }
        }
    }
    Ok(builder.finish())
}

/// What banners and signs keep, as the game writes it; the rest does not show.
fn kept_data(mut input: Input) -> Option<Tag> {
    let compound = |entries: Vec<(String, Tag)>| Tag::Compound(HashMap::from_iter(entries));
    match input.byte().ok()? {
        BANNER => {
            let _base = input.byte().ok()?;
            let mut patterns = Vec::new();
            for _ in 0..input.int().ok()? {
                let (pattern, color) = (input.text().ok()?, input.byte().ok()?);
                patterns.push(compound(vec![
                    ("pattern".to_owned(), Tag::String(pattern)),
                    ("color".to_owned(), Tag::Int(color as i32)),
                ]));
            }
            Some(compound(vec![("id".to_owned(), Tag::String("banner".to_owned())), ("patterns".to_owned(), Tag::List(patterns))]))
        }
        SIGN => {
            let mut entries = vec![("id".to_owned(), Tag::String("sign".to_owned()))];
            for line in 1..=4 {
                entries.push((format!("Text{line}"), Tag::String(without_codes(&input.text().ok()?))));
            }
            Some(compound(entries))
        }
        _ => None,
    }
}

/// Without the `§a` colour codes.
fn without_codes(text: &str) -> String {
    let mut out = String::new();
    let mut letters = text.chars();
    while let Some(letter) = letters.next() {
        if letter == '§' {
            letters.next();
        } else {
            out.push(letter);
        }
    }
    out
}

struct Input<'a>(&'a [u8]);

impl<'a> Input<'a> {
    fn bytes(&mut self, count: usize) -> Result<&'a [u8]> {
        let Some((read, rest)) = self.0.split_at_checked(count) else { bail!("the file is cut short") };
        self.0 = rest;
        Ok(read)
    }

    fn byte(&mut self) -> Result<u8> {
        Ok(self.bytes(1)?[0])
    }

    fn short(&mut self) -> Result<i16> {
        let read = self.bytes(2)?;
        Ok(i16::from_be_bytes([read[0], read[1]]))
    }

    fn int(&mut self) -> Result<i32> {
        let read = self.bytes(4)?;
        Ok(i32::from_be_bytes([read[0], read[1], read[2], read[3]]))
    }

    fn text(&mut self) -> Result<String> {
        let length = self.short()? as u16 as usize;
        Ok(String::from_utf8_lossy(self.bytes(length)?).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    fn text(out: &mut Vec<u8>, text: &str) {
        out.extend((text.len() as u16).to_be_bytes());
        out.extend(text.as_bytes());
    }

    fn ints(out: &mut Vec<u8>, values: &[i32]) {
        values.iter().for_each(|value| out.extend(value.to_be_bytes()));
    }

    fn place(out: &mut Vec<u8>, at: [i16; 3]) {
        at.iter().for_each(|c| out.extend(c.to_be_bytes()));
    }

    #[test]
    fn modern_cuboids_are_read() {
        let mut data = vec![2];
        ints(&mut data, &[4, 2, 3, 2]);
        place(&mut data, [3, 1, 2]);
        text(&mut data, "OAK_STAIRS");
        text(&mut data, "minecraft:oak_stairs[facing=east]");
        data.push(0);
        place(&mut data, [0, 0, 1]);
        text(&mut data, "OAK_SIGN");
        text(&mut data, "minecraft:oak_sign[rotation=4]");
        data.push(1);
        let mut sign = vec![SIGN];
        ["§6Bonjour", "", "", ""].into_iter().for_each(|line| text(&mut sign, line));
        ints(&mut data, &[sign.len() as i32]);
        data.extend(sign);

        let schematic = parse(&data).unwrap();
        assert_eq!(schematic.size, [4, 2, 3]);
        let blocks: Vec<_> = schematic.blocks().filter(|(_, state)| *state != 0).collect();
        assert_eq!(blocks, vec![([0, 0, 1], 2), ([3, 1, 2], 1)]);
        assert_eq!(schematic.states()[1].properties, vec![("facing".into(), "east".into())]);
        assert_eq!(schematic.data()[&[0, 0, 1]].get("Text1").and_then(Tag::as_str), Some("Bonjour"));
        assert!(parse(&data[..data.len() - 3]).is_err(), "cut short");
    }

    #[test]
    fn cuboids_may_be_in_several_gzip_streams() {
        let gzip = |data: &[u8]| {
            let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            encoder.write_all(data).unwrap();
            encoder.finish().unwrap()
        };
        let file = [gzip(b"header"), gzip(b" and blocks")].concat();
        let mut data = Vec::new();
        decompress(&file, &mut data).unwrap();
        assert_eq!(data, b"header and blocks");
    }

    #[test]
    fn old_cuboids_hold_numeric_ids() {
        let mut data = vec![1];
        ints(&mut data, &[1, 1, 1, 1]);
        place(&mut data, [0, 0, 0]);
        data.extend([0, 35, 14, 0]);
        ints(&mut data, &[0]);
        assert_eq!(parse(&data).unwrap().states()[1].name, "minecraft:red_wool");
    }
}
