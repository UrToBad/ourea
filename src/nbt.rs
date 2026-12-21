//! Minimal NBT (Named Binary Tag) reader.
//!
//! NBT is Minecraft's binary format: a tree of typed, big-endian values. Each tag starts
//! with a one-byte id:
//!
//! | id | type        | id | type       |
//! |----|-------------|----|------------|
//! | 0  | End         | 7  | ByteArray  |
//! | 1  | Byte        | 8  | String     |
//! | 2  | Short       | 9  | List       |
//! | 3  | Int         | 10 | Compound   |
//! | 4  | Long        | 11 | IntArray   |
//! | 5  | Float       | 12 | LongArray  |
//! | 6  | Double      |    |            |

use std::collections::HashMap;
use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result, bail};
use flate2::read::GzDecoder;

/// Guards against corrupted files nesting forever.
const MAX_DEPTH: usize = 512;

const COMPOUND_ID: u8 = 10;

#[derive(Debug, Clone, PartialEq)]
pub enum Tag {
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    ByteArray(Vec<i8>),
    String(String),
    List(Vec<Tag>),
    Compound(HashMap<String, Tag>),
    IntArray(Vec<i32>),
    LongArray(Vec<i64>),
}

/// Since 1.21.5, a list mixing types stores each element in a compound under the empty key:
/// `["minecraft:stone", {Name: …}]` is saved as `[{"": "minecraft:stone"}, {Name: …}]`.
fn unwrap_mixed(tag: Tag) -> Tag {
    match tag {
        Tag::Compound(mut map) if map.len() == 1 && map.contains_key("") => map.remove("").unwrap_or(Tag::Compound(map)),
        tag => tag,
    }
}

