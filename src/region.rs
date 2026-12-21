//! Anvil region files (`r.<x>.<z>.mca`).
//!
//! A region holds 32×32 chunks. It starts with an 8 KiB header:
//! - 1024 entries of 4 bytes locating each chunk (3 bytes: offset in 4 KiB sectors,
//!   1 byte: sector count);
//! - 1024 timestamps of 4 bytes, of when each chunk was last saved.
//!
//! A chunk's data starts with its length (4 bytes), then a compression byte, then compressed NBT.

use std::cell::RefCell;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use anyhow::{Context, Error, Result, anyhow, bail};
use flate2::read::GzDecoder;
use flate2::{Decompress, FlushDecompress, Status};

use crate::nbt::{self, Tag};

const SECTOR: usize = 4096;
const HEADER: usize = 2 * SECTOR;
const STORED_IN_EXTERNAL_FILE: u8 = 128;

/// Large parts of chunks that no view uses.
const NOT_DRAWN: [&str; 15] = [
    "BlockLight",
    "SkyLight",
    "structures",
    "Structures",
    "PostProcessing",
    "block_ticks",
    "fluid_ticks",
    "TileTicks",
    "LiquidTicks",
    "ToBeTicked",
    "LiquidsToBeTicked",
    "CarvingMasks",
    "blending_data",
    "Brain",
    "attributes",
];

pub struct Region {
    path: PathBuf,
    pub x: i32,
    pub z: i32,
    data: Vec<u8>,
}

pub fn parse_file_name(name: &str) -> Option<(i32, i32)> {
    let rest = name.strip_prefix("r.")?.strip_suffix(".mca")?;
    let (x, z) = rest.split_once('.')?;
    Some((x.parse().ok()?, z.parse().ok()?))
}

/// The region file holding the entities of the one at `path`, kept apart since 1.17.
pub fn entities_path(path: &Path) -> Option<PathBuf> {
    Some(path.parent()?.parent()?.join("entities").join(path.file_name()?)).filter(|path| path.exists())
}

/// For each chunk, a number that changes when the game saves it; 0 for those that do not exist.
pub fn chunk_stamps(path: &Path) -> Result<Vec<u64>> {
    let mut header = Vec::with_capacity(HEADER);
    let read = fs::File::open(path).and_then(|file| file.take(HEADER as u64).read_to_end(&mut header));
    read.with_context(|| format!("reading {}", path.display()))?;
    if header.len() < HEADER {
        return Ok(Vec::new());
    }
    let word = |at: usize| u32::from_be_bytes([header[at], header[at + 1], header[at + 2], header[at + 3]]) as u64;
    Ok((0..1024).map(|i| if word(4 * i) == 0 { 0 } else { word(4 * i) << 32 | word(SECTOR + 4 * i) }).collect())
}

impl Region {
    /// A region without any chunk.
    pub fn empty(x: i32, z: i32) -> Region {
        Region { path: PathBuf::new(), x, z, data: Vec::new() }
    }

    /// Reads only the chunks that are `wanted`, by their place in the region.
    pub fn open_only(path: &Path, x: i32, z: i32, wanted: impl Fn(usize, usize) -> bool) -> Result<Self> {
        let read = || -> std::io::Result<Vec<u8>> {
            let mut file = fs::File::open(path)?;
            let length = file.metadata()?.len() as usize;
            if length < HEADER {
                return Ok(Vec::new());
            }
            // What is not read stays at zero, and takes no memory.
            let mut data = vec![0; length];
            file.read_exact(&mut data[..HEADER])?;
            let mut spans: Vec<(usize, usize)> = (0..1024)
                .filter(|i| wanted(i % 32, i / 32))
                .map(|i| {
                    let start = u32::from_be_bytes([0, data[4 * i], data[4 * i + 1], data[4 * i + 2]]) as usize * SECTOR;
                    (start, (start + data[4 * i + 3] as usize * SECTOR).min(length))
                })
                .filter(|&(start, end)| start >= HEADER && start < end)
                .collect();
            spans.sort_unstable();
            let mut next = 0;
            while next < spans.len() {
                let (start, mut end) = spans[next];
                next += 1;
                // Chunks that follow each other are read at once.
                while next < spans.len() && spans[next].0 <= end {
                    end = end.max(spans[next].1);
                    next += 1;
                }
                file.seek(SeekFrom::Start(start as u64))?;
                file.read_exact(&mut data[start..end])?;
            }
            Ok(data)
        };
        let data = read().with_context(|| format!("reading {}", path.display()))?;
        Ok(Region { path: path.to_owned(), x, z, data })
    }

