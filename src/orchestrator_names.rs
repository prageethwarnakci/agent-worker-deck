//! What an orchestrator's terminal card is titled: `Orchestrator`, or
//! `Orchestrator(A)`, `Orchestrator(B)`, ... with two or more open.
//!
//! Display only: role names, the `roles` command and the desktop app keep
//! theirs. Each open orchestrator holds its letter until it is closed, and the
//! letters are kept in a file of the TUI's own state directory, keyed by the
//! orchestration's instance id, so they survive closing and reopening the TUI
//! while the daemon keeps running. The daemon is not told about them.

use std::collections::{HashMap, HashSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};

const NAME: &str = "Orchestrator";

/// The file under the state directory the letters are kept in.
pub(crate) const STORE_FILE: &str = "orchestrator-letters.json";

/// The most orchestrations the file remembers, beyond the open ones.
const STORE_CAP: usize = 64;

/// A file longer than this is not one this module wrote, and is not read.
const STORE_MAX_BYTES: u64 = 64 * 1024;

/// An orchestrator seat, as the card grid draws it.
pub(crate) struct OrchestratorSeat {
    /// The title its card takes.
    pub(crate) name: String,
    /// The role seated, whose name the card would otherwise carry.
    pub(crate) role: Option<String>,
}

impl OrchestratorSeat {
    /// Whether a card titled `shown` is titled by its role, rather than by a
    /// name the user typed.
    pub(crate) fn replaces(&self, shown: &str) -> bool {
        self.role
            .as_deref()
            .is_some_and(|role| shown == role || shown == role.trim())
    }
}

/// The letter each orchestrator holds, as an index: `0` is `A`.
#[derive(Debug, Default)]
pub(crate) struct OrchestratorLetters {
    held: HashMap<String, usize>,
    store: Option<PathBuf>,
}

impl OrchestratorLetters {
    /// Letters kept in the file at `store`, as well as in memory.
    pub(crate) fn persisted_at(store: PathBuf) -> Self {
        Self {
            held: HashMap::new(),
            store: Some(store),
        }
    }

    /// Whether the orchestrator `key` has been given a letter.
    pub(crate) fn holds(&self, key: &str) -> bool {
        self.held.contains_key(key)
    }

    /// The title of each orchestrator in `open`, in `open`'s order. An
    /// orchestrator that holds a letter keeps it; a new one takes the lowest
    /// letter no open one holds.
    pub(crate) fn names(&mut self, open: &[String]) -> Vec<String> {
        // Read for a key not met before: it may have had a letter in an
        // earlier run of the TUI.
        if open.iter().any(|key| !self.held.contains_key(key))
            && let Some(store) = &self.store
        {
            for (key, letter) in read_store(store) {
                self.held.entry(key).or_insert(letter);
            }
        }
        let mut taken = HashSet::new();
        let mut letters: Vec<Option<usize>> = open
            .iter()
            .map(|key| {
                self.held
                    .get(key)
                    .copied()
                    .filter(|letter| taken.insert(*letter))
            })
            .collect();
        let mut changed = false;
        for (key, letter) in open.iter().zip(letters.iter_mut()) {
            if letter.is_none() {
                let free = (0..).find(|free| !taken.contains(free)).unwrap_or(0);
                taken.insert(free);
                self.held.insert(key.clone(), free);
                *letter = Some(free);
                changed = true;
            }
        }
        if changed {
            self.persist(open);
        }
        letters
            .into_iter()
            .map(|letter| match letter {
                Some(letter) if open.len() > 1 => format!("{NAME}({})", letter_name(letter)),
                _ => NAME.to_string(),
            })
            .collect()
    }

    /// Write the open orchestrators' letters into the file, after what it
    /// already holds for others. A failure is logged and otherwise ignored:
    /// the letters still hold while this TUI runs.
    fn persist(&self, open: &[String]) {
        let Some(store) = &self.store else {
            return;
        };
        let mut entries: Vec<(String, usize)> = read_store(store)
            .into_iter()
            .filter(|(key, _)| !open.contains(key))
            .collect();
        let excess = entries.len().saturating_sub(STORE_CAP);
        entries.drain(..excess);
        entries.extend(
            open.iter()
                .filter_map(|key| Some((key.clone(), *self.held.get(key)?))),
        );
        if let Err(error) = write_store(store, &entries) {
            tracing::warn!(
                path = %store.display(),
                %error,
                "could not keep the orchestrator letters"
            );
        }
    }
}

