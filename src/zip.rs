//! Reads files out of a zip archive, such as the game's `.jar`.
//!
//! The archive ends with a central directory listing every file: its name, its compression
//! (stored or deflate) and where its local header sits. The archive is kept in memory as it
//! is; each file is decompressed when asked for, from any thread.

use std::collections::HashMap;
use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result, bail};
use flate2::read::DeflateDecoder;

const END_OF_DIRECTORY_SIGNATURE: u32 = 0x0605_4b50;
const DIRECTORY_ENTRY_SIGNATURE: u32 = 0x0201_4b50;
const LOCAL_HEADER_SIGNATURE: u32 = 0x0403_4b50;
const LOCAL_HEADER_SIZE: usize = 30;
const END_OF_DIRECTORY_SIZE: usize = 22;
const MAX_COMMENT_SIZE: usize = 0xFFFF;

const STORED: u16 = 0;
const DEFLATED: u16 = 8;

struct Entry {
    method: u16,
    compressed_size: u32,
    size: u32,
    local_header_offset: u32,
}

pub struct Archive {
    data: Vec<u8>,
    entries: HashMap<String, Entry>,
}

impl Archive {
    pub fn open(path: &Path) -> Result<Archive> {
        let data = std::fs::read(path).with_context(|| format!("opening {}", path.display()))?;
        let directory = central_directory(&data).with_context(|| format!("reading {}", path.display()))?;
        let entries = parse_central_directory(directory)?;
        Ok(Archive { data, entries })
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.keys().map(String::as_str)
    }

    /// `None` when the archive has no such file.
    pub fn read(&self, name: &str) -> Result<Option<Vec<u8>>> {
        let Some(entry) = self.entries.get(name) else { return Ok(None) };
        let local = self.data.get(entry.local_header_offset as usize..).filter(|local| local.len() >= LOCAL_HEADER_SIZE);
        let Some(local) = local.filter(|local| u32_at(local, 0) == LOCAL_HEADER_SIGNATURE) else {
            bail!("invalid header for {name}");
        };
        let start = LOCAL_HEADER_SIZE + u16_at(local, 26) as usize + u16_at(local, 28) as usize;
        let compressed = local.get(start..start + entry.compressed_size as usize).context("truncated zip archive")?;

        let data = match entry.method {
            STORED => compressed.to_vec(),
            DEFLATED => {
                let mut data = Vec::with_capacity(entry.size as usize);
                DeflateDecoder::new(compressed).read_to_end(&mut data)?;
                data
            }
            method => bail!("{name}: compression {method} not supported"),
        };
        Ok(Some(data))
    }
}

/// The directory's position is given by the "end of central directory" record, found by
/// searching backwards because a comment of any length may follow it.
fn central_directory(data: &[u8]) -> Result<&[u8]> {
    let last = data.len().checked_sub(END_OF_DIRECTORY_SIZE).context("not a zip archive")?;
    let end = (last.saturating_sub(MAX_COMMENT_SIZE)..=last)
        .rev()
        .find(|&i| u32_at(data, i) == END_OF_DIRECTORY_SIGNATURE)
        .context("not a zip archive")?;
    let directory_size = u32_at(data, end + 12);
    let directory_offset = u32_at(data, end + 16);
    if directory_offset == u32::MAX {
        bail!("zip64 archives are not supported");
    }
    data.get(directory_offset as usize..)
        .and_then(|rest| rest.get(..directory_size as usize))
        .context("truncated zip archive")
}

fn parse_central_directory(directory: &[u8]) -> Result<HashMap<String, Entry>> {
    let mut entries = HashMap::new();
    let mut i = 0;
    while i + 46 <= directory.len() && u32_at(directory, i) == DIRECTORY_ENTRY_SIGNATURE {
        let name_length = u16_at(directory, i + 28) as usize;
        let extra_length = u16_at(directory, i + 30) as usize;
        let comment_length = u16_at(directory, i + 32) as usize;
        let name = directory.get(i + 46..i + 46 + name_length).context("truncated zip directory")?;
        entries.insert(
            String::from_utf8_lossy(name).into_owned(),
            Entry {
                method: u16_at(directory, i + 10),
                compressed_size: u32_at(directory, i + 20),
                size: u32_at(directory, i + 24),
                local_header_offset: u32_at(directory, i + 42),
            },
        );
        i += 46 + name_length + extra_length + comment_length;
    }
    Ok(entries)
}

fn u16_at(data: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([data[i], data[i + 1]])
}

fn u32_at(data: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A one-file archive, stored without compression.
    fn stored_archive(name: &str, content: &[u8]) -> Vec<u8> {
        let mut zip = Vec::new();
        let push16 = |zip: &mut Vec<u8>, v: u16| zip.extend_from_slice(&v.to_le_bytes());
        let push32 = |zip: &mut Vec<u8>, v: u32| zip.extend_from_slice(&v.to_le_bytes());

        push32(&mut zip, LOCAL_HEADER_SIGNATURE);
        zip.extend_from_slice(&[0; 22]);
        push16(&mut zip, name.len() as u16);
        push16(&mut zip, 0);
        zip.extend_from_slice(name.as_bytes());
        zip.extend_from_slice(content);

        let directory_offset = zip.len() as u32;
        push32(&mut zip, DIRECTORY_ENTRY_SIGNATURE);
        zip.extend_from_slice(&[0; 6]);
        push16(&mut zip, STORED);
        zip.extend_from_slice(&[0; 8]);
        push32(&mut zip, content.len() as u32);
        push32(&mut zip, content.len() as u32);
        push16(&mut zip, name.len() as u16);
        zip.extend_from_slice(&[0; 12]);
        push32(&mut zip, 0);
        zip.extend_from_slice(name.as_bytes());
        let directory_size = zip.len() as u32 - directory_offset;

        push32(&mut zip, END_OF_DIRECTORY_SIGNATURE);
        zip.extend_from_slice(&[0; 8]);
        push32(&mut zip, directory_size);
        push32(&mut zip, directory_offset);
        push16(&mut zip, 0);
        zip
    }

    #[test]
    fn stored_file_is_read_back() {
        let path = std::env::temp_dir().join(format!("ourea-zip-test-{}.zip", std::process::id()));
        std::fs::write(&path, stored_archive("assets/a.txt", b"hello")).unwrap();
        let archive = Archive::open(&path).unwrap();
        assert_eq!(archive.read("assets/a.txt").unwrap().as_deref(), Some(&b"hello"[..]));
        assert!(archive.read("missing").unwrap().is_none());
        std::fs::remove_file(path).ok();
    }
}
