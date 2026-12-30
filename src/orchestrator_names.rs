//! What an orchestrator's terminal card is titled: `Orchestrator`, or
//! `Orchestrator(A)`, `Orchestrator(B)`, ... with two or more open.
//!
//! Display only: role names, the `roles` command and the desktop app keep
//! theirs. Each orchestrator holds its letter until it is closed, one that is
//! not back yet after a restart included, and the letters are kept in a folder
//! of the TUI's own state directory, keyed by the orchestration's instance id,
//! so they survive closing and reopening the TUI. The daemon is not told about
//! them.
//!
//! A letter is released when the TUI sees its team closed
//! ([`OrchestratorLetters::release`]), or, for a team closed while no TUI was
//! watching, when a TUI starts and the daemon process that team was last seen
//! on no longer lists it ([`OrchestratorLetters::reconcile`]). After a daemon
//! restart that second test says nothing, so those letters stay, up to
//! [`STORE_CAP`] of them.
//!
//! The letters are asked for while drawing, so a TUI waits only [`LOCK_WAIT`]
//! for another to let go of the file and then carries on from memory.
//!
//! A dispatcher's card is labelled the same way (issue #37): `Dispatcher`, or
//! `Dispatcher(A)`, `Dispatcher(B)`, ... with two or more open. Its letters
//! are a pool of their own ([`DispatcherLetters`]), kept in a folder of their
//! own beside the orchestrators', keyed by pane id and the daemon process the
//! pane is on, so each pane keeps its letter until its card goes, across a TUI
//! restart too.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::platform::trusted_dir::TrustedDir;
use crate::project_trust::{lock_named_within, read_bounded, write_replacing};

const NAME: &str = "Orchestrator";

/// The word a dispatcher's card label opens with.
pub(crate) const DISPATCHER: &str = "Dispatcher";

/// The folders under the state directory the letters are kept in, and the files
/// in them.
const STORE_DIR: &str = "orchestrator-letters";
const DISPATCHER_STORE_DIR: &str = "dispatcher-letters";
const STORE_FILE: &str = "letters.json";
const STORE_LOCK: &str = "letters.lock";

/// The most orchestrations the file remembers, beyond the open ones.
const STORE_CAP: usize = 64;

/// The longest a TUI waits for the file while another holds it.
const LOCK_WAIT: Duration = Duration::from_millis(200);

/// The longest daemon process id that is kept. The daemon names it, and a
/// longer one could grow the file past what is read back.
const DAEMON_ID_MAX: usize = 128;

/// The start of the key of an orchestrator with no instance id, followed by its
/// pane id. The daemon refuses an instance id holding a control character, so
/// no instance id reads as one. Pane ids repeat from one daemon to the next, so
/// these keys are not saved.
pub(crate) const LOOSE_PREFIX: &str = "\npane:";

/// An orchestrator seat, as the card grid draws it.
pub(crate) struct OrchestratorSeat {
    /// The title its card takes.
    pub(crate) name: String,
    /// The names the seated role goes by, one of which the card would
    /// otherwise carry. They differ when the project config renamed the role
    /// after the daemon started it.
    pub(crate) roles: Vec<String>,
}

impl OrchestratorSeat {
    /// Whether a card titled `shown` is titled by its role, rather than by a
    /// name the user typed.
    pub(crate) fn replaces(&self, shown: &str) -> bool {
        self.roles
            .iter()
            .any(|role| shown == role || shown == role.trim())
    }
}

/// One orchestration's line in the file.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
struct Entry {
    id: String,
    letter: usize,
    /// The daemon process the orchestration was last seen on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    daemon: Option<String>,
}

/// The letter each orchestrator holds, as an index: `0` is `A`.
#[derive(Debug)]
pub(crate) struct OrchestratorLetters {
    /// Open orchestrators, and those remembered but not here.
    held: HashMap<String, usize>,
    /// The daemon process each orchestration was last seen on.
    daemons: HashMap<String, String>,
    state_dir: Option<PathBuf>,
    /// A held orchestrator was seen on another daemon process than saved.
    restamp: bool,
    /// Teams closed here whose line may still be on file.
    released: HashSet<String>,
    lock_wait: Duration,
}

/// The letters' folder, locked against other TUIs while this is held.
struct Store {
    dir: TrustedDir,
    _lock: std::fs::File,
    /// Whose letters these are, for a warning: `orchestrator` or `dispatcher`.
    what: &'static str,
}

impl Store {
    fn open(state_dir: &Path, folder: &str, wait: Duration) -> io::Result<Self> {
        crate::platform::fsperm::create_owner_only_dir(state_dir)?;
        let dir = TrustedDir::anchor(state_dir)?.child(folder, true)?;
        let lock = lock_named_within(&dir, STORE_LOCK, wait)?;
        let what = if folder == DISPATCHER_STORE_DIR {
            "dispatcher"
        } else {
            "orchestrator"
        };
        Ok(Self {
            dir,
            _lock: lock,
            what,
        })
    }

    /// The entries on file, none when there is no file yet. `None` when the
    /// file is there and cannot be used.
    fn read(&self) -> Option<Vec<Entry>> {
        match read_bounded(&self.dir, STORE_FILE) {
            Ok(None) => Some(Vec::new()),
            Ok(Some(text)) => serde_json::from_str(&text).ok(),
            Err(_) => None,
        }
    }

    /// Whether the file now holds `entries`.
    fn write(&self, entries: &[Entry]) -> bool {
        let written = serde_json::to_string(entries)
            .map_err(io::Error::other)
            .and_then(|text| write_replacing(&self.dir, STORE_FILE, &text));
        written.inspect_err(|error| warn(self.what, error)).is_ok()
    }
}

/// A failure to keep the letters is logged and otherwise ignored: they still
/// hold while this TUI runs.
fn warn(what: &str, error: &io::Error) {
    tracing::warn!(%error, "could not keep the {what} letters");
}

/// Orchestrator letters, in memory.
impl Default for OrchestratorLetters {
    fn default() -> Self {
        Self {
            held: HashMap::new(),
            daemons: HashMap::new(),
            state_dir: None,
            restamp: false,
            released: HashSet::new(),
            lock_wait: Duration::ZERO,
        }
    }
}