/// A lettered title `excess` columns too long for its card, shortened inside
/// the word so that the letter, which tells orchestrators apart, is not what
/// the card's edge cuts off. `None` for any other name.
pub(crate) fn shorten_keeping_letter(name: &str, excess: usize) -> Option<String> {
    let letter = name.strip_prefix(NAME)?.strip_prefix('(')?;
    // One column of the word goes to the `…`.
    let kept = NAME.len().saturating_sub(excess + 1).max(1);
    Some(format!("{}…({letter}", &NAME[..kept]))
}

/// `0` is `A`, `25` is `Z`, then `AA`, `AB`, ...
fn letter_name(mut index: usize) -> String {
    let mut name = Vec::new();
    loop {
        name.push(b'A' + (index % 26) as u8);
        match (index / 26).checked_sub(1) {
            Some(next) => index = next,
            None => break,
        }
    }
    name.iter().rev().map(|byte| char::from(*byte)).collect()
}

/// The entries in the file at `store`; none when it is missing or unreadable.
fn read_store(store: &Path) -> Vec<(String, usize)> {
    let readable = std::fs::symlink_metadata(store)
        .is_ok_and(|meta| meta.is_file() && meta.len() <= STORE_MAX_BYTES);
    if !readable {
        return Vec::new();
    }
    std::fs::read(store)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Replace the file at `store` with `entries`, readable by its owner only.
fn write_store(store: &Path, entries: &[(String, usize)]) -> std::io::Result<()> {
    let parent = store.parent().unwrap_or_else(|| Path::new("."));
    crate::platform::fsperm::create_owner_only_dir(parent)?;
    let temporary = store.with_extension(format!("{}.tmp", std::process::id()));
    let mut options = std::fs::OpenOptions::new();
    options.create(true).truncate(true).write(true);
    crate::platform::fsperm::set_create_mode_owner_only(&mut options);
    options
        .open(&temporary)?
        .write_all(&serde_json::to_vec(entries)?)?;
    std::fs::rename(&temporary, store)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(keys: &[&str]) -> Vec<String> {
        keys.iter().map(|key| key.to_string()).collect()
    }

    #[test]
    fn only_a_lettered_title_is_shortened_inside_the_word() {
        let shorten = |name, excess| shorten_keeping_letter(name, excess);
        assert_eq!(
            shorten("Orchestrator(B)", 1).as_deref(),
            Some("Orchestrat…(B)")
        );
        assert_eq!(shorten("Orchestrator(AB)", 40).as_deref(), Some("O…(AB)"));
        assert_eq!(shorten("Orchestrator", 3), None);
        assert_eq!(shorten("release-boss", 3), None);
    }

    #[test]
    fn letters_continue_past_z() {
        let named: Vec<String> = [0, 25, 26, 27, 51, 52, 701, 702]
            .into_iter()
            .map(letter_name)
            .collect();
        assert_eq!(named, ["A", "Z", "AA", "AB", "AZ", "BA", "ZZ", "AAA"]);
    }

    #[test]
    fn an_orchestrator_keeps_its_stored_letter_over_an_earlier_new_one() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("state").join(STORE_FILE);
        let mut first = OrchestratorLetters::persisted_at(store.clone());
        first.names(&keys(&["x", "y"]));

        let mut second = OrchestratorLetters::persisted_at(store);
        assert_eq!(
            second.names(&keys(&["z", "y"])),
            ["Orchestrator(A)", "Orchestrator(B)"]
        );
    }

    #[test]
    fn a_damaged_file_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join(STORE_FILE);
        std::fs::write(&store, "not json").unwrap();
        let mut letters = OrchestratorLetters::persisted_at(store.clone());
        assert_eq!(letters.names(&keys(&["x"])), ["Orchestrator"]);
        assert_eq!(read_store(&store), [("x".to_string(), 0)]);
    }

    #[test]
    fn the_file_stays_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join(STORE_FILE);
        let mut letters = OrchestratorLetters::persisted_at(store.clone());
        for index in 0..STORE_CAP * 2 {
            letters.names(&[format!("orch-{index}")]);
        }
        let entries = read_store(&store);
        assert_eq!(entries.len(), STORE_CAP + 1);
        assert_eq!(
            entries.last().unwrap().0,
            format!("orch-{}", STORE_CAP * 2 - 1)
        );
    }
}
