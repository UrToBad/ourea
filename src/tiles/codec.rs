//! The small binary files that remember, from one run to the next, what a map was drawn from.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result};

#[derive(Default)]
pub struct Writer(Vec<u8>);

impl Writer {
    pub fn number(&mut self, value: i64) {
        // Small numbers take a single byte: 7 bits in each, the sign first.
        let mut rest = ((value << 1) ^ (value >> 63)) as u64;
        while rest >= 0x80 {
            self.0.push(rest as u8 | 0x80);
            rest >>= 7;
        }
        self.0.push(rest as u8);
    }

    pub fn text(&mut self, text: &str) {
        self.number(text.len() as i64);
        self.0.extend_from_slice(text.as_bytes());
    }

    /// Written aside first: an interrupted run leaves the previous file whole.
    pub fn save(self, path: &Path) -> Result<()> {
        let draft = path.with_extension("part");
        fs::write(&draft, self.0).and_then(|()| fs::rename(&draft, path)).with_context(|| format!("writing {}", path.display()))
    }
}

/// Every reading is `None` when the file is damaged.
pub struct Reader<'a>(pub &'a [u8]);

impl Reader<'_> {
    pub fn number(&mut self) -> Option<i64> {
        let (mut value, mut shift) = (0u64, 0);
        loop {
            let (&byte, rest) = self.0.split_first()?;
            self.0 = rest;
            value |= ((byte & 0x7F) as u64).checked_shl(shift)?;
            if byte & 0x80 == 0 {
                return Some((value >> 1) as i64 ^ -((value & 1) as i64));
            }
            shift += 7;
        }
    }

    pub fn int(&mut self) -> Option<i32> {
        i32::try_from(self.number()?).ok()
    }

    /// How many things follow, each of at least one byte.
    pub fn count(&mut self) -> Option<usize> {
        usize::try_from(self.number()?).ok().filter(|&count| count <= self.0.len())
    }

    pub fn text(&mut self) -> Option<String> {
        let length = self.count()?;
        let (text, rest) = self.0.split_at(length);
        self.0 = rest;
        String::from_utf8(text.to_vec()).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_written_is_read_back() {
        let numbers = [0, 1, -1, 63, -64, 300, -70_000, i64::MAX, i64::MIN];
        let mut writer = Writer::default();
        numbers.iter().for_each(|&number| writer.number(number));
        writer.text("coffre doré");
        let mut reader = Reader(&writer.0);
        numbers.iter().for_each(|&number| assert_eq!(reader.number(), Some(number)));
        assert_eq!(reader.text().as_deref(), Some("coffre doré"));
        assert_eq!(reader.number(), None);
        assert_eq!(Reader(&[200, 1, b'a']).text(), None, "cut short");
    }
}
