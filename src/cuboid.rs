//! `.cuboid` files: schematics written as a list of blocks.
//!
//! Gzipped, big-endian, texts as Java writes them (length on 2 bytes, then UTF-8):
//!
//! - a version byte, 1 or 2, then the size and the number of blocks as 4-byte numbers;
//! - the blocks: their place (3 × 2 bytes), then a numeric id and its variant (version 1, 2 + 1
//!   bytes) or the material's name and a block string (version 2), and what they keep: some of it
//!   in a form of its own, then, in newer files, all of it as a structure of a single block;
//! - named points, left out here;
//! - in newer files, `ENTS` and the entities: their place (3 × 8 bytes), two angles, what they
//!   keep as text, the side they face when they hang, and what carries them.
//!
//! Air is not written.

use std::collections::HashMap;
use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};

use crate::chunk::BlockState;
use crate::decor;
use crate::legacy;
use crate::nbt::{self, Tag};
use crate::schematic::{Builder, Schematic, state_of_string};
use crate::snbt;

pub const EXTENSION: &str = "cuboid";
const BANNER: u8 = 2;
const SIGN: u8 = 3;
/// `TNBT`, at the end of what a block keeps when all of it is there.
const WHOLE_DATA: [u8; 4] = *b"TNBT";
const ENTITIES: i32 = i32::from_be_bytes(*b"ENTS");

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
            let data = input.bytes(length.max(0) as usize)?;
            if let Some(kept) = whole_data(data).unwrap_or_else(|| kept_data(Input(data))) {
                builder.keep(place, kept);
            }
        }
    }
    // Without its end, the building is still there.
    let _ = read_entities(input, &mut builder);
    Ok(builder.finish())
}

fn read_entities(mut input: Input, builder: &mut Builder) -> Result<()> {
    for _ in 0..input.int()? {
        input.text()?;
        input.text()?;
        // Its place and its angle.
        input.bytes(4 * 4)?;
        for _ in 0..input.int()? {
            input.text()?;
            input.text()?;
        }
    }
    if input.int()? != ENTITIES {
        return Ok(());
    }
    for _ in 0..input.int()? {
        let position = [input.double()?, input.double()?, input.double()?];
        let rotation = [input.float()?, input.float()?].map(Tag::Float).to_vec();
        let length = input.int()?;
        let data = snbt::parse(&String::from_utf8_lossy(input.bytes(length.max(0) as usize)?));
        let (facing, _carrier) = (input.text()?, input.int()?);
        let Ok(data) = data else { continue };
        let id = decor::entity_id(&data);
        let Tag::Compound(mut entity) = data else { continue };
        if let Some(Tag::String(content)) = entity.remove("AtlasContent") {
            add_content(&mut entity, &id, &content);
        }
        if facing.is_empty() {
            entity.insert("Rotation".to_owned(), Tag::List(rotation));
            builder.add_entity(entity, position, None);
        } else {
            // The game numbers these sides in one way for frames, in another for paintings.
            let sides = if id == "painting" { ["SOUTH", "WEST", "NORTH", "EAST", "", ""] } else { ["DOWN", "UP", "NORTH", "SOUTH", "WEST", "EAST"] };
            let side = sides.iter().position(|side| *side == facing).unwrap_or(0);
            entity.remove("facing");
            entity.insert("Facing".to_owned(), Tag::Byte(side as i8));
            builder.add_entity(entity, position, Some(position.map(|c| c.floor() as i32)));
        }
    }
    Ok(())
}

/// What the writer keeps apart, for the server leaves it out: `content` is the variant of a
/// painting, the colour of a cushion, or for a frame whether it is visible, whether it is fixed,
/// a number, its turn and its item, gzipped NBT in base 64.
fn add_content(entity: &mut HashMap<String, Tag>, id: &str, content: &str) {
    match id {
        "painting" => drop(entity.insert("variant".to_owned(), Tag::String(content.to_owned()))),
        "cushion" => drop(entity.insert("color".to_owned(), Tag::String(content.to_ascii_lowercase()))),
        _ => {
            let parts: Vec<&str> = content.split(' ').collect();
            entity.insert("Invisible".to_owned(), Tag::Byte((parts[0] == "false") as i8));
            let item = parts.get(4).and_then(|item| nbt_of(&from_base64(item)?));
            entity.extend(item.map(|item| ("Item".to_owned(), item)));
        }
    }
}

fn nbt_of(gzipped: &[u8]) -> Option<Tag> {
    let mut data = Vec::new();
    decompress(gzipped, &mut data).ok()?;
    Some(nbt::parse(&data).ok()?.1)
}

fn from_base64(text: &str) -> Option<Vec<u8>> {
    let (mut out, mut bits, mut count) = (Vec::with_capacity(text.len() * 3 / 4), 0u32, 0);
    for letter in text.trim_end_matches('=').bytes() {
        let six = match letter {
            b'A'..=b'Z' => letter - b'A',
            b'a'..=b'z' => letter - b'a' + 26,
            b'0'..=b'9' => letter - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        (bits, count) = (bits << 6 | six as u32, count + 6);
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
        }
    }
    Some(out)
}