impl Tag {
    /// `None` unless this is a Compound holding `key`.
    pub fn get(&self, key: &str) -> Option<&Tag> {
        match self {
            Tag::Compound(map) => map.get(key),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Tag::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_list(&self) -> Option<&[Tag]> {
        match self {
            Tag::List(list) => Some(list),
            _ => None,
        }
    }

    pub fn as_byte_array(&self) -> Option<&[i8]> {
        match self {
            Tag::ByteArray(values) => Some(values),
            _ => None,
        }
    }

    pub fn as_int_array(&self) -> Option<&[i32]> {
        match self {
            Tag::IntArray(values) => Some(values),
            _ => None,
        }
    }

    pub fn as_long_array(&self) -> Option<&[i64]> {
        match self {
            Tag::LongArray(values) => Some(values),
            _ => None,
        }
    }

    /// Any number.
    pub fn as_f64(&self) -> Option<f64> {
        match *self {
            Tag::Float(v) => Some(v.into()),
            Tag::Double(v) => Some(v),
            _ => self.as_i64().map(|v| v as f64),
        }
    }

    /// Any integer tag, whatever its width.
    pub fn as_i64(&self) -> Option<i64> {
        match *self {
            Tag::Byte(v) => Some(v.into()),
            Tag::Short(v) => Some(v.into()),
            Tag::Int(v) => Some(v.into()),
            Tag::Long(v) => Some(v),
            _ => None,
        }
    }
}

/// Reads a file compressed with gzip, as `level.dat` is.
pub fn read_file(path: &Path) -> Result<Tag> {
    let compressed = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let mut data = Vec::new();
    GzDecoder::new(&compressed[..]).read_to_end(&mut data).with_context(|| format!("decompressing {}", path.display()))?;
    Ok(parse(&data).with_context(|| format!("NBT of {}", path.display()))?.1)
}

/// Parses an uncompressed document into `(root name, root)`.
pub fn parse(data: &[u8]) -> Result<(String, Tag)> {
    parse_without(data, &[])
}

/// Same, leaving out the values of compounds under the keys `unwanted`, at any depth.
pub fn parse_without(data: &[u8], unwanted: &[&str]) -> Result<(String, Tag)> {
    let mut reader = Reader { data, pos: 0, unwanted };
    let id = reader.u8()?;
    if id != COMPOUND_ID {
        bail!("the NBT root must be a Compound (id 10), found id {id}");
    }
    let name = reader.string()?;
    let root = reader.payload(id, 0)?;
    Ok((name, root))
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
    unwanted: &'a [&'a str],
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.pos.checked_add(n).filter(|&end| end <= self.data.len());
        let Some(end) = end else {
            bail!("unexpected end of NBT data (position {}, {} bytes needed)", self.pos, n);
        };
        let bytes = &self.data[self.pos..end];
        self.pos = end;
        Ok(bytes)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.take(N)?.try_into().expect("take returned N bytes"))
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.array::<1>()?[0])
    }

    fn i8(&mut self) -> Result<i8> {
        Ok(i8::from_be_bytes(self.array()?))
    }

    fn i16(&mut self) -> Result<i16> {
        Ok(i16::from_be_bytes(self.array()?))
    }

    fn i32(&mut self) -> Result<i32> {
        Ok(i32::from_be_bytes(self.array()?))
    }

    fn i64(&mut self) -> Result<i64> {
        Ok(i64::from_be_bytes(self.array()?))
    }

    /// Checked against the remaining bytes, so a corrupted length never causes a huge allocation.
    fn length(&mut self, element_size: usize) -> Result<usize> {
        let len = self.i32()?;
        if len < 0 {
            bail!("negative NBT length: {len}");
        }
        let len = len as usize;
        let remaining = self.data.len() - self.pos;
        if len.saturating_mul(element_size) > remaining {
            bail!("NBT length {len} exceeds the remaining data");
        }
        Ok(len)
    }

    /// "Modified UTF-8", which is plain UTF-8 in practice.
    fn string(&mut self) -> Result<String> {
        let len = u16::from_be_bytes(self.array()?) as usize;
        Ok(String::from_utf8_lossy(self.take(len)?).into_owned())
    }

    /// Passes over a value.
    fn skip(&mut self, id: u8, depth: usize) -> Result<()> {
        if depth > MAX_DEPTH {
            bail!("NBT nested too deeply");
        }
        let size = match id {
            1 => 1,
            2 => 2,
            3 | 5 => 4,
            4 | 6 => 8,
            7 => self.length(1)?,
            8 => u16::from_be_bytes(self.array()?) as usize,
            9 => {
                let element_id = self.u8()?;
                for _ in 0..self.length(if element_id == 0 { 0 } else { 1 })? {
                    self.skip(element_id, depth + 1)?;
                }
                0
            }
            COMPOUND_ID => {
                loop {
                    let child_id = self.u8()?;
                    if child_id == 0 {
                        break;
                    }
                    self.skip(8, depth + 1)?;
                    self.skip(child_id, depth + 1)?;
                }
                0
            }
            11 => self.length(4)? * 4,
            12 => self.length(8)? * 8,
            _ => bail!("unknown NBT tag id: {id}"),
        };
        self.take(size)?;
        Ok(())
    }

    fn payload(&mut self, id: u8, depth: usize) -> Result<Tag> {
        if depth > MAX_DEPTH {
            bail!("NBT nested too deeply");
        }
        Ok(match id {
            1 => Tag::Byte(self.i8()?),
            2 => Tag::Short(self.i16()?),
            3 => Tag::Int(self.i32()?),
            4 => Tag::Long(self.i64()?),
            5 => Tag::Float(f32::from_be_bytes(self.array()?)),
            6 => Tag::Double(f64::from_be_bytes(self.array()?)),
            7 => {
                let len = self.length(1)?;
                Tag::ByteArray(self.take(len)?.iter().map(|&b| b as i8).collect())
            }
            8 => Tag::String(self.string()?),
            9 => {
                let element_id = self.u8()?;
                // Only a list of End (always empty) has zero-byte elements.
                let len = self.length(if element_id == 0 { 0 } else { 1 })?;
                if element_id == 0 {
                    if len > 0 {
                        bail!("non-empty NBT list of type End");
                    }
                    return Ok(Tag::List(Vec::new()));
                }
                let mut list = Vec::with_capacity(len);
                for _ in 0..len {
                    list.push(unwrap_mixed(self.payload(element_id, depth + 1)?));
                }
                Tag::List(list)
            }
            COMPOUND_ID => {
                let mut map = HashMap::new();
                loop {
                    let child_id = self.u8()?;
                    if child_id == 0 {
                        break;
                    }
                    let name_length = u16::from_be_bytes(self.array()?) as usize;
                    let name = String::from_utf8_lossy(self.take(name_length)?);
                    if self.unwanted.contains(&name.as_ref()) {
                        self.skip(child_id, depth + 1)?;
                        continue;
                    }
                    let name = name.into_owned();
                    let value = self.payload(child_id, depth + 1)?;
                    map.insert(name, value);
                }
                Tag::Compound(map)
            }
            11 => {
                let len = self.length(4)?;
                let mut values = Vec::with_capacity(len);
                for _ in 0..len {
                    values.push(self.i32()?);
                }
                Tag::IntArray(values)
            }
            12 => {
                let len = self.length(8)?;
                let mut values = Vec::with_capacity(len);
                for _ in 0..len {
                    values.push(self.i64()?);
                }
                Tag::LongArray(values)
            }
            other => bail!("unknown NBT tag id: {other}"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Compound "" { "Name": "minecraft:stone", "Y": 3b, "data": [L; 1, -1] }
    fn sample() -> Vec<u8> {
        let mut out = vec![10, 0, 0];
        out.extend([8, 0, 4]);
        out.extend(b"Name");
        out.extend([0, 15]);
        out.extend(b"minecraft:stone");
        out.extend([1, 0, 1, b'Y', 3]);
        out.extend([12, 0, 4]);
        out.extend(b"data");
        out.extend(2i32.to_be_bytes());
        out.extend(1i64.to_be_bytes());
        out.extend((-1i64).to_be_bytes());
        out.push(0);
        out
    }

    #[test]
    fn parses_a_simple_compound() {
        let (name, root) = parse(&sample()).unwrap();
        assert_eq!(name, "");
        assert_eq!(root.get("Name").and_then(Tag::as_str), Some("minecraft:stone"));
        assert_eq!(root.get("Y").and_then(Tag::as_i64), Some(3));
        assert_eq!(root.get("data").and_then(Tag::as_long_array), Some(&[1, -1][..]));
    }

    #[test]
    fn unwraps_the_elements_of_mixed_lists() {
        // Compound "" { "palette": [ { "": "minecraft:air" }, { "Name": "minecraft:stone" } ] }
        let mut data = vec![10, 0, 0, 9, 0, 7];
        data.extend(b"palette");
        data.push(10);
        data.extend(2i32.to_be_bytes());
        data.extend([8, 0, 0, 0, 13]);
        data.extend(b"minecraft:air");
        data.push(0);
        data.extend([8, 0, 4]);
        data.extend(b"Name");
        data.extend([0, 15]);
        data.extend(b"minecraft:stone");
        data.extend([0, 0]);
        let (_, root) = parse(&data).unwrap();
        let palette = root.get("palette").and_then(Tag::as_list).unwrap();
        assert_eq!(palette[0].as_str(), Some("minecraft:air"));
        assert_eq!(palette[1].get("Name").and_then(Tag::as_str), Some("minecraft:stone"));
    }

    #[test]
    fn rejects_truncated_data() {
        let data = sample();
        assert!(parse(&data[..data.len() - 5]).is_err());
    }

    #[test]
    fn rejects_an_absurd_length() {
        let mut data = vec![10, 0, 0, 12, 0, 1, b'a'];
        data.extend(i32::MAX.to_be_bytes());
        assert!(parse(&data).is_err());
    }
}