impl OrchestratorLetters {
    /// Letters kept under `state_dir`, as well as in memory.
    pub(crate) fn persisted_at(state_dir: PathBuf) -> Self {
        Self {
            state_dir: Some(state_dir),
            lock_wait: LOCK_WAIT,
            ..Self::default()
        }
    }

    /// Whether the orchestrator `key` has been given a letter.
    pub(crate) fn holds(&self, key: &str) -> bool {
        self.held.contains_key(key)
    }

    fn store(&self) -> Option<Store> {
        Store::open(self.state_dir.as_deref()?, STORE_DIR, self.lock_wait)
            .inspect_err(|error| warn("orchestrator", error))
            .ok()
    }

    /// The orchestration `id` is open on the daemon process `daemon`.
    pub(crate) fn seen_on(&mut self, id: &str, daemon: &str) {
        if daemon.len() > DAEMON_ID_MAX {
            return;
        }
        if self.daemons.get(id).map(String::as_str) != Some(daemon) {
            self.daemons.insert(id.to_string(), daemon.to_string());
            self.restamp |= self.held.contains_key(id);
        }
    }

    /// The title of each orchestrator in `open`, in `open`'s order. An
    /// orchestrator that holds a letter keeps it; a new one takes the lowest
    /// letter nothing open or remembered holds. A key given twice is one
    /// orchestrator.
    pub(crate) fn names(&mut self, open: &[String]) -> Vec<String> {
        let mut unique: Vec<&str> = Vec::new();
        for key in open {
            if !unique.contains(&key.as_str()) {
                unique.push(key);
            }
        }
        // One with no instance id is open only while it has a card.
        self.held
            .retain(|key, _| !key.starts_with(LOOSE_PREFIX) || unique.contains(&key.as_str()));
        if self.restamp || unique.iter().any(|key| !self.held.contains_key(*key)) {
            self.assign(&unique);
        }
        open.iter()
            .map(|key| match self.held.get(key) {
                Some(letter) if unique.len() > 1 => {
                    format!("{NAME}({})", letter_name(*letter))
                }
                _ => NAME.to_string(),
            })
            .collect()
    }

    /// Give each of `open` its letter. The file is locked from before it is
    /// read until after it is written, and what it says wins over memory, so
    /// TUIs sharing it agree.
    fn assign(&mut self, open: &[&str]) {
        self.released.retain(|id| !open.contains(&id.as_str()));
        let store = self.store();
        let mut stored = store.as_ref().and_then(Store::read);
        if let Some(entries) = &mut stored {
            entries.retain(|entry| !self.released.contains(&entry.id));
        }
        let mut changed = std::mem::take(&mut self.restamp);
        if let Some(entries) = &stored {
            // What is neither open here nor on file was released elsewhere.
            self.held.retain(|key, _| {
                open.contains(&key.as_str()) || entries.iter().any(|entry| entry.id == *key)
            });
            for entry in entries {
                self.held.insert(entry.id.clone(), entry.letter);
                if !open.contains(&entry.id.as_str()) {
                    if let Some(daemon) = &entry.daemon {
                        self.daemons.insert(entry.id.clone(), daemon.clone());
                    }
                } else if let Some(seen) = self.daemons.get(&entry.id) {
                    changed |= entry.daemon.as_ref() != Some(seen);
                } else if let Some(daemon) = &entry.daemon {
                    self.daemons.insert(entry.id.clone(), daemon.clone());
                }
            }
        }
        let mut taken = HashSet::new();
        let unlettered: Vec<&str> = open
            .iter()
            .copied()
            .filter(|key| {
                !self
                    .held
                    .get(*key)
                    .is_some_and(|letter| taken.insert(*letter))
            })
            .collect();
        // Those remembered and not here keep theirs.
        taken.extend(
            self.held
                .iter()
                .filter(|(key, _)| !open.contains(&key.as_str()))
                .map(|(_, letter)| *letter),
        );
        for key in unlettered {
            let free = (0..).find(|free| !taken.contains(free)).unwrap_or(0);
            taken.insert(free);
            self.held.insert(key.to_string(), free);
            changed = true;
        }
        if changed && let Some(store) = &store {
            // The others on file, oldest first, then the open ones.
            let mut entries: Vec<Entry> = stored
                .unwrap_or_default()
                .into_iter()
                .filter(|entry| !open.contains(&entry.id.as_str()))
                .collect();
            let excess = entries.len().saturating_sub(STORE_CAP);
            entries.drain(..excess);
            entries.extend(
                open.iter()
                    .filter(|key| !key.starts_with(LOOSE_PREFIX))
                    .filter_map(|key| {
                        Some(Entry {
                            id: key.to_string(),
                            letter: *self.held.get(*key)?,
                            daemon: self.daemons.get(*key).cloned(),
                        })
                    }),
            );
            if store.write(&entries) {
                self.released.clear();
            }
        }
    }

    /// The team `id` was closed: its letter is free again.
    pub(crate) fn release(&mut self, id: &str) {
        self.held.remove(id);
        self.daemons.remove(id);
        self.released.insert(id.to_string());
        let Some(store) = self.store() else {
            return;
        };
        let Some(mut entries) = store.read() else {
            return;
        };
        let before = entries.len();
        entries.retain(|entry| !self.released.contains(&entry.id));
        if entries.len() == before || store.write(&entries) {
            self.released.clear();
        }
    }

    /// Release the letters of teams closed while no TUI was watching. `list`
    /// answers the daemon process now running and the orchestrations it has.
    /// It is asked with the file unlocked, since the daemon may be slow, and
    /// only a line that was on file before the question is removed, so a team
    /// another TUI saves meanwhile stays. A team last seen on another daemon
    /// process stays too: it may yet be restored.
    pub(crate) fn reconcile(&mut self, list: impl FnOnce() -> Option<(String, HashSet<String>)>) {
        let Some(state_dir) = &self.state_dir else {
            return;
        };
        if !state_dir.join(STORE_DIR).join(STORE_FILE).exists() {
            return;
        }
        // The lock is let go of at the end of this statement.
        let Some(before_listing) = self.store().and_then(|store| store.read()) else {
            return;
        };
        if before_listing.iter().all(|entry| entry.daemon.is_none()) {
            return;
        }
        let Some((daemon, live)) = list() else {
            return;
        };
        let gone: Vec<Entry> = before_listing
            .into_iter()
            .filter(|entry| {
                entry.daemon.as_deref() == Some(daemon.as_str()) && !live.contains(&entry.id)
            })
            .collect();
        if gone.is_empty() {
            return;
        }
        let Some(store) = self.store() else {
            return;
        };
        let Some(mut entries) = store.read() else {
            return;
        };
        let before = entries.len();
        let gone: HashSet<Entry> = gone.into_iter().collect();
        entries.retain(|entry| !gone.contains(entry));
        if entries.len() != before {
            store.write(&entries);
        }
    }
}

