//! Which boards are this person's own, so that one from somewhere else asks
//! before anything on it runs.
//!
//! A board is a folder of commands: a `$` cell on a timer or watching files
//! runs as soon as the board is open. A board made on this computer, or one
//! the person has allowed, is recorded here; the window opens any other held
//! (`Engine::open_held`) until they say it may run.
//!
//! The record is the app's, set once by `main` (`use_file`). Without one, as
//! in tests, every board counts as the person's own and nothing is written.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

static FILE: OnceLock<PathBuf> = OnceLock::new();

/// Keep the record in `file`, for this process.
pub fn use_file(file: PathBuf) {
    let _ = FILE.set(file);
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Record {
    /// Whether the boards from before there was a record have been added.
    seeded: bool,
    boards: Vec<Entry>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Entry {
    path: PathBuf,
    /// The folder itself, not only its name: another board put where this
    /// one was (a second download) isn't this one.
    id: String,
}

impl Entry {
    fn of(path: &Path) -> Option<Entry> {
        use std::os::unix::fs::MetadataExt;
        let path = path.canonicalize().ok()?;
        let meta = path.metadata().ok()?;
        let mut id = meta.ino().to_string();
        // Linux hands a deleted folder's number to the next one made; macOS
        // doesn't, and there a creation time can be changed by a copy.
        if cfg!(not(target_os = "macos")) {
            if let Some(born) = meta
                .created()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            {
                id = format!("{id}:{}", born.as_nanos());
            }
        }
        Some(Entry { path, id })
    }
}

impl Record {
    /// An unreadable record knows no board: each asks again.
    fn load(file: &Path) -> Record {
        std::fs::read_to_string(file)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    fn save(&self, file: &Path) {
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(text) = serde_json::to_string_pretty(self) {
            let _ = crate::store::write_atomic(file, &text);
        }
    }

    fn add(&mut self, entry: Entry) {
        self.boards.retain(|e| e.path != entry.path);
        self.boards.push(entry);
    }
}

/// Whether `path` (a board's folder, or a template file) may run what's on it.
pub fn known(path: &Path) -> bool {
    FILE.get().is_none_or(|file| known_in(file, path))
}

fn known_in(file: &Path, path: &Path) -> bool {
    Entry::of(path).is_some_and(|e| Record::load(file).boards.contains(&e))
}

/// Record `path` as the person's own.
pub fn add(path: &Path) {
    if let Some(file) = FILE.get() {
        add_in(file, path);
    }
}

/// Held while the record is read, changed and saved: the window, the command
/// line and agents' servers each do, and one would undo another's. Without
/// the lock the change is made anyway.
fn lock(file: &Path) -> Option<std::fs::File> {
    let _ = std::fs::create_dir_all(file.parent()?);
    let lock = std::fs::File::create(file.with_extension("lock")).ok()?;
    lock.lock().ok()?;
    Some(lock)
}

fn add_in(file: &Path, path: &Path) {
    let Some(entry) = Entry::of(path) else { return };
    let _alone = lock(file);
    let mut record = Record::load(file);
    if !record.boards.contains(&entry) {
        record.add(entry);
        record.save(file);
    }
}

/// Take `path` off the record.
pub fn forget(path: &Path) {
    let (Some(file), Some(entry)) = (FILE.get(), Entry::of(path)) else {
        return;
    };
    let _alone = lock(file);
    let mut record = Record::load(file);
    record.boards.retain(|e| e.path != entry.path);
    record.save(file);
}

/// Once, when recalc first keeps a record: the boards this person was already
/// using, which mustn't start asking.
pub fn seed(boards: impl FnOnce() -> Vec<PathBuf>) {
    if let Some(file) = FILE.get() {
        seed_in(file, boards);
    }
}

fn seed_in(file: &Path, boards: impl FnOnce() -> Vec<PathBuf>) {
    let _alone = lock(file);
    let mut record = Record::load(file);
    if record.seeded {
        return;
    }
    for entry in boards().iter().filter_map(|b| Entry::of(b)) {
        record.add(entry);
    }
    record.seeded = true;
    record.save(file);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_board_is_known_by_its_folder_not_just_its_path() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings/boards.json");
        let board = dir.path().join("Deals.recalc");
        std::fs::create_dir(&board).unwrap();
        assert!(!known_in(&file, &board), "a board nobody has allowed");
        add_in(&file, &board);
        assert!(known_in(&file, &board));
        // Another board put in its place: the first is moved aside, not
        // deleted, so its number can't be handed out again.
        std::fs::rename(&board, dir.path().join("old")).unwrap();
        std::fs::create_dir(&board).unwrap();
        assert!(!known_in(&file, &board), "a different folder at that path");
        assert!(
            !known_in(&file, &dir.path().join("old")),
            "nor where it went"
        );
        assert!(!known_in(&file, &dir.path().join("nowhere")));
    }

    #[test]
    fn boards_made_at_once_are_all_recorded() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("boards.json");
        let boards: Vec<PathBuf> = (0..24).map(|i| dir.path().join(format!("b{i}"))).collect();
        std::thread::scope(|s| {
            for b in &boards {
                std::fs::create_dir(b).unwrap();
                s.spawn(|| add_in(&file, b));
            }
        });
        assert!(boards.iter().all(|b| known_in(&file, b)));
    }

    #[test]
    fn boards_from_before_the_record_are_added_once() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("boards.json");
        let (mine, later) = (dir.path().join("mine"), dir.path().join("later"));
        std::fs::create_dir(&mine).unwrap();
        std::fs::create_dir(&later).unwrap();
        // The command line may have written the record before a window opened.
        add_in(&file, &later);
        seed_in(&file, || vec![mine.clone(), dir.path().join("gone")]);
        assert!(known_in(&file, &mine) && known_in(&file, &later));
        seed_in(&file, || panic!("only once"));
        // A record that can't be read allows nothing.
        std::fs::write(&file, "{").unwrap();
        assert!(!known_in(&file, &mine));
    }
}
