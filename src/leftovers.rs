//! Removes the maps whose file has left the folder of `--buildings`.

use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// Beside what the map was drawn from: the file that asked for it. Only maps that have it are
/// ever removed.
const SOURCE: &str = "state/source.txt";

/// Remembers that the map in `dir` comes from `file`.
pub fn remember(dir: &Path, file: &Path) -> Result<()> {
    let path = dir.join(SOURCE);
    let file = std::path::absolute(file)?.to_string_lossy().into_owned();
    if fs::read_to_string(&path).is_ok_and(|known| known == file) {
        return Ok(());
    }
    fs::write(&path, file).with_context(|| format!("writing {}", path.display()))
}

/// The maps in `maps` whose file was in `folder` and no longer is. None when `folder` has no
/// file left at all: it is more likely to be away, like a disk that is not mounted yet.
pub fn find(maps: &Path, folder: &Path) -> io::Result<Vec<PathBuf>> {
    let folder = std::path::absolute(folder)?;
    let is_json = |path: &Path| path.extension().is_some_and(|extension| extension == "json");
    if !fs::read_dir(&folder)?.any(|entry| entry.is_ok_and(|entry| is_json(&entry.path()))) {
        return Ok(Vec::new());
    }
    let is_leftover = |dir: &PathBuf| {
        let name = dir.file_name().unwrap_or_default();
        let mut file = folder.join(name).into_os_string();
        file.push(".json");
        // Told apart from a file that cannot be reached.
        fs::metadata(&file).is_err_and(|error| error.kind() == ErrorKind::NotFound)
            && fs::read_to_string(dir.join(SOURCE)).is_ok_and(|source| Path::new(&source) == Path::new(&file))
    };
    Ok(fs::read_dir(maps)?.filter_map(|entry| Some(entry.ok()?.path())).filter(is_leftover).collect())
}

pub fn remove(dir: &Path) -> Result<()> {
    let failed = || format!("removing the map in {}", dir.display());
    for entry in fs::read_dir(dir).with_context(failed)? {
        let entry = entry.with_context(failed)?;
        // Last: a removal cut short goes on later.
        if entry.file_name() == "state" {
            continue;
        }
        let is_dir = entry.file_type().with_context(failed)?.is_dir();
        if is_dir { fs::remove_dir_all(entry.path()) } else { fs::remove_file(entry.path()) }.with_context(failed)?;
    }
    fs::remove_dir_all(dir).with_context(failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_maps_of_deleted_files_are_left_over() {
        let root = std::env::temp_dir().join(format!("ourea-leftovers-{}", std::process::id()));
        let (maps, houses) = (root.join("maps"), root.join("houses"));
        fs::create_dir_all(&houses).unwrap();
        for name in ["base", "alice", "bob", "by-hand", "elsewhere"] {
            fs::create_dir_all(maps.join(name).join("state")).unwrap();
            fs::create_dir_all(maps.join(name).join("tiles/0")).unwrap();
            fs::write(maps.join(name).join("index.html"), "").unwrap();
        }
        for name in ["alice", "bob"] {
            fs::write(houses.join(format!("{name}.json")), "{}").unwrap();
            remember(&maps.join(name), &houses.join(format!("{name}.json"))).unwrap();
        }
        remember(&maps.join("elsewhere"), &root.join("others/elsewhere.json")).unwrap();
        assert!(find(&maps, &houses).unwrap().is_empty());

        fs::remove_file(houses.join("bob.json")).unwrap();
        assert_eq!(find(&maps, &houses).unwrap(), [maps.join("bob")]);
        remove(&maps.join("bob")).unwrap();
        assert!(!maps.join("bob").exists() && maps.join("alice/index.html").exists());
        assert!(find(&maps, &houses).unwrap().is_empty());

        fs::remove_file(houses.join("alice.json")).unwrap();
        assert!(find(&maps, &houses).unwrap().is_empty(), "an empty folder may be away");
        fs::remove_dir_all(&houses).unwrap();
        assert!(find(&maps, &houses).is_err());
        fs::remove_dir_all(&root).unwrap();
    }
}