/// The dispatcher lines on file at one moment, see
/// [`DispatcherLetters::lines_on_file`].
#[derive(Debug)]
pub(crate) struct LinesOnFile(Vec<Entry>);

/// The letter each dispatcher pane holds, as an index: `0` is `A`. A pool of
/// its own: a dispatcher takes none of the orchestrators' letters, nor gives
/// one back.
///
/// A pane is known by its id and the daemon process it is on, since pane ids
/// repeat from one daemon process to the next. A pane whose daemon process is
/// not known yet keeps its letter in memory only.
#[derive(Debug, Default)]
pub(crate) struct DispatcherLetters {
    /// The letter of each open dispatcher pane.
    held: HashMap<String, usize>,
    /// The daemon process each open dispatcher pane was seen on.
    daemons: HashMap<String, String>,
    /// Panes closed here whose line may still be on file.
    gone: Vec<(String, String)>,
    /// A pane's daemon process became known since the file was last written.
    dirty: bool,
    state_dir: Option<PathBuf>,
    lock_wait: Duration,
}

impl DispatcherLetters {
    /// Letters kept under `state_dir`, as well as in memory.
    pub(crate) fn persisted_at(state_dir: PathBuf) -> Self {
        Self {
            state_dir: Some(state_dir),
            lock_wait: LOCK_WAIT,
            ..Self::default()
        }
    }

    fn store(&self) -> Option<Store> {
        Store::open(
            self.state_dir.as_deref()?,
            DISPATCHER_STORE_DIR,
            self.lock_wait,
        )
        .inspect_err(|error| warn("dispatcher", error))
        .ok()
    }

    /// The dispatcher pane `pane` is on the daemon process `daemon`.
    pub(crate) fn seen_on(&mut self, pane: &str, daemon: &str) {
        if daemon.len() > DAEMON_ID_MAX {
            return;
        }
        match self.daemons.get(pane).map(String::as_str) {
            Some(seen) if seen == daemon => {}
            known => {
                // Another daemon process names its panes afresh: what this id
                // held belonged to another pane.
                if known.is_some() {
                    self.held.remove(pane);
                }
                self.daemons.insert(pane.to_string(), daemon.to_string());
                // A letter held in memory is waiting to be saved.
                self.dirty |= self.held.contains_key(pane);
            }
        }
    }

    /// The lines on file now, to be taken before the daemon is asked what it
    /// runs and handed to [`Self::reconcile`], which removes only lines that
    /// were among them. `None` when the file cannot be read, and when there is
    /// no state dir.
    pub(crate) fn lines_on_file(&self) -> Option<LinesOnFile> {
        self.store()?.read().map(LinesOnFile)
    }

    /// `live` are the panes startup hydration attached to, on the daemon
    /// process `daemon`. A line of that process that was in `before` and is for
    /// a pane not among `live` is removed, so the caller passes only the live
    /// set of a listing that named every running agent and kept each agent's
    /// own pane id: a pane that was not attached, or was given a new local id,
    /// would otherwise lose its saved line and may take another letter. A line
    /// written after `before` was taken, by another TUI, stays, and so do the
    /// lines of other daemon processes.
    pub(crate) fn reconcile(&mut self, before: &LinesOnFile, daemon: &str, live: &HashSet<String>) {
        let gone: HashSet<&Entry> = before
            .0
            .iter()
            .filter(|entry| entry.daemon.as_deref() == Some(daemon) && !live.contains(&entry.id))
            .collect();
        if gone.is_empty() {
            return;
        }
        let Some(store) = self.store() else {
            return;
        };
        let Some(mut entries) = store.read() else {
            return;
        };
        let count = entries.len();
        entries.retain(|entry| !gone.contains(entry));
        if entries.len() != count {
            store.write(&entries);
        }
    }

    /// The label of each pane in `open`, in `open`'s order: `Dispatcher`, or
    /// `Dispatcher(B)` with two or more open. A pane that holds a letter keeps
    /// it while it is among those open; a new one takes the lowest letter no
    /// open pane holds. A pane given twice is one.
    pub(crate) fn names(&mut self, open: &[String]) -> Vec<String> {
        let mut unique: Vec<&str> = Vec::new();
        for pane in open {
            if !unique.contains(&pane.as_str()) {
                unique.push(pane);
            }
        }
        let closed: Vec<String> = self
            .held
            .keys()
            .filter(|pane| !unique.contains(&pane.as_str()))
            .cloned()
            .collect();
        for pane in &closed {
            self.held.remove(pane);
            if let Some(daemon) = self.daemons.remove(pane) {
                self.gone.push((pane.clone(), daemon));
            }
        }
        if !closed.is_empty()
            || self.dirty
            || unique.iter().any(|pane| !self.held.contains_key(*pane))
        {
            self.assign(&unique);
        }
        open.iter()
            .map(|pane| match self.held.get(pane) {
                Some(letter) if unique.len() > 1 => {
                    format!("{DISPATCHER}({})", letter_name(*letter))
                }
                _ => DISPATCHER.to_string(),
            })
            .collect()
    }