/// What a block keeps in full, `Some(None)` when it does not show, `None` in older files.
fn whole_data(data: &[u8]) -> Option<Option<Tag>> {
    let (rest, mark) = data.split_last_chunk::<4>()?;
    let (rest, length) = rest.split_last_chunk::<4>()?;
    let start = rest.len().checked_sub(u32::from_be_bytes(*length) as usize)?;
    if *mark != WHOLE_DATA {
        return None;
    }
    let structure = nbt_of(&rest[start..])?;
    let kept = structure.get("blocks")?.as_list()?.first()?.get("nbt")?;
    let id = kept.get("id").and_then(Tag::as_str).unwrap_or("");
    Some(["sign", "banner", "decorated_pot"].iter().any(|end| id.ends_with(end)).then(|| kept.clone()))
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

    fn float(&mut self) -> Result<f32> {
        Ok(f32::from_bits(self.int()? as u32))
    }

    fn double(&mut self) -> Result<f64> {
        let read = self.bytes(8)?;
        Ok(f64::from_be_bytes(std::array::from_fn(|i| read[i])))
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
    fn entities_come_after_the_blocks() {
        let mut data = vec![2];
        ints(&mut data, &[4, 2, 3, 0, 1]);
        text(&mut data, "MARKER");
        text(&mut data, "menu");
        ints(&mut data, &[1, 1, 1, 0, 1]);
        text(&mut data, "key");
        text(&mut data, "value");
        let without = parse(&data).unwrap();
        ints(&mut data, &[ENTITIES, 4]);
        let mut entity = |position: [f64; 3], yaw: f32, snbt: &str, facing: &str| {
            position.iter().for_each(|c| data.extend(c.to_be_bytes()));
            [yaw, 0.0].iter().for_each(|angle| data.extend(angle.to_be_bytes()));
            ints(&mut data, &[snbt.len() as i32]);
            data.extend(snbt.as_bytes());
            text(&mut data, facing);
            ints(&mut data, &[-1]);
        };
        entity([1.5, 0.0, 2.25], 90.0, "{id:\"minecraft:armor_stand\",Small:1b}", "");
        entity([1.5, 1.5, 0.5], 0.0, "{id:\"minecraft:painting\",block_pos:[I;900,70,1],AtlasContent:\"minecraft:kebab\"}", "NORTH");
        entity([2.5, 1.5, 0.5], 0.0, "{id:\"minecraft:item_frame\",AtlasContent:\"false false 1.0 NONE -\"}", "EAST");
        entity([0.5, 0.0, 0.5], 0.0, "{id:\"minecraft:interaction\"}", "");

        assert!(without.entities().is_empty());
        let schematic = parse(&data).unwrap();
        let [stand, painting, frame] = schematic.entities() else { panic!("{:?}", schematic.entities()) };
        assert_eq!(decor::entity_position(stand), Some([1.5, 0.0, 2.25]));
        assert_eq!(stand.get("Rotation").unwrap().as_list().unwrap()[0], Tag::Float(90.0));
        assert_eq!(painting.get("block_pos").and_then(Tag::as_int_array), Some(&[1, 1, 0][..]));
        assert_eq!(painting.get("variant").and_then(Tag::as_str), Some("minecraft:kebab"));
        assert_eq!((painting.get("Facing"), frame.get("Facing")), (Some(&Tag::Byte(2)), Some(&Tag::Byte(5))));
        assert_eq!(frame.get("Invisible"), Some(&Tag::Byte(1)));
        assert_eq!(parse(&data[..data.len() - 90]).unwrap().size, [4, 2, 3], "cut in the entities");
    }

    #[test]
    fn newer_files_keep_all_that_a_block_does() {
        // {blocks: [{nbt: {id: "minecraft:decorated_pot"}}]}
        let kept = |id: &str| {
            let mut tag = vec![10, 0, 0, 9];
            text(&mut tag, "blocks");
            tag.extend([10, 0, 0, 0, 1, 10]);
            text(&mut tag, "nbt");
            tag.push(8);
            text(&mut tag, "id");
            text(&mut tag, id);
            tag.extend([0, 0, 0]);
            let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            encoder.write_all(&tag).unwrap();
            let gzipped = encoder.finish().unwrap();
            let mut data = [&[9], &gzipped[..]].concat();
            ints(&mut data, &[gzipped.len() as i32]);
            data.extend(WHOLE_DATA);
            data
        };
        let pot = whole_data(&kept("minecraft:decorated_pot")).unwrap().unwrap();
        assert_eq!(pot.get("id").and_then(Tag::as_str), Some("minecraft:decorated_pot"));
        assert_eq!(whole_data(&kept("minecraft:furnace")), Some(None));
        assert_eq!(whole_data(&[SIGN, 0, 0, 0, 0, 0, 0, 0, 0]), None);
        assert_eq!(from_base64("b3VyZWEh").as_deref(), Some(&b"ourea!"[..]));
        assert_eq!(from_base64("b3VyZQ==").as_deref(), Some(&b"oure"[..]));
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
