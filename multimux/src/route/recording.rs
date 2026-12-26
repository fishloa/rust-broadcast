//! Which DVR archives of a route cannot be recorded into now, and why.
//!
//! A program whose archive is one of them is served and not recorded
//! ([`ArchiveUse::Withheld`]); the route's other programs are recorded.

use std::collections::{BTreeMap, BTreeSet};

use parking_lot::Mutex;

use crate::MultimuxError;
use crate::dvr::{ArchiveStart, ProgramArchive};

/// What a program does with its archive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ArchiveUse {
    /// It has none: no `program_number` names one.
    Unnamed,
    /// It records into it.
    Recorded(ProgramArchive),
    /// It is not recorded, because this archive cannot be used now.
    Withheld(ProgramArchive),
}

impl ArchiveUse {
    pub(super) fn recorded(self) -> Option<ProgramArchive> {
        match self {
            Self::Recorded(archive) => Some(archive),
            _ => None,
        }
    }

    pub(super) fn withheld(self) -> Option<ProgramArchive> {
        match self {
            Self::Withheld(archive) => Some(archive),
            _ => None,
        }
    }

    pub(super) fn named(self) -> Option<ProgramArchive> {
        self.recorded().or(self.withheld())
    }
}

#[derive(Debug, Default)]
struct Faults {
    /// The archives cannot be listed: none of them can be recorded into.
    root: Option<String>,
    unreadable: BTreeMap<ProgramArchive, String>,
    /// The archives no recorder can be created for.
    uncreatable: BTreeMap<ProgramArchive, String>,
    /// A replacement of the route reports its state now.
    replaced: bool,
}

impl Faults {
    fn of(&self, archive: ProgramArchive) -> bool {
        self.unreadable.contains_key(&archive) || self.uncreatable.contains_key(&archive)
    }

    fn kinds(&self) -> (bool, bool) {
        (
            self.root.is_some() || !self.unreadable.is_empty(),
            !self.uncreatable.is_empty(),
        )
    }
}

/// The faults of one route's archives.
#[derive(Debug, Default)]
pub(super) struct ArchiveFaults {
    faults: Mutex<Faults>,
    found: tokio::sync::Notify,
}

impl ArchiveFaults {
    pub(super) fn blocks(&self, archive: ProgramArchive) -> bool {
        let faults = self.faults.lock();
        faults.root.is_some() || faults.of(archive)
    }

    /// Whether `archive` itself has a fault.
    pub(super) fn names(&self, archive: ProgramArchive) -> bool {
        self.faults.lock().of(archive)
    }

    /// Whether some archive cannot be read, and whether no recorder can be
    /// created for some archive.
    pub(super) fn kinds(&self) -> (bool, bool) {
        self.faults.lock().kinds()
    }

    /// The archives no recorder can be created for.
    pub(super) fn uncreatable(&self) -> BTreeSet<ProgramArchive> {
        self.faults.lock().uncreatable.keys().copied().collect()
    }

    /// The archives to leave as they are; `None` when none can be told apart.
    pub(super) fn untouchable(&self) -> Option<BTreeSet<ProgramArchive>> {
        let faults = self.faults.lock();
        faults
            .root
            .is_none()
            .then(|| faults.unreadable.keys().copied().collect())
    }

    /// Every fault, one after the other.
    pub(super) fn describe(&self) -> Option<String> {
        let faults = self.faults.lock();
        let all: Vec<&str> = faults
            .root
            .iter()
            .chain(faults.unreadable.values())
            .chain(faults.uncreatable.values())
            .map(String::as_str)
            .collect();
        (!all.is_empty()).then(|| all.join("; "))
    }

    /// Take the outcome of reading every archive.
    pub(super) fn read_all(&self, route: &str, start: &ArchiveStart) {
        let root = start.root_fault.as_ref().map(MultimuxError::to_string);
        let mut faults = self.faults.lock();
        if let Some(fault) = root
            .as_ref()
            .filter(|fault| Some(*fault) != faults.root.as_ref())
        {
            log_unreadable(route, fault);
        }
        faults.root = root;
        faults
            .unreadable
            .retain(|archive, _| start.faults.contains_key(archive));
        drop(faults);
        self.read_some(route, start);
    }

    /// Take the outcome of reading again: every archive after a fault of the
    /// root, those that could not be read otherwise.
    pub(super) fn read_again(&self, route: &str, start: &ArchiveStart) {
        if self.faults.lock().root.is_some() {
            self.read_all(route, start);
        } else {
            self.read_some(route, start);
        }
    }

    fn read_some(&self, route: &str, start: &ArchiveStart) {
        let mut faults = self.faults.lock();
        for archive in start.floors.keys() {
            faults.unreadable.remove(archive);
            faults.uncreatable.remove(archive);
        }
        for (archive, fault) in &start.faults {
            let fault = fault.to_string();
            if faults.unreadable.get(archive) != Some(&fault) {
                log_unreadable(route, &fault);
            }
            faults.uncreatable.remove(archive);
            faults.unreadable.insert(*archive, fault);
            self.found.notify_one();
        }
        for (archive, fault) in &start.uncreatable {
            if faults.uncreatable.get(archive) != Some(fault) {
                log_uncreatable(route, fault);
            }
            faults.uncreatable.insert(*archive, fault.clone());
        }
        publish(route, &faults);
    }

    /// No recorder can be created for `archive`.
    pub(super) fn creation_failed(&self, route: &str, archive: ProgramArchive, fault: String) {
        log_uncreatable(route, &fault);
        let mut faults = self.faults.lock();
        faults.uncreatable.insert(archive, fault);
        publish(route, &faults);
        self.found.notify_one();
    }

    /// This route was replaced: what its gauges say is the replacement's.
    pub(super) fn replaced(&self) {
        self.faults.lock().replaced = true;
    }

    /// Waits until there is a fault.
    pub(super) async fn wait(&self) {
        loop {
            let found = self.found.notified();
            if self.describe().is_some() {
                return;
            }
            found.await;
        }
    }

    pub(super) fn publish(&self, route: &str) {
        publish(route, &self.faults.lock());
    }
}

fn publish(route: &str, faults: &Faults) {
    if faults.replaced {
        return;
    }
    let (unreadable, uncreatable) = faults.kinds();
    for (gauge, set) in [
        (crate::prometheus::DVR_ARCHIVE_UNREADABLE, unreadable),
        (crate::prometheus::DVR_RECORDER_UNCREATABLE, uncreatable),
    ] {
        metrics::gauge!(gauge, "route" => route.to_string()).set(if set { 1.0 } else { 0.0 });
    }
}

fn log_uncreatable(route: &str, fault: &str) {
    tracing::error!(
        route,
        error = %fault,
        "DVR recorder cannot be created: the program is served and NOT recorded; it is tried \
         again until it can be"
    );
}

fn log_unreadable(route: &str, fault: &str) {
    tracing::error!(
        route,
        error = %fault,
        "DVR archive cannot be read: the program it belongs to is served and NOT recorded; the \
         archive is left as it is and read again until it can be"
    );
}