    /// Give each of `open` its letter, and bring the file in step. The file is
    /// locked from before it is read until after it is written, and what it
    /// says of an open pane wins over memory. A line is removed for a pane
    /// closed here (those in `gone`) and, oldest first, when the file would
    /// pass `STORE_CAP` lines of others; [`Self::reconcile`] removes the lines
    /// of panes closed while no TUI watched. The letter of any other line on a
    /// daemon process this TUI has an open pane on counts as taken: a
    /// dispatcher another TUI started, which this one may not know yet, keeps
    /// its letter.
    fn assign(&mut self, open: &[&str]) {
        self.dirty = false;
        let store = self.store();
        let stored = store.as_ref().and_then(Store::read);
        let on_this_daemon = |entry: &Entry, daemons: &HashMap<String, String>| {
            entry.daemon.is_some() && daemons.get(&entry.id) == entry.daemon.as_ref()
        };
        for entry in stored.iter().flatten() {
            if open.contains(&entry.id.as_str()) && on_this_daemon(entry, &self.daemons) {
                self.held.insert(entry.id.clone(), entry.letter);
            }
        }
        let mut taken = HashSet::new();
        let unlettered: Vec<&str> = open
            .iter()
            .copied()
            .filter(|pane| {
                !self
                    .held
                    .get(*pane)
                    .is_some_and(|letter| taken.insert(*letter))
            })
            .collect();
        // Those remembered on a daemon process an open pane is on, and not open
        // here, keep theirs.
        let attached: HashSet<&String> = open
            .iter()
            .filter_map(|pane| self.daemons.get(*pane))
            .collect();
        taken.extend(
            stored
                .iter()
                .flatten()
                .filter(|entry| {
                    !open.contains(&entry.id.as_str())
                        && entry.daemon.as_ref().is_some_and(|d| attached.contains(d))
                        && !self.gone.iter().any(|(pane, daemon)| {
                            *pane == entry.id && Some(daemon) == entry.daemon.as_ref()
                        })
                })
                .map(|entry| entry.letter),
        );
        for pane in unlettered {
            let free = (0..).find(|free| !taken.contains(free)).unwrap_or(0);
            taken.insert(free);
            self.held.insert(pane.to_string(), free);
        }
        let Some(store) = &store else {
            if self.state_dir.is_none() {
                self.gone.clear();
            }
            let excess = self.gone.len().saturating_sub(STORE_CAP);
            self.gone.drain(..excess);
            return;
        };
        let mine: Vec<Entry> = open
            .iter()
            .filter_map(|pane| {
                Some(Entry {
                    id: pane.to_string(),
                    letter: *self.held.get(*pane)?,
                    daemon: Some(self.daemons.get(*pane)?.clone()),
                })
            })
            .collect();
        // Every line stays, oldest first, up to the cap, but those of a pane
        // closed here and the ones this TUI writes afresh.
        let mut entries: Vec<Entry> = stored
            .clone()
            .unwrap_or_default()
            .into_iter()
            .filter(|entry| {
                !mine
                    .iter()
                    .any(|new| new.id == entry.id && new.daemon == entry.daemon)
                    && !self.gone.iter().any(|(pane, daemon)| {
                        *pane == entry.id && Some(daemon) == entry.daemon.as_ref()
                    })
            })
            .collect();
        let excess = entries.len().saturating_sub(STORE_CAP);
        entries.drain(..excess);
        entries.extend(mine);
        if stored.as_ref() == Some(&entries) || store.write(&entries) {
            self.gone.clear();
        } else {
            // The write failed: keep the newest, as without a file.
            let excess = self.gone.len().saturating_sub(STORE_CAP);
            self.gone.drain(..excess);
        }
    }
}

/// The letter of a lettered title, in its brackets: `(B)`. `None` for any other
/// name, one that only starts like a lettered title included.
pub(crate) fn letter_mark(name: &str) -> Option<&str> {
    let mark = name.strip_prefix(NAME)?;
    let letters = mark.strip_prefix('(')?.strip_suffix(')')?;
    (!letters.is_empty() && letters.bytes().all(|byte| byte.is_ascii_uppercase())).then_some(mark)
}

/// The longest form of a lettered title that fits `columns`: whole, or
/// shortened inside the word so that the letter, which tells orchestrators
/// apart, is not what a card's edge cuts off. `None` for any other name, and
/// when even `O…(B)` is too wide.
pub(crate) fn fit_lettered(name: &str, columns: usize) -> Option<String> {
    fit_word(NAME, letter_mark(name)?, columns)
}