    pub fn open(path: &Path, x: i32, z: i32) -> Result<Self> {
        let data = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        Ok(Region { path: path.to_owned(), x, z, data })
    }

    /// What serves to draw a chunk. `local_x` and `local_z` go from 0 to 31. `None` if the
    /// chunk was never generated.
    pub fn chunk(&self, local_x: usize, local_z: usize) -> Result<Option<Tag>> {
        self.chunk_without(&NOT_DRAWN, local_x, local_z)
    }

    /// All that is saved of a chunk.
    pub fn whole_chunk(&self, local_x: usize, local_z: usize) -> Result<Option<Tag>> {
        self.chunk_without(&[], local_x, local_z)
    }

    fn chunk_without(&self, unwanted: &[&str], local_x: usize, local_z: usize) -> Result<Option<Tag>> {
        if self.data.len() < HEADER {
            return Ok(None);
        }
        let entry = 4 * (local_x + local_z * 32);
        let location = &self.data[entry..entry + 4];
        let offset = u32::from_be_bytes([0, location[0], location[1], location[2]]) as usize;
        let sectors = location[3];
        if offset == 0 && sectors == 0 {
            return Ok(None);
        }

        let start = offset * SECTOR;
        let Some(header) = self.data.get(start..start + 5) else {
            bail!("chunk ({local_x}, {local_z}) lies outside the file");
        };
        let length = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
        let compression = header[4];

        let external;
        let payload: &[u8] = if compression & STORED_IN_EXTERNAL_FILE != 0 {
            let chunk_x = self.x * 32 + local_x as i32;
            let chunk_z = self.z * 32 + local_z as i32;
            let file = self.path.with_file_name(format!("c.{chunk_x}.{chunk_z}.mcc"));
            external = fs::read(&file).with_context(|| format!("reading {}", file.display()))?;
            &external
        } else {
            let end = start + 4 + length;
            match self.data.get(start + 5..end) {
                Some(bytes) if length > 0 => bytes,
                _ => bail!("chunk ({local_x}, {local_z}): invalid length {length}"),
            }
        };

        let place = || format!("chunk ({local_x}, {local_z})");
        with_decompressed(compression & !STORED_IN_EXTERNAL_FILE, payload, |raw| {
            let raw = raw.with_context(|| format!("decompressing {}", place()))?;
            let (_, root) = nbt::parse_without(raw, unwanted).with_context(|| format!("NBT of {}", place()))?;
            Ok(Some(root))
        })
    }
}

/// Calls `read` with the decompressed data. Each thread keeps its buffers from a chunk to the
/// next: asking the system for such large ones again and again holds up all the threads.
fn with_decompressed<T>(compression: u8, payload: &[u8], read: impl FnOnce(Result<&[u8]>) -> T) -> T {
    thread_local! {
        static BUFFERS: RefCell<(Decompress, Vec<u8>)> = RefCell::new((Decompress::new(true), Vec::new()));
    }
    BUFFERS.with_borrow_mut(|(zlib, out)| {
        out.clear();
        let decompressed = match compression {
            1 => GzDecoder::new(payload).read_to_end(out).map(|_| ()).map_err(Error::from),
            2 => inflate(zlib, payload, out),
            3 => return read(Ok(payload)),
            4 => Err(anyhow!("LZ4 compression not supported yet")),
            other => Err(anyhow!("unknown compression type: {other}")),
        };
        read(decompressed.map(|()| &out[..]))
    })
}

fn inflate(zlib: &mut Decompress, payload: &[u8], out: &mut Vec<u8>) -> Result<()> {
    zlib.reset(true);
    loop {
        if out.len() == out.capacity() {
            out.reserve(out.capacity().max(1 << 18));
        }
        let (read, written) = (zlib.total_in(), zlib.total_out());
        let status = zlib.decompress_vec(&payload[read as usize..], out, FlushDecompress::Finish)?;
        if status == Status::StreamEnd {
            return Ok(());
        }
        let is_stuck = (read, written) == (zlib.total_in(), zlib.total_out());
        if is_stuck && out.len() < out.capacity() {
            bail!("truncated data");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn region_file_names() {
        assert_eq!(parse_file_name("r.0.0.mca"), Some((0, 0)));
        assert_eq!(parse_file_name("r.-1.-12.mca"), Some((-1, -12)));
        assert_eq!(parse_file_name("r.1.mca"), None);
        assert_eq!(parse_file_name("c.1.2.mcc"), None);
    }
}
