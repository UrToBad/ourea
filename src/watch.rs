//! Notices when the files a map was drawn from change, to draw it again (`--watch`).

use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rayon::prelude::*;

use crate::region;
use crate::world::RegionFile;

/// Time between two looks at the files.
pub const PAUSE: Duration = Duration::from_secs(2);
/// A save goes on for a while: the map waits for its end, but no longer than this. Servers may
/// never stop saving.
const LONGEST_WAIT: Duration = Duration::from_secs(20);

/// Changes when the game saves a chunk of `regions`, or when one of `others` does: files, or
/// folders with the files in them.
pub fn stamp(regions: &[RegionFile], others: &[PathBuf]) -> u64 {
    // The game keeps its region files open, and Windows then shows an old date for them: only
    // their headers tell.
    let chunks: Vec<_> = regions
        .par_iter()
        .map(|(path, ..)| {
            let entities = region::entities_path(path).and_then(|path| region::chunk_stamps(&path).ok());
            (path, region::chunk_stamps(path).ok(), entities)
        })
        .collect();
    let mut hasher = DefaultHasher::new();
    chunks.hash(&mut hasher);
    for path in others {
        stamp_file(path, &mut hasher);
        let Ok(entries) = fs::read_dir(path) else { continue };
        let mut inside: Vec<PathBuf> = entries.filter_map(|entry| Some(entry.ok()?.path())).collect();
        inside.sort();
        inside.iter().for_each(|path| stamp_file(path, &mut hasher));
    }
    hasher.finish()
}

/// Changes with either stamp.
pub fn both(a: u64, b: u64) -> u64 {
    let mut hasher = DefaultHasher::new();
    (a, b).hash(&mut hasher);
    hasher.finish()
}

fn stamp_file(path: &Path, hasher: &mut DefaultHasher) {
    path.hash(hasher);
    let about = fs::metadata(path).ok();
    about.map(|about| (about.len(), about.modified().ok())).hash(hasher);
}

/// Decides when to draw, from the stamps taken one after the other.
pub struct Watcher {
    drawn: u64,
    /// The last stamp seen that differs from `drawn`, and when the first one was.
    waiting: Option<(u64, Instant)>,
}

impl Watcher {
    /// `drawn` was taken before drawing: what changed meanwhile is drawn next time.
    pub fn new(drawn: u64) -> Watcher {
        Watcher { drawn, waiting: None }
    }

    /// Whether the files changed, and stopped changing or have done so for long enough. They
    /// then count as drawn.
    pub fn is_due(&mut self, stamp: u64, now: Instant) -> bool {
        if stamp == self.drawn {
            self.waiting = None;
            return false;
        }
        let since = self.waiting.map_or(now, |(_, since)| since);
        let has_settled = self.waiting.is_some_and(|(seen, _)| seen == stamp);
        if has_settled || now.duration_since(since) >= LONGEST_WAIT {
            *self = Watcher::new(stamp);
            return true;
        }
        self.waiting = Some((stamp, since));
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_wait_for_the_end_of_a_save() {
        let start = Instant::now();
        let at = |seconds: u64| start + Duration::from_secs(seconds);
        let mut watcher = Watcher::new(1);
        assert!(!watcher.is_due(1, at(0)));
        assert!(!watcher.is_due(2, at(2)) && !watcher.is_due(3, at(4)));
        assert!(watcher.is_due(3, at(6)));
        assert!(!watcher.is_due(3, at(8)));
    }

    #[test]
    fn endless_saves_do_not_hold_the_map_up() {
        let start = Instant::now();
        let mut watcher = Watcher::new(0);
        let due = (1..).find(|&i| watcher.is_due(i, start + PAUSE * i as u32)).unwrap();
        assert_eq!(due, 11);
    }

    #[test]
    fn saved_chunks_change_the_stamp() {
        let dir = std::env::temp_dir().join(format!("ourea-watch-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let region = (dir.join("r.0.0.mca"), 0, 0);
        let mut header = vec![0u8; 8192];
        fs::write(&region.0, &header).unwrap();
        let stamps = |others: &[PathBuf]| stamp(std::slice::from_ref(&region), others);
        let empty = stamps(&[]);
        assert_eq!(empty, stamps(&[]));
        header[3] = 1;
        fs::write(&region.0, &header).unwrap();
        assert_ne!(empty, stamps(&[]));

        let with_folder = stamps(std::slice::from_ref(&dir));
        fs::write(dir.join("player.dat"), "x").unwrap();
        let with_player = stamps(std::slice::from_ref(&dir));
        fs::remove_dir_all(&dir).unwrap();
        assert_ne!(with_folder, with_player);
    }
}