/// `word` and then `mark`, a letter in its brackets such as `(B)` or nothing,
/// in the longest form that fits `columns`: whole, or cut short inside the
/// word with a `…` before `mark`, so that the letter, which tells panes apart,
/// is not what a card's edge cuts off. `None` when not even the word's first
/// letter, the `…` and `mark` fit. The word and the mark are ASCII.
pub(crate) fn fit_word(word: &str, mark: &str, columns: usize) -> Option<String> {
    if word.len() + mark.len() <= columns {
        return Some(format!("{word}{mark}"));
    }
    // One column goes to the `…`.
    let kept = columns
        .checked_sub(mark.len() + 1)?
        .min(word.len().saturating_sub(1));
    (kept > 0).then(|| format!("{}…{mark}", &word[..kept]))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(keys: &[&str]) -> Vec<String> {
        keys.iter().map(|key| key.to_string()).collect()
    }

    fn state() -> tempfile::TempDir {
        crate::test_temp::tempdir().expect("a private state directory")
    }

    fn at(state: &tempfile::TempDir) -> OrchestratorLetters {
        OrchestratorLetters::persisted_at(state.path().to_path_buf())
    }

    fn file(state: &tempfile::TempDir) -> PathBuf {
        state.path().join(STORE_DIR).join(STORE_FILE)
    }

    fn on_file(state: &tempfile::TempDir) -> Vec<(String, usize)> {
        let text = std::fs::read_to_string(file(state)).expect("the letters file");
        serde_json::from_str::<Vec<Entry>>(&text)
            .expect("the letters file parses")
            .into_iter()
            .map(|entry| (entry.id, entry.letter))
            .collect()
    }

    fn listing(daemon: &str, live: &[&str]) -> Option<(String, HashSet<String>)> {
        Some((daemon.into(), keys(live).into_iter().collect()))
    }

    #[test]
    fn only_a_lettered_title_is_shortened_inside_the_word() {
        assert_eq!(
            fit_lettered("Orchestrator(B)", 15).as_deref(),
            Some("Orchestrator(B)")
        );
        assert_eq!(
            fit_lettered("Orchestrator(B)", 14).as_deref(),
            Some("Orchestrat…(B)")
        );
        assert_eq!(
            fit_lettered("Orchestrator(AB)", 6).as_deref(),
            Some("O…(AB)")
        );
        assert_eq!(fit_lettered("Orchestrator(B)", 4), None);
        assert_eq!(fit_lettered("Orchestrator", 3), None);
        assert_eq!(fit_lettered("release-boss", 3), None);
    }

    #[test]
    fn a_name_that_only_starts_like_a_lettered_title_is_left_whole() {
        let long = format!("Orchestrator({}", "x".repeat(100));
        let closed = format!("{long})");
        for name in [
            long.as_str(),
            closed.as_str(),
            "Orchestrator(east) backend migration",
            "Orchestrator()",
            "Orchestrator(b)",
            "Orchestrator(B) two",
            "Orchestrator(B",
        ] {
            assert_eq!(letter_mark(name), None, "{name}");
            assert_eq!(fit_lettered(name, 20), None, "{name}");
        }
        assert_eq!(letter_mark("Orchestrator(AB)"), Some("(AB)"));
    }

    #[test]
    fn a_word_is_shortened_inside_itself_so_that_its_letter_stays() {
        assert_eq!(
            fit_word(DISPATCHER, "(B)", 13).as_deref(),
            Some("Dispatcher(B)")
        );
        assert_eq!(
            fit_word(DISPATCHER, "(B)", 12).as_deref(),
            Some("Dispatch…(B)")
        );
        assert_eq!(fit_word(DISPATCHER, "(B)", 6).as_deref(), Some("Di…(B)"));
        assert_eq!(fit_word(DISPATCHER, "(B)", 5).as_deref(), Some("D…(B)"));
        assert_eq!(fit_word(DISPATCHER, "(B)", 4), None);
        assert_eq!(fit_word(DISPATCHER, "(AB)", 6).as_deref(), Some("D…(AB)"));
        assert_eq!(fit_word(DISPATCHER, "(AB)", 5), None);
        // With no letter to keep, the word gives up all but its first letter.
        assert_eq!(fit_word(DISPATCHER, "", 10).as_deref(), Some("Dispatcher"));
        assert_eq!(fit_word(DISPATCHER, "", 9).as_deref(), Some("Dispatch…"));
        assert_eq!(fit_word(DISPATCHER, "", 2).as_deref(), Some("D…"));
        assert_eq!(fit_word(DISPATCHER, "", 1), None);
        assert_eq!(fit_word(DISPATCHER, "", 0), None);
    }

    fn dispatchers_at(state: &tempfile::TempDir) -> DispatcherLetters {
        DispatcherLetters::persisted_at(state.path().to_path_buf())
    }

    fn panes(ids: &[&str]) -> Vec<String> {
        keys(ids)
    }

    fn dispatcher_file(state: &tempfile::TempDir) -> Vec<(String, usize, Option<String>)> {
        let path = state.path().join(DISPATCHER_STORE_DIR).join(STORE_FILE);
        let text = std::fs::read_to_string(path).expect("the dispatcher letters file");
        serde_json::from_str::<Vec<Entry>>(&text)
            .expect("the file parses")
            .into_iter()
            .map(|entry| (entry.id, entry.letter, entry.daemon))
            .collect()
    }

    /// Dispatcher panes have a pool of their own, in a folder of their own:
    /// they take none of the orchestrators' letters, nor give any back.
    #[test]
    fn dispatcher_letters_are_a_pool_of_their_own() {
        let dir = state();
        let mut orchestrators = at(&dir);
        let mut dispatchers = dispatchers_at(&dir);
        dispatchers.seen_on("1", "d");
        dispatchers.seen_on("2", "d");

        assert_eq!(dispatchers.names(&panes(&["1"])), ["Dispatcher"]);
        assert_eq!(orchestrators.names(&keys(&["x"])), ["Orchestrator"]);
        assert_eq!(
            dispatchers.names(&panes(&["1", "2"])),
            ["Dispatcher(A)", "Dispatcher(B)"]
        );
        assert_eq!(
            orchestrators.names(&keys(&["x", "y"])),
            ["Orchestrator(A)", "Orchestrator(B)"]
        );
        assert_eq!(
            on_file(&dir),
            [("x".to_string(), 0), ("y".to_string(), 1)],
            "a dispatcher's letter is never saved with the orchestrators'"
        );
        assert_eq!(
            dispatcher_file(&dir),
            [
                ("1".to_string(), 0, Some("d".to_string())),
                ("2".to_string(), 1, Some("d".to_string()))
            ]
        );
    }

    /// A write that fails leaves the closed panes waiting to be removed from
    /// the file, and they are kept to the newest `STORE_CAP`.
    #[test]
    fn closed_dispatchers_stay_bounded_when_the_file_cannot_be_written() {
        let dir = state();
        let mut dispatchers = dispatchers_at(&dir);
        dispatchers.seen_on("first", "d");
        dispatchers.names(&panes(&["first"]));
        // A directory where the file belongs: it cannot be written over.
        let file = dir.path().join(DISPATCHER_STORE_DIR).join(STORE_FILE);
        std::fs::remove_file(&file).expect("the file written first");
        std::fs::create_dir(&file).expect("a directory in its place");
        for index in 0..STORE_CAP * 2 {
            let pane = format!("p{index}");
            dispatchers.seen_on(&pane, "d");
            dispatchers.names(&panes(&[&pane]));
        }
        assert!(file.is_dir(), "the write did not go through");
        assert_eq!(dispatchers.gone.len(), STORE_CAP);
    }

    /// A pane keeps its letter while it is among the open ones, a lone one
    /// still holds its own, and the lowest free letter goes to the next.
    #[test]
    fn a_dispatcher_keeps_its_letter_until_its_pane_goes() {
        let mut dispatchers = DispatcherLetters::default();

        dispatchers.names(&panes(&["1", "2"]));
        assert_eq!(dispatchers.names(&panes(&["2"])), ["Dispatcher"]);
        assert!(!dispatchers.held.contains_key("1"), "freed with its pane");
        assert_eq!(
            dispatchers.names(&panes(&["2", "3"])),
            ["Dispatcher(B)", "Dispatcher(A)"]
        );
        // A pane given twice is one dispatcher.
        assert_eq!(
            dispatchers.names(&panes(&["3", "3"])),
            ["Dispatcher", "Dispatcher"]
        );
    }

    /// Open d1(A), d2(B), d3(C), close d1 and restart the TUI: d2 stays B and
    /// d3 stays C, and a dispatcher opened afterwards takes the free `A`.
    #[test]
    fn dispatcher_letters_survive_a_restart() {
        let dir = state();
        let all = panes(&["1", "2", "3"]);
        let mut first = dispatchers_at(&dir);
        for pane in &all {
            first.seen_on(pane, "d");
        }
        assert_eq!(
            first.names(&all),
            ["Dispatcher(A)", "Dispatcher(B)", "Dispatcher(C)"]
        );
        first.names(&panes(&["2", "3"]));
        assert_eq!(
            dispatcher_file(&dir),
            [
                ("2".to_string(), 1, Some("d".to_string())),
                ("3".to_string(), 2, Some("d".to_string()))
            ],
            "the closed pane's line is gone"
        );

        let mut restarted = dispatchers_at(&dir);
        for pane in ["2", "3", "4"] {
            restarted.seen_on(pane, "d");
        }
        assert_eq!(
            restarted.names(&panes(&["2", "3"])),
            ["Dispatcher(B)", "Dispatcher(C)"]
        );
        assert_eq!(
            restarted.names(&panes(&["2", "3", "4"])),
            ["Dispatcher(B)", "Dispatcher(C)", "Dispatcher(A)"]
        );
        let d = || Some("d".to_string());
        assert_eq!(
            dispatcher_file(&dir),
            [
                ("2".to_string(), 1, d()),
                ("3".to_string(), 2, d()),
                ("4".to_string(), 0, d())
            ],
            "the fourth pane is saved too"
        );
    }

    /// Two TUIs on one daemon process: Y opens pane 3 as C; X, which does not
    /// know pane 3, opens pane 4. X takes neither C nor pane 3's line, and
    /// after Y restarts pane 3 still reads C.
    #[test]
    fn a_tui_that_does_not_know_a_dispatcher_leaves_its_letter() {
        let dir = state();
        let mut x = dispatchers_at(&dir);
        let mut y = dispatchers_at(&dir);
        for tui in [&mut x, &mut y] {
            tui.seen_on("1", "d");
            tui.seen_on("2", "d");
            tui.names(&panes(&["1", "2"]));
        }
        y.seen_on("3", "d");
        assert_eq!(
            y.names(&panes(&["1", "2", "3"])),
            ["Dispatcher(A)", "Dispatcher(B)", "Dispatcher(C)"]
        );

        x.seen_on("4", "d");
        assert_eq!(
            x.names(&panes(&["1", "2", "4"])),
            ["Dispatcher(A)", "Dispatcher(B)", "Dispatcher(D)"]
        );
        let d = || Some("d".to_string());
        assert_eq!(
            dispatcher_file(&dir),
            [
                ("3".to_string(), 2, d()),
                ("1".to_string(), 0, d()),
                ("2".to_string(), 1, d()),
                ("4".to_string(), 3, d())
            ],
            "pane 3's line is still there"
        );

        let mut restarted = dispatchers_at(&dir);
        for pane in ["1", "2", "3", "4"] {
            restarted.seen_on(pane, "d");
        }
        assert_eq!(
            restarted.names(&panes(&["1", "2", "3", "4"])),
            [
                "Dispatcher(A)",
                "Dispatcher(B)",
                "Dispatcher(C)",
                "Dispatcher(D)"
            ]
        );
    }

    /// A pane the daemon's listing at attach no longer has was closed while no
    /// TUI watched: its line goes and its letter is free. Another daemon
    /// process's lines stay.
    #[test]
    fn a_listing_at_attach_frees_the_letters_of_panes_that_are_gone() {
        let dir = state();
        let mut elsewhere = dispatchers_at(&dir);
        elsewhere.seen_on("1", "other");
        elsewhere.names(&panes(&["1"]));
        let mut first = dispatchers_at(&dir);
        first.seen_on("1", "d");
        first.seen_on("2", "d");
        first.names(&panes(&["1", "2"]));

        let mut next = dispatchers_at(&dir);
        let before = next.lines_on_file().unwrap();
        next.reconcile(&before, "d", &["1".to_string()].into_iter().collect());
        assert_eq!(
            dispatcher_file(&dir),
            [
                ("1".to_string(), 0, Some("other".to_string())),
                ("1".to_string(), 0, Some("d".to_string()))
            ]
        );
        // The freed letter is given out next.
        next.seen_on("1", "d");
        next.seen_on("3", "d");
        assert_eq!(
            next.names(&panes(&["1", "3"])),
            ["Dispatcher(A)", "Dispatcher(B)"]
        );
    }

    /// A line another TUI saves after this one read the file, and before the
    /// listing was applied, stays.
    #[test]
    fn a_line_written_after_the_early_read_stays_through_reconcile() {
        let dir = state();
        let mut first = dispatchers_at(&dir);
        first.seen_on("1", "d");
        first.seen_on("2", "d");
        first.names(&panes(&["1", "2"]));

        let mut next = dispatchers_at(&dir);
        let before = next.lines_on_file().unwrap();
        let mut other = dispatchers_at(&dir);
        other.seen_on("1", "d");
        other.seen_on("2", "d");
        other.seen_on("3", "d");
        other.names(&panes(&["1", "2", "3"]));
        next.reconcile(&before, "d", &HashSet::new());
        assert_eq!(
            dispatcher_file(&dir),
            [("3".to_string(), 2, Some("d".to_string()))]
        );
    }

    /// A listing with no panes frees every stale letter of that daemon
    /// process, so the next dispatcher takes `A`.
    #[test]
    fn an_empty_listing_frees_the_stale_letters_of_its_daemon_process() {
        let dir = state();
        let mut first = dispatchers_at(&dir);
        first.seen_on("1", "d");
        first.seen_on("2", "d");
        first.names(&panes(&["1", "2"]));

        let mut next = dispatchers_at(&dir);
        let before = next.lines_on_file().unwrap();
        next.reconcile(&before, "d", &HashSet::new());
        assert!(dispatcher_file(&dir).is_empty());
        next.seen_on("3", "d");
        next.seen_on("4", "d");
        assert_eq!(
            next.names(&panes(&["3", "4"])),
            ["Dispatcher(A)", "Dispatcher(B)"]
        );
    }

    /// Pane ids repeat from one daemon process to the next, so a line saved
    /// for another daemon process gives its pane id no letter.
    #[test]
    fn a_saved_letter_belongs_to_its_daemon_process() {
        let dir = state();
        let mut first = dispatchers_at(&dir);
        first.seen_on("1", "old");
        first.seen_on("2", "old");
        first.names(&panes(&["1", "2"]));

        let mut next = dispatchers_at(&dir);
        next.seen_on("2", "new");
        next.seen_on("3", "new");
        assert_eq!(
            next.names(&panes(&["2", "3"])),
            ["Dispatcher(A)", "Dispatcher(B)"]
        );
        let on_file = dispatcher_file(&dir);
        assert!(on_file.contains(&("2".to_string(), 0, Some("new".to_string()))));
        assert!(
            on_file.contains(&("2".to_string(), 1, Some("old".to_string()))),
            "the other daemon process's line stays: {on_file:?}"
        );
    }

    /// A pane whose daemon process is not known is lettered in memory and not
    /// saved; its line is written once the daemon process is known.
    #[test]
    fn a_pane_is_saved_once_its_daemon_process_is_known() {
        let dir = state();
        let mut letters = dispatchers_at(&dir);
        assert_eq!(
            letters.names(&panes(&["1", "2"])),
            ["Dispatcher(A)", "Dispatcher(B)"]
        );
        assert!(
            !dir.path()
                .join(DISPATCHER_STORE_DIR)
                .join(STORE_FILE)
                .exists()
        );
        letters.seen_on("1", "d");
        letters.seen_on("2", "d");
        letters.names(&panes(&["1", "2"]));
        assert_eq!(dispatcher_file(&dir).len(), 2);
    }

    #[test]
    fn letters_continue_past_z() {
        let named: Vec<String> = [0, 25, 26, 27, 51, 52, 701, 702]
            .into_iter()
            .map(letter_name)
            .collect();
        assert_eq!(named, ["A", "Z", "AA", "AB", "AZ", "BA", "ZZ", "AAA"]);
    }

    /// Two teams hold A and B; the TUI reopens with only the second back, and a
    /// third opens. It takes C, and the first still has A when it returns.
    #[test]
    fn an_absent_orchestrator_keeps_its_letter_from_a_new_one() {
        let dir = state();
        at(&dir).names(&keys(&["x", "y"]));

        let mut second = at(&dir);
        assert_eq!(
            second.names(&keys(&["y", "z"])),
            ["Orchestrator(B)", "Orchestrator(C)"]
        );
        assert_eq!(
            second.names(&keys(&["y", "z", "x"])),
            ["Orchestrator(B)", "Orchestrator(C)", "Orchestrator(A)"]
        );
    }

    #[test]
    fn two_tuis_seeing_new_orchestrators_in_opposite_orders_agree() {
        let dir = state();
        let mut first = at(&dir);
        let mut second = at(&dir);
        assert_eq!(first.names(&keys(&["x"])), ["Orchestrator"]);
        assert_eq!(second.names(&keys(&["x"])), ["Orchestrator"]);

        assert_eq!(
            second.names(&keys(&["x", "z"])),
            ["Orchestrator(A)", "Orchestrator(B)"]
        );
        assert_eq!(
            first.names(&keys(&["x", "y"])),
            ["Orchestrator(A)", "Orchestrator(C)"]
        );
        assert_eq!(
            first.names(&keys(&["x", "y", "z"])),
            ["Orchestrator(A)", "Orchestrator(C)", "Orchestrator(B)"]
        );
        assert_eq!(
            second.names(&keys(&["x", "z", "y"])),
            ["Orchestrator(A)", "Orchestrator(B)", "Orchestrator(C)"]
        );
    }

    #[test]
    fn a_released_letter_is_free_in_every_tui() {
        let dir = state();
        let mut first = at(&dir);
        first.names(&keys(&["x", "y"]));
        let mut second = at(&dir);
        second.names(&keys(&["y"]));

        first.release("x");
        assert_eq!(on_file(&dir), [("y".to_string(), 1)]);
        assert_eq!(
            second.names(&keys(&["y", "z"])),
            ["Orchestrator(B)", "Orchestrator(A)"]
        );
    }

    #[test]
    fn a_repeated_key_keeps_one_title_and_writes_once() {
        let dir = state();
        let mut letters = at(&dir);
        let open = keys(&["x", "x", "y"]);
        let titles = ["Orchestrator(A)", "Orchestrator(A)", "Orchestrator(B)"];
        assert_eq!(letters.names(&open), titles);
        std::fs::remove_file(file(&dir)).unwrap();
        assert_eq!(letters.names(&open), titles);
        assert!(!file(&dir).exists(), "nothing new, so nothing is written");
        assert_eq!(at(&dir).names(&keys(&["x", "x"])), ["Orchestrator"; 2]);
    }

    #[test]
    fn an_orchestrator_with_no_instance_id_is_not_saved() {
        let dir = state();
        let mut letters = at(&dir);
        let loose = format!("{LOOSE_PREFIX}5");
        letters.names(&[loose.clone(), "pane:5".to_string()]);
        assert_eq!(on_file(&dir), [("pane:5".to_string(), 1)]);
        letters.names(&keys(&["pane:5"]));
        assert!(!letters.holds(&loose), "freed with its card");
    }

    /// A team the daemon it was seen on no longer lists was closed. One last
    /// seen on another daemon process may yet be restored.
    #[test]
    fn a_team_closed_with_no_tui_watching_is_released_at_start() {
        let dir = state();
        let mut first = at(&dir);
        first.seen_on("x", "one");
        first.seen_on("y", "one");
        first.names(&keys(&["x", "y"]));

        at(&dir).reconcile(|| listing("two", &[]));
        assert_eq!(on_file(&dir).len(), 2);
        at(&dir).reconcile(|| None);
        assert_eq!(on_file(&dir).len(), 2);
        at(&dir).reconcile(|| listing("one", &["y"]));
        assert_eq!(on_file(&dir), [("y".to_string(), 1)]);
    }

    #[test]
    fn a_restored_team_is_stamped_with_the_daemon_it_is_on_now() {
        let dir = state();
        let mut first = at(&dir);
        first.seen_on("x", "one");
        first.names(&keys(&["x"]));
        first.seen_on("x", "two");
        first.names(&keys(&["x"]));

        at(&dir).reconcile(|| listing("two", &[]));
        assert!(on_file(&dir).is_empty());
    }

    #[test]
    fn a_team_saved_while_the_daemon_is_asked_stays() {
        let dir = state();
        let mut first = at(&dir);
        first.seen_on("x", "one");
        first.seen_on("y", "one");
        first.names(&keys(&["x", "y"]));

        at(&dir).reconcile(|| {
            let mut other = at(&dir);
            other.seen_on("y", "one");
            other.seen_on("z", "one");
            other.names(&keys(&["y", "z"]));
            assert_eq!(on_file(&dir).len(), 3, "the file is not held");
            listing("one", &["y"])
        });
        assert_eq!(on_file(&dir), [("y".to_string(), 1), ("z".to_string(), 2)]);
    }

    #[test]
    fn an_overlong_daemon_process_id_is_not_kept() {
        let dir = state();
        let mut letters = at(&dir);
        let longest = "d".repeat(DAEMON_ID_MAX);
        letters.seen_on("x", &longest);
        letters.seen_on("y", &"d".repeat(DAEMON_ID_MAX + 1));
        letters.names(&keys(&["x", "y"]));
        let text = std::fs::read_to_string(file(&dir)).unwrap();
        let entries: Vec<Entry> = serde_json::from_str(&text).unwrap();
        let daemons: Vec<Option<String>> = entries.into_iter().map(|entry| entry.daemon).collect();
        assert_eq!(daemons, [Some(longest), None]);
    }

    #[test]
    fn a_damaged_file_is_replaced() {
        let dir = state();
        let mut first = at(&dir);
        first.names(&keys(&["w"]));
        std::fs::write(file(&dir), "not json").unwrap();
        assert_eq!(at(&dir).names(&keys(&["x"])), ["Orchestrator"]);
        assert_eq!(on_file(&dir), [("x".to_string(), 0)]);
    }

    #[test]
    fn the_file_stays_bounded() {
        let dir = state();
        let mut letters = at(&dir);
        for index in 0..STORE_CAP * 2 {
            letters.names(&[format!("orch-{index}")]);
        }
        let entries = on_file(&dir);
        assert_eq!(entries.len(), STORE_CAP + 1);
        assert_eq!(
            entries.last().unwrap().0,
            format!("orch-{}", STORE_CAP * 2 - 1)
        );
    }

    #[cfg(unix)]
    #[test]
    fn links_planted_in_the_folder_are_not_followed() {
        use std::os::unix::fs::{PermissionsExt as _, symlink};
        let dir = state();
        let mut letters = at(&dir);
        letters.names(&keys(&["x"]));
        let other = state();
        let victim = other.path().join("victim");
        let planted = r#"[{"id":"y","letter":0}]"#;
        std::fs::write(&victim, planted).unwrap();
        std::fs::remove_file(file(&dir)).unwrap();
        symlink(&victim, file(&dir)).unwrap();
        let pending = dir
            .path()
            .join(STORE_DIR)
            .join(format!(".pending-{}", std::process::id()));
        symlink(&victim, &pending).unwrap();

        // The linked file is not read, so `y` holds nothing here.
        assert_eq!(
            at(&dir).names(&keys(&["z"])),
            ["Orchestrator"],
            "a new letters file replaces the link"
        );
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), planted);
        assert_eq!(on_file(&dir), [("z".to_string(), 0)]);
        let meta = std::fs::symlink_metadata(file(&dir)).unwrap();
        assert!(meta.is_file());
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        assert!(!pending.exists(), "no temporary file is left");
    }

    fn hold(state: &tempfile::TempDir) -> Store {
        Store::open(state.path(), STORE_DIR, LOCK_WAIT).unwrap()
    }

    #[test]
    fn a_tui_waits_for_the_one_holding_the_file() {
        let dir = state();
        let held = hold(&dir);
        let mut letters = at(&dir);
        // Far longer than the holder keeps it, however loaded the machine.
        letters.lock_wait = Duration::from_secs(60);
        let waiting = std::thread::spawn(move || letters.names(&keys(&["x", "y"])));
        std::thread::sleep(Duration::from_millis(300));
        assert!(!waiting.is_finished(), "read while another TUI held it");
        held.write(&[Entry {
            id: "x".into(),
            letter: 1,
            daemon: None,
        }]);
        drop(held);
        assert_eq!(
            waiting.join().unwrap(),
            ["Orchestrator(B)", "Orchestrator(A)"]
        );
    }

    /// The other TUI never lets go: each call still returns, and works from
    /// memory. A team closed meanwhile leaves the file at the next write.
    #[test]
    fn a_tui_does_not_wait_for_good_on_a_held_file() {
        let dir = state();
        let mut letters = at(&dir);
        letters.seen_on("x", "one");
        letters.names(&keys(&["x"]));
        let held = hold(&dir);

        let (done, returned) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let titles = letters.names(&keys(&["x", "y"]));
            letters.release("x");
            letters.reconcile(|| listing("one", &[]));
            done.send((titles, letters)).unwrap();
        });
        let (titles, mut letters) = returned
            .recv_timeout(Duration::from_secs(60))
            .expect("returned while the file was held");
        assert_eq!(titles, ["Orchestrator(A)", "Orchestrator(B)"]);
        assert_eq!(on_file(&dir), [("x".to_string(), 0)], "nothing written");
        drop(held);

        assert_eq!(
            letters.names(&keys(&["y", "z"])),
            ["Orchestrator(B)", "Orchestrator(A)"]
        );
        assert_eq!(on_file(&dir), [("y".to_string(), 1), ("z".to_string(), 0)]);
    }
}
