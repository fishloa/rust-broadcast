//! Data-carousel module reassembly — collects [`DownloadDataBlock`]s into
//! complete modules per the DII's `moduleSize`/`blockSize` announcement
//! (`private/specs-verified/dvb/dvb-si/text/iso_13818_6/module-reassembly.md`).

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::collections::VecDeque;
use alloc::vec::Vec;

use broadcast_core::damage::{Damage, DamageKind, Severity};

use super::messages::{Dii, DownloadDataBlock};

/// Most blocks one module can have: `blockNumber` is 16 bits, so a module
/// announced with more blocks could never complete.
const MAX_MODULE_BLOCKS: usize = u16::MAX as usize + 1;

/// Identifies one module instance on the carousel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ModuleKey {
    /// downloadId from the DII / DDB headers.
    pub download_id: u32,
    /// moduleId from the DII module entry.
    pub module_id: u16,
    /// moduleVersion — a version bump restarts collection.
    pub module_version: u8,
}

/// A fully reassembled module.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Module {
    /// Identity of the completed module.
    pub key: ModuleKey,
    /// The `moduleSize` bytes, in order.
    pub data: Vec<u8>,
}

/// Internal map key: one slot per module instance, version held in the
/// [`Slot`] — so the stale-version check in `note_dii` is a single keyed
/// lookup instead of a scan over every in-progress module.
type SlotKey = (u32, u16); // (download_id, module_id)

/// Bytes charged to the budget for each received block beyond its payload:
/// the map entry and the boxed slice header.
const BLOCK_OVERHEAD: usize = size_of::<u16>() + size_of::<Box<[u8]>>();
/// Bytes charged to the budget for each in-progress slot.
const SLOT_OVERHEAD: usize = size_of::<SlotKey>() + size_of::<Slot>();

/// Per-module collection state. Only blocks that have arrived are held, so
/// memory follows what was received, never the announced `moduleSize`.
struct Slot {
    module_version: u8,
    block_size: usize,
    module_size: usize,
    blocks: BTreeMap<u16, Box<[u8]>>,
    n_blocks: usize,
    held: usize,
    touched: u64,
}

/// The caller's bounds on a [`ModuleReassembler`]. There is no default: the
/// right numbers depend on the carousel being followed and the memory the
/// host can spare.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReassemblerLimits {
    /// Largest announced `moduleSize` accepted.
    pub max_module_size: u32,
    /// Bytes held across every in-progress module, counting each received
    /// block's payload and bookkeeping and each slot's bookkeeping.
    pub max_total_bytes: usize,
    /// In-progress module slots, and remembered completed versions.
    pub max_slots: usize,
    /// A slot untouched for this many `note_dii`/`feed_ddb` calls is
    /// evicted. `u64::MAX` never evicts.
    pub max_idle: u64,
}

impl ReassemblerLimits {
    /// The [`broadcast_core::Profile`] preset; replace any field with its
    /// `with_*` setter.
    #[must_use]
    pub fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            max_module_size: profile.select(
                REASSEMBLER_MODULE_EMBEDDED,
                REASSEMBLER_MODULE_DEVICE,
                REASSEMBLER_MODULE_SERVER,
                REASSEMBLER_MODULE_HEADEND,
            ),
            max_total_bytes: profile.select(
                REASSEMBLER_BYTES_EMBEDDED,
                REASSEMBLER_BYTES_DEVICE,
                REASSEMBLER_BYTES_SERVER,
                REASSEMBLER_BYTES_HEADEND,
            ),
            max_slots: profile.select(
                REASSEMBLER_SLOTS_EMBEDDED,
                REASSEMBLER_SLOTS_DEVICE,
                REASSEMBLER_SLOTS_SERVER,
                REASSEMBLER_SLOTS_HEADEND,
            ),
            max_idle: profile.select(
                REASSEMBLER_IDLE_EMBEDDED,
                REASSEMBLER_IDLE_DEVICE,
                REASSEMBLER_IDLE_SERVER,
                REASSEMBLER_IDLE_HEADEND,
            ),
        }
    }

    /// Replace the largest accepted module size.
    #[must_use]
    pub fn with_max_module_size(mut self, value: u32) -> Self {
        self.max_module_size = value;
        self
    }

    /// Replace the total held byte budget.
    #[must_use]
    pub fn with_max_total_bytes(mut self, value: usize) -> Self {
        self.max_total_bytes = value;
        self
    }

    /// Replace the in-progress slot cap.
    #[must_use]
    pub fn with_max_slots(mut self, value: usize) -> Self {
        self.max_slots = value;
        self
    }

    /// Replace the idle eviction threshold.
    #[must_use]
    pub fn with_max_idle(mut self, value: u64) -> Self {
        self.max_idle = value;
        self
    }
}

/// Embedded: 1 MiB modules on one small program. Provisional until measured on armv7/wasm32 (#4766).
const REASSEMBLER_MODULE_EMBEDDED: u32 = 1 << 20;
/// Device: 4 MiB modules a player may fetch.
const REASSEMBLER_MODULE_DEVICE: u32 = 4 << 20;
/// Server: 16 MiB modules a live origin receives.
const REASSEMBLER_MODULE_SERVER: u32 = 16 << 20;
/// Headend: 64 MiB modules, the largest whole-carousel file.
const REASSEMBLER_MODULE_HEADEND: u32 = 64 << 20;
/// Embedded: 2 MiB held across carousels. Provisional until measured on armv7/wasm32 (#4766).
const REASSEMBLER_BYTES_EMBEDDED: usize = 2 << 20;
/// Device: 8 MiB held across carousels.
const REASSEMBLER_BYTES_DEVICE: usize = 8 << 20;
/// Server: 32 MiB held across carousels.
const REASSEMBLER_BYTES_SERVER: usize = 32 << 20;
/// Headend: 128 MiB held across a whole multiplex's carousels.
const REASSEMBLER_BYTES_HEADEND: usize = 128 << 20;
/// Embedded: 4 in-progress modules. Provisional until measured on armv7/wasm32 (#4766).
const REASSEMBLER_SLOTS_EMBEDDED: usize = 4;
/// Device: 16 in-progress modules.
const REASSEMBLER_SLOTS_DEVICE: usize = 16;
/// Server: 64 in-progress modules.
const REASSEMBLER_SLOTS_SERVER: usize = 64;
/// Headend: 256 in-progress modules across the multiplex.
const REASSEMBLER_SLOTS_HEADEND: usize = 256;
/// Embedded: 256 feed calls without a block before eviction. Provisional until measured on armv7/wasm32 (#4766).
const REASSEMBLER_IDLE_EMBEDDED: u64 = 256;
/// Device: 512 feed calls without a block before eviction.
const REASSEMBLER_IDLE_DEVICE: u64 = 512;
/// Server: 1024 feed calls without a block before eviction.
const REASSEMBLER_IDLE_SERVER: u64 = 1024;
/// Headend: 4096 feed calls across a full carousel cycle before eviction.
const REASSEMBLER_IDLE_HEADEND: u64 = 4096;

/// Collects DDB blocks into complete modules.
///
/// Usage: call [`note_dii`](Self::note_dii) for every DII (repeats are
/// idempotent; a changed `moduleVersion` restarts that module), then feed
/// every DDB through [`feed_ddb`](Self::feed_ddb). DDBs for modules not yet
/// announced by a DII are ignored — carousels repeat, so the block comes
/// round again after the DII has been seen.
///
/// Memory bounds, all from [`ReassemblerLimits`]: each announced module is
/// capped at `max_module_size`; memory is taken per received block, never
/// for the announced size, and everything held (blocks and slot bookkeeping)
/// is charged to `max_total_bytes`; the number of in-progress slots is
/// capped at `max_slots`; a slot idle for more than `max_idle` calls is
/// evicted. A block that would exceed the byte budget after stale slots are
/// evicted is refused and counted ([`refused_blocks`](Self::refused_blocks));
/// a DII that would exceed the slot cap is skipped until space frees.
/// `moduleSize == 0` announcements are rejected outright.
pub struct ModuleReassembler {
    slots: BTreeMap<SlotKey, Slot>,
    /// Last-completed `module_version` per module key, so a DII repeat with
    /// an unchanged version does not recreate a slot and reassemble +
    /// re-emit the same module every carousel cycle (r02-W6). Bounded FIFO
    /// (`completed_order`), independent of `slots`, so a hostile stream
    /// rotating `download_id`/`module_id` cannot grow this without bound.
    completed: BTreeMap<SlotKey, u8>,
    completed_order: VecDeque<SlotKey>,
    limits: ReassemblerLimits,
    total_bytes: usize,
    epoch: u64,
    refused_blocks: u64,
    evicted_slots: u64,
    refused_modules: u64,
    refusal: Option<Damage>,
}

impl ModuleReassembler {
    /// New reassembler bounded by `limits`.
    #[must_use]
    pub fn new(limits: ReassemblerLimits) -> Self {
        Self {
            slots: BTreeMap::new(),
            completed: BTreeMap::new(),
            completed_order: VecDeque::new(),
            limits,
            total_bytes: 0,
            epoch: 0,
            refused_blocks: 0,
            evicted_slots: 0,
            refused_modules: 0,
            refusal: None,
        }
    }

    fn refuse_module(&mut self, kind: DamageKind, what: &'static str) {
        self.refused_modules += 1;
        self.refusal =
            Some(Damage::new(kind, Severity::Degraded, what).with_ordinal(self.refused_modules));
    }

    fn evict_idle(&mut self) {
        let epoch = self.epoch;
        let max_idle = self.limits.max_idle;
        let mut freed = 0usize;
        let mut evicted = 0u64;
        self.slots.retain(|_, slot| {
            let stale = epoch - slot.touched > max_idle;
            if stale {
                freed += slot.held + SLOT_OVERHEAD;
                evicted += 1;
            }
            !stale
        });
        self.total_bytes -= freed;
        self.evicted_slots += evicted;
    }

    /// Register the modules announced by a DII. Skipped: `moduleSize == 0`
    /// (nothing to reassemble), modules over the per-module cap,
    /// `blockSize == 0`, and modules that would take the slot count past
    /// `max_slots` or whose bookkeeping would exceed the byte budget.
    /// Re-announcement of an in-progress (same-version) module is a no-op; a
    /// new version replaces the old slot (freeing its budget first).
    pub fn note_dii(&mut self, dii: &Dii<'_>) {
        self.epoch += 1;
        self.evict_idle();
        for m in &dii.modules {
            if m.module_size == 0 || dii.block_size == 0 {
                self.refuse_module(
                    DamageKind::MetadataSkipped,
                    "carousel module announced with a zero size or block size",
                );
                continue;
            }
            if m.module_size > self.limits.max_module_size {
                self.refuse_module(
                    DamageKind::LimitReached,
                    "carousel module over the module size limit",
                );
                continue;
            }
            if (m.module_size as usize).div_ceil(dii.block_size as usize) > MAX_MODULE_BLOCKS {
                self.refuse_module(
                    DamageKind::MetadataSkipped,
                    "carousel module with more blocks than blockNumber can number",
                );
                continue;
            }
            let key: SlotKey = (dii.download_id, m.module_id);
            if self.completed.get(&key) == Some(&m.module_version) {
                continue;
            }
            if self.completed.remove(&key).is_some() {
                self.completed_order.retain(|k| *k != key);
            }
            let size = m.module_size as usize;
            let block_size = dii.block_size as usize;
            if let Some(existing) = self.slots.get_mut(&key) {
                let same_geometry =
                    existing.module_size == size && existing.block_size == block_size;
                if existing.module_version == m.module_version && same_geometry {
                    existing.touched = self.epoch;
                    continue;
                }
                let s = self.slots.remove(&key).expect("just found");
                self.total_bytes -= s.held + SLOT_OVERHEAD;
            }
            if self.total_bytes + SLOT_OVERHEAD > self.limits.max_total_bytes
                || self.slots.len() >= self.limits.max_slots
            {
                self.refuse_module(
                    DamageKind::LimitReached,
                    "carousel module past the slot or byte limit",
                );
                continue;
            }
            self.total_bytes += SLOT_OVERHEAD;
            self.slots.insert(
                key,
                Slot {
                    module_version: m.module_version,
                    block_size,
                    module_size: size,
                    blocks: BTreeMap::new(),
                    n_blocks: size.div_ceil(block_size).max(1),
                    held: 0,
                    touched: self.epoch,
                },
            );
        }
    }

    /// Feed one DDB. Returns the completed [`Module`] when this block was the
    /// last missing piece. Blocks for unknown (downloadId, moduleId, version)
    /// triples, out-of-range block numbers, repeats, and blocks whose length
    /// disagrees with the DII geometry are ignored; a block the byte budget
    /// cannot hold is refused and counted.
    pub fn feed_ddb(&mut self, ddb: &DownloadDataBlock<'_>) -> Option<Module> {
        self.epoch += 1;
        let key: SlotKey = (ddb.download_id, ddb.module_id);
        let slot = self.slots.get(&key)?;
        let n = ddb.block_number as usize;
        if slot.module_version != ddb.module_version
            || n >= slot.n_blocks
            || slot.blocks.contains_key(&ddb.block_number)
        {
            return None;
        }
        let expected = (slot.module_size - n * slot.block_size).min(slot.block_size);
        if ddb.block_data.len() != expected {
            return None;
        }
        let cost = expected + BLOCK_OVERHEAD;
        if self.total_bytes + cost > self.limits.max_total_bytes {
            self.slots.get_mut(&key)?.touched = self.epoch;
            self.evict_idle();
            if !self.slots.contains_key(&key)
                || self.total_bytes + cost > self.limits.max_total_bytes
            {
                self.refused_blocks += 1;
                return None;
            }
        }
        let slot = self.slots.get_mut(&key)?;
        slot.touched = self.epoch;
        slot.blocks
            .insert(ddb.block_number, Box::from(ddb.block_data));
        slot.held += cost;
        self.total_bytes += cost;
        if slot.blocks.len() < slot.n_blocks {
            return None;
        }
        let slot = self.slots.remove(&key).expect("slot exists");
        self.total_bytes -= slot.held + SLOT_OVERHEAD;
        self.record_completed(key, slot.module_version);
        let mut data = Vec::with_capacity(slot.module_size);
        for block in slot.blocks.values() {
            data.extend_from_slice(block);
        }
        Some(Module {
            key: ModuleKey {
                download_id: ddb.download_id,
                module_id: ddb.module_id,
                module_version: slot.module_version,
            },
            data,
        })
    }

    /// Record that `key` has been reassembled and emitted at `version`, so a
    /// later DII repeat of the same version does not recreate the slot
    /// (r02-W6). Bounded FIFO alongside `slots`: evicting the oldest record
    /// when full only risks one redundant re-collection of that module on
    /// its next DII repeat, never incorrect data.
    fn record_completed(&mut self, key: SlotKey, version: u8) {
        let known = self.completed.contains_key(&key);
        if !known
            && self.completed.len() >= self.limits.max_slots
            && let Some(oldest) = self.completed_order.pop_front()
        {
            self.completed.remove(&oldest);
        }
        self.completed.insert(key, version);
        if !known {
            self.completed_order.push_back(key);
        }
    }

    /// Drop all in-progress slots and completed-version records.
    pub fn clear(&mut self) {
        self.slots.clear();
        self.completed.clear();
        self.completed_order.clear();
        self.total_bytes = 0;
    }

    /// Retain only slots and completed-version records for module keys
    /// (`download_id`, `module_id`) accepted by `keep`.
    ///
    /// The explicit pruning hook for a module withdrawn from the carousel
    /// (r02-W6). A caller that re-derives the announced set from each DII
    /// (e.g. `note_dii`'s own `dii.modules`) can call this once per DII cycle
    /// to drop anything no longer listed.
    pub fn retain<F>(&mut self, mut keep: F)
    where
        F: FnMut(u32, u16) -> bool,
    {
        let mut freed = 0usize;
        self.slots.retain(|&(download_id, module_id), slot| {
            let keep = keep(download_id, module_id);
            if !keep {
                freed += slot.held + SLOT_OVERHEAD;
            }
            keep
        });
        self.total_bytes -= freed;
        self.completed
            .retain(|&(download_id, module_id), _| keep(download_id, module_id));
        let completed = &self.completed;
        self.completed_order
            .retain(|key| completed.contains_key(key));
    }

    /// Number of modules currently being collected.
    #[must_use]
    pub fn pending(&self) -> usize {
        self.slots.len()
    }

    /// Bytes currently held by in-progress modules (received block payloads
    /// and the bookkeeping charged for them) — the quantity compared with
    /// `max_total_bytes`.
    #[must_use]
    pub fn pending_bytes(&self) -> usize {
        self.total_bytes
    }

    /// Blocks refused because the byte budget could not hold them.
    #[must_use]
    pub fn refused_blocks(&self) -> u64 {
        self.refused_blocks
    }

    /// Announced modules a DII named that were refused: a zero size, a size
    /// over `max_module_size`, more blocks than `blockNumber` can number, or
    /// no slot or byte budget left.
    #[must_use]
    pub fn refused_modules(&self) -> u64 {
        self.refused_modules
    }

    /// The report of modules refused since the last call, its ordinal the
    /// running [`Self::refused_modules`]; `None` when none was refused.
    pub fn take_damage(&mut self) -> Option<Damage> {
        self.refusal.take()
    }

    /// Slots evicted for being idle longer than `max_idle`.
    #[must_use]
    pub fn evicted_slots(&self) -> u64 {
        self.evicted_slots
    }
}

#[cfg(test)]
mod tests {
    use super::super::messages::DiiModule;
    use super::*;
    use crate::compatibility::CompatibilityDescriptor;
    use alloc::vec;
    use alloc::vec::Vec;

    fn roomy() -> ReassemblerLimits {
        ReassemblerLimits {
            max_module_size: u32::MAX,
            max_total_bytes: usize::MAX,
            max_slots: usize::MAX,
            max_idle: u64::MAX,
        }
    }

    #[test]
    fn a_module_with_more_blocks_than_a_block_number_can_name_is_refused_and_reported() {
        let mut r = ModuleReassembler::new(roomy());
        let too_many = (MAX_MODULE_BLOCKS as u32 + 1) * 4;
        r.note_dii(&dii(1, 4, vec![module(1, too_many, 0)]));
        assert_eq!(r.pending_bytes(), 0, "no slot was opened");
        assert_eq!(r.refused_modules(), 1);
        let report = r.take_damage().expect("the refusal is reported");
        assert_eq!(report.location().ordinal(), Some(1));
        assert!(r.take_damage().is_none(), "taken once");
        let exactly = MAX_MODULE_BLOCKS as u32 * 4;
        r.note_dii(&dii(1, 4, vec![module(2, exactly, 0)]));
        assert_eq!(r.refused_modules(), 1, "65536 blocks is the largest module");
        assert!(r.pending_bytes() > 0, "and it gets a slot");
    }

    fn dii(download_id: u32, block_size: u16, modules: Vec<DiiModule<'static>>) -> Dii<'static> {
        Dii {
            transaction_id: 0x8000_0002,
            adaptation: &[],
            download_id,
            block_size,
            window_size: 0,
            ack_period: 0,
            t_c_download_window: 0,
            t_c_download_scenario: 0,
            compatibility_descriptor: CompatibilityDescriptor {
                empty_count_present: false,
                descriptors: vec![],
            },
            modules,
            private_data: &[],
        }
    }

    fn module(module_id: u16, module_size: u32, module_version: u8) -> DiiModule<'static> {
        DiiModule {
            module_id,
            module_size,
            module_version,
            module_info: &[],
        }
    }

    fn ddb(
        download_id: u32,
        module_id: u16,
        module_version: u8,
        block_number: u16,
        block_data: &[u8],
    ) -> DownloadDataBlock<'_> {
        DownloadDataBlock {
            download_id,
            adaptation: &[],
            module_id,
            module_version,
            block_number,
            block_data,
        }
    }

    #[test]
    fn two_block_module_completes() {
        let mut r = ModuleReassembler::new(roomy());
        r.note_dii(&dii(1, 4, vec![module(7, 6, 0)]));
        assert!(r.feed_ddb(&ddb(1, 7, 0, 0, &[1, 2, 3, 4])).is_none());
        let m = r.feed_ddb(&ddb(1, 7, 0, 1, &[5, 6])).expect("complete");
        assert_eq!(m.key.module_id, 7);
        assert_eq!(m.data, vec![1, 2, 3, 4, 5, 6]);
        assert_eq!(r.pending(), 0);
    }

    #[test]
    fn out_of_order_blocks_complete() {
        let mut r = ModuleReassembler::new(roomy());
        r.note_dii(&dii(1, 2, vec![module(1, 4, 0)]));
        assert!(r.feed_ddb(&ddb(1, 1, 0, 1, &[3, 4])).is_none());
        let m = r.feed_ddb(&ddb(1, 1, 0, 0, &[1, 2])).expect("complete");
        assert_eq!(m.data, vec![1, 2, 3, 4]);
    }

    #[test]
    fn ddb_before_dii_is_ignored() {
        let mut r = ModuleReassembler::new(roomy());
        assert!(r.feed_ddb(&ddb(1, 1, 0, 0, &[1, 2])).is_none());
        // After the DII arrives, the carousel repeat completes it.
        r.note_dii(&dii(1, 2, vec![module(1, 2, 0)]));
        assert!(r.feed_ddb(&ddb(1, 1, 0, 0, &[1, 2])).is_some());
    }

    #[test]
    fn version_mismatch_ignored_and_new_version_restarts() {
        let mut r = ModuleReassembler::new(roomy());
        r.note_dii(&dii(1, 2, vec![module(1, 4, 0)]));
        assert!(r.feed_ddb(&ddb(1, 1, 0, 0, &[1, 2])).is_none());
        // DDB with a different version is not accepted into the v0 slot.
        assert!(r.feed_ddb(&ddb(1, 1, 3, 1, &[9, 9])).is_none());
        // A DII announcing v3 replaces the v0 slot entirely.
        r.note_dii(&dii(1, 2, vec![module(1, 4, 3)]));
        assert_eq!(r.pending(), 1);
        assert!(r.feed_ddb(&ddb(1, 1, 3, 0, &[5, 6])).is_none());
        let m = r.feed_ddb(&ddb(1, 1, 3, 1, &[7, 8])).expect("complete");
        assert_eq!(m.key.module_version, 3);
        assert_eq!(m.data, vec![5, 6, 7, 8]);
    }

    #[test]
    fn repeated_dii_keeps_progress() {
        let mut r = ModuleReassembler::new(roomy());
        let d = dii(1, 2, vec![module(1, 4, 0)]);
        r.note_dii(&d);
        assert!(r.feed_ddb(&ddb(1, 1, 0, 0, &[1, 2])).is_none());
        r.note_dii(&d); // carousel repeat
        let m = r.feed_ddb(&ddb(1, 1, 0, 1, &[3, 4])).expect("complete");
        assert_eq!(m.data, vec![1, 2, 3, 4]);
    }

    /// Regression for r02-W6: once a module has been reassembled and
    /// emitted, the next DII repeat with the SAME `module_version` must not
    /// recreate the slot and reassemble + re-emit the same module again.
    #[test]
    fn completed_module_is_not_re_emitted_on_dii_repeat() {
        let mut r = ModuleReassembler::new(roomy());
        let d = dii(1, 2, vec![module(1, 4, 0)]);
        r.note_dii(&d);
        assert!(r.feed_ddb(&ddb(1, 1, 0, 0, &[1, 2])).is_none());
        let m = r.feed_ddb(&ddb(1, 1, 0, 1, &[3, 4])).expect("complete");
        assert_eq!(m.data, vec![1, 2, 3, 4]);
        assert_eq!(r.pending(), 0);

        // Carousel repeat: same DII, same DDBs going round again.
        r.note_dii(&d);
        assert_eq!(
            r.pending(),
            0,
            "a same-version DII repeat must not recreate a completed module's slot"
        );
        assert!(
            r.feed_ddb(&ddb(1, 1, 0, 0, &[1, 2])).is_none(),
            "a completed module's DDB repeats must not be re-collected"
        );
        assert!(r.feed_ddb(&ddb(1, 1, 0, 1, &[3, 4])).is_none());

        // A genuine version bump restarts collection and re-emits.
        r.note_dii(&dii(1, 2, vec![module(1, 4, 1)]));
        assert_eq!(r.pending(), 1);
        assert!(r.feed_ddb(&ddb(1, 1, 1, 0, &[9, 9])).is_none());
        let m2 = r.feed_ddb(&ddb(1, 1, 1, 1, &[8, 8])).expect("complete");
        assert_eq!(m2.data, vec![9, 9, 8, 8]);
        assert_eq!(m2.key.module_version, 1);
    }

    /// Regression for r02-W6: `retain` prunes both in-progress slots and
    /// completed-version records for a module no longer announced.
    #[test]
    fn retain_drops_slots_and_completed_records_for_withdrawn_modules() {
        let mut r = ModuleReassembler::new(roomy());
        r.note_dii(&dii(1, 2, vec![module(1, 4, 0), module(2, 2, 0)]));
        let m = r.feed_ddb(&ddb(1, 1, 0, 0, &[1, 2]));
        assert!(m.is_none());
        let m = r
            .feed_ddb(&ddb(1, 1, 0, 1, &[3, 4]))
            .expect("module 1 complete");
        assert_eq!(m.data, vec![1, 2, 3, 4]);
        assert_eq!(r.pending(), 1); // module 2 still in progress

        // Module 2 is withdrawn from the carousel; keep only module 1.
        r.retain(|_, module_id| module_id == 1);
        assert_eq!(
            r.pending(),
            0,
            "module 2's in-progress slot must be dropped"
        );
        assert_eq!(r.pending_bytes(), 0);

        // Module 1's completed-version record survives the retain, so a
        // same-version DII repeat still does not re-collect it.
        r.note_dii(&dii(1, 2, vec![module(1, 4, 0)]));
        assert_eq!(r.pending(), 0);
    }

    #[test]
    fn duplicate_and_out_of_range_blocks_ignored() {
        let mut r = ModuleReassembler::new(roomy());
        r.note_dii(&dii(1, 2, vec![module(1, 4, 0)]));
        assert!(r.feed_ddb(&ddb(1, 1, 0, 0, &[1, 2])).is_none());
        assert!(r.feed_ddb(&ddb(1, 1, 0, 0, &[1, 2])).is_none()); // dup
        assert!(r.feed_ddb(&ddb(1, 1, 0, 9, &[9, 9])).is_none()); // range
        assert_eq!(r.pending(), 1);
    }

    #[test]
    fn wrong_block_length_ignored() {
        let mut r = ModuleReassembler::new(roomy());
        r.note_dii(&dii(1, 4, vec![module(1, 6, 0)]));
        // Block 0 must be exactly blockSize (4); block 1 exactly 2.
        assert!(r.feed_ddb(&ddb(1, 1, 0, 0, &[1, 2, 3])).is_none());
        assert!(r.feed_ddb(&ddb(1, 1, 0, 1, &[5, 6, 7])).is_none());
        assert_eq!(r.pending(), 1);
        assert!(r.feed_ddb(&ddb(1, 1, 0, 0, &[1, 2, 3, 4])).is_none());
        assert!(r.feed_ddb(&ddb(1, 1, 0, 1, &[5, 6])).is_some());
    }

    #[test]
    fn oversize_module_skipped() {
        let mut r = ModuleReassembler::new(ReassemblerLimits {
            max_module_size: 8,
            ..roomy()
        });
        r.note_dii(&dii(1, 4, vec![module(1, 9, 0), module(2, 8, 0)]));
        assert_eq!(r.pending(), 1); // only module 2 within the cap
    }

    #[test]
    fn zero_block_size_skipped() {
        let mut r = ModuleReassembler::new(roomy());
        r.note_dii(&dii(1, 0, vec![module(1, 4, 0)]));
        assert_eq!(r.pending(), 0);
    }

    /// `moduleSize == 0` announcements are rejected: a module with no data has
    /// nothing to reassemble, and zero-size slots cost zero budget — a hostile
    /// carousel rotating ids could otherwise grow the slot map without bound.
    #[test]
    fn zero_size_module_announcement_ignored() {
        let mut r = ModuleReassembler::new(roomy());
        r.note_dii(&dii(1, 4, vec![module(1, 0, 0)]));
        assert_eq!(r.pending(), 0);
        assert!(r.feed_ddb(&ddb(1, 1, 0, 0, &[])).is_none());
    }

    /// The slot-count cap bounds the map itself: data bytes alone don't model
    /// the per-slot map/bitset overhead, so many distinct small-module
    /// announcements must also be bounded. Completing a module frees its slot
    /// for later announcements.
    #[test]
    fn slot_count_capped() {
        let mut r = ModuleReassembler::new(ReassemblerLimits {
            max_slots: 3,
            ..roomy()
        });
        let modules: Vec<_> = (0..5).map(|i| module(i, 1, 0)).collect();
        r.note_dii(&dii(1, 4, modules));
        assert_eq!(r.pending(), 3); // first three announcements; rest skipped
        // Completing one frees a slot...
        assert!(r.feed_ddb(&ddb(1, 0, 0, 0, &[0xAA])).is_some());
        assert_eq!(r.pending(), 2);
        // ...so a re-announcement of a skipped module now fits.
        r.note_dii(&dii(1, 4, vec![module(4, 1, 0)]));
        assert_eq!(r.pending(), 3);
    }

    /// The dup-guard still holds at single-byte granularity.
    #[test]
    fn block_size_one_collects_single_byte_blocks() {
        let mut r = ModuleReassembler::new(roomy());
        r.note_dii(&dii(1, 1, vec![module(1, 130, 0)]));
        for i in 0..129u16 {
            assert!(r.feed_ddb(&ddb(1, 1, 0, i, &[i as u8])).is_none());
            // duplicate of the same block is ignored
            assert!(r.feed_ddb(&ddb(1, 1, 0, i, &[i as u8])).is_none());
        }
        let m = r.feed_ddb(&ddb(1, 1, 0, 129, &[0x81])).expect("complete");
        assert_eq!(m.data.len(), 130);
        assert_eq!(m.data[129], 0x81);
    }

    #[test]
    fn completed_records_stay_bounded_across_module_version_cycles() {
        let mut r = ModuleReassembler::new(roomy());
        for v in 0..=255u8 {
            r.note_dii(&dii(1, 2, vec![module(1, 2, v)]));
            assert!(r.feed_ddb(&ddb(1, 1, v, 0, &[1, 2])).is_some());
        }
        assert_eq!(r.completed.len(), 1);
        assert_eq!(r.completed_order.len(), r.completed.len());
    }

    #[test]
    fn a_dii_repeat_with_changed_geometry_replaces_the_slot() {
        let mut r = ModuleReassembler::new(roomy());
        r.note_dii(&dii(1, 2, vec![module(1, 4, 0)]));
        r.note_dii(&dii(1, 3, vec![module(1, 6, 0)]));
        assert!(r.feed_ddb(&ddb(1, 1, 0, 0, &[1, 2, 3])).is_none());
        let done = r
            .feed_ddb(&ddb(1, 1, 0, 1, &[4, 5, 6]))
            .expect("module completes under the re-announced geometry");
        assert_eq!(done.data, [1, 2, 3, 4, 5, 6]);
    }

    /// Geometry is the pair (`module_size`, `block_size`): matching only one
    /// of the two still means the old slot cannot accept the new DDBs.
    #[test]
    fn a_dii_repeat_with_only_a_block_size_change_replaces_the_slot() {
        let mut r = ModuleReassembler::new(roomy());
        r.note_dii(&dii(1, 2, vec![module(1, 4, 0)]));
        r.note_dii(&dii(1, 4, vec![module(1, 4, 0)]));
        let done = r
            .feed_ddb(&ddb(1, 1, 0, 0, &[1, 2, 3, 4]))
            .expect("the re-announced 4-byte block geometry completes in one block");
        assert_eq!(done.data, [1, 2, 3, 4]);
    }

    /// The completed-version FIFO is bounded by `max_slots` independently of
    /// the in-progress slot map: completing a third distinct module evicts
    /// the oldest record, so its next DII repeat re-collects it while the two
    /// most recent records keep suppressing repeats.
    #[test]
    fn completed_records_are_capped_at_max_slots() {
        let mut r = ModuleReassembler::new(ReassemblerLimits {
            max_slots: 2,
            ..roomy()
        });
        for module_id in 0..3u16 {
            r.note_dii(&dii(1, 1, vec![module(module_id, 1, 0)]));
            assert!(
                r.feed_ddb(&ddb(1, module_id, 0, 0, &[module_id as u8]))
                    .is_some(),
                "module {module_id} completes"
            );
        }
        assert_eq!(r.completed.len(), 2);

        r.note_dii(&dii(1, 1, vec![module(0, 1, 0)]));
        assert_eq!(r.pending(), 1, "the evicted oldest module re-collects");
        r.note_dii(&dii(1, 1, vec![module(1, 1, 0)]));
        r.note_dii(&dii(1, 1, vec![module(2, 1, 0)]));
        assert_eq!(r.pending(), 1, "retained records still suppress repeats");
    }

    #[test]
    fn clear_drops_slots_records_and_budget() {
        let mut r = ModuleReassembler::new(roomy());
        r.note_dii(&dii(1, 2, vec![module(1, 4, 0), module(2, 4, 0)]));
        assert!(r.feed_ddb(&ddb(1, 1, 0, 0, &[1, 2])).is_none());
        assert!(r.feed_ddb(&ddb(1, 1, 0, 1, &[3, 4])).is_some());
        assert_eq!(r.pending(), 1);
        assert_eq!(r.pending_bytes(), SLOT_OVERHEAD);

        r.clear();
        assert_eq!(r.pending(), 0);
        assert_eq!(r.pending_bytes(), 0);

        r.note_dii(&dii(1, 2, vec![module(1, 4, 0)]));
        assert_eq!(
            r.pending(),
            1,
            "clear also dropped the completed-version record"
        );
        assert_eq!(r.pending_bytes(), SLOT_OVERHEAD);
    }

    #[test]
    fn a_huge_announcement_costs_nothing_until_blocks_arrive() {
        let mut r = ModuleReassembler::new(ReassemblerLimits {
            max_module_size: 256 * 1024 * 1024,
            ..roomy()
        });
        let before = r.pending_bytes();
        r.note_dii(&dii(1, 4096, vec![module(1, 256 * 1024 * 1024, 0)]));
        assert_eq!(r.pending(), 1);
        assert_eq!(r.pending_bytes() - before, SLOT_OVERHEAD);
        assert!(r.feed_ddb(&ddb(1, 1, 0, 7, &[0; 4096])).is_none());
        assert_eq!(
            r.pending_bytes() - before,
            SLOT_OVERHEAD + 4096 + BLOCK_OVERHEAD,
            "memory follows the blocks received"
        );
    }

    #[test]
    fn the_byte_budget_refuses_blocks_it_cannot_hold_and_counts_them() {
        let budget = SLOT_OVERHEAD + 2 * (4 + BLOCK_OVERHEAD);
        let mut r = ModuleReassembler::new(ReassemblerLimits {
            max_total_bytes: budget,
            ..roomy()
        });
        r.note_dii(&dii(1, 4, vec![module(1, 16, 0)]));
        assert!(r.feed_ddb(&ddb(1, 1, 0, 0, &[0; 4])).is_none());
        assert!(r.feed_ddb(&ddb(1, 1, 0, 1, &[0; 4])).is_none());
        assert_eq!(r.pending_bytes(), budget);
        assert!(r.feed_ddb(&ddb(1, 1, 0, 2, &[0; 4])).is_none());
        assert_eq!(r.refused_blocks(), 1);
        assert_eq!(r.pending_bytes(), budget);
    }

    #[test]
    fn a_stale_partial_module_is_evicted_and_frees_its_budget() {
        let mut r = ModuleReassembler::new(ReassemblerLimits {
            max_idle: 3,
            ..roomy()
        });
        r.note_dii(&dii(1, 4, vec![module(1, 16, 0)]));
        assert!(r.feed_ddb(&ddb(1, 1, 0, 0, &[0; 4])).is_none());
        assert_eq!(r.pending(), 1);
        for module_id in 2..8u16 {
            r.note_dii(&dii(2, 4, vec![module(module_id, 4, 0)]));
        }
        assert!(r.evicted_slots() >= 1);
        assert!(!r.slots.contains_key(&(1, 1)), "the stale module is gone");
        assert!(r.feed_ddb(&ddb(1, 1, 0, 1, &[0; 4])).is_none());
        assert!(!r.slots.contains_key(&(1, 1)), "and takes no more blocks");
        assert_eq!(r.pending_bytes(), r.pending() * SLOT_OVERHEAD);
    }

    /// Rotating-key amplification: a second module's blocks are refused once
    /// the aggregate budget is full, and completing the first frees its
    /// budget so the repeat then fits.
    #[test]
    fn aggregate_budget_bounds_total_memory_and_completion_frees_it() {
        let block = 4 + BLOCK_OVERHEAD;
        let budget = 2 * SLOT_OVERHEAD + 2 * block;
        let mut r = ModuleReassembler::new(ReassemblerLimits {
            max_total_bytes: budget,
            ..roomy()
        });
        r.note_dii(&dii(1, 4, vec![module(1, 8, 0)]));
        r.note_dii(&dii(2, 4, vec![module(1, 8, 0)]));
        assert!(r.feed_ddb(&ddb(1, 1, 0, 0, &[0; 4])).is_none());
        assert!(r.feed_ddb(&ddb(2, 1, 0, 0, &[0; 4])).is_none());
        assert_eq!(r.pending_bytes(), budget, "the exact boundary is accepted");
        assert!(r.feed_ddb(&ddb(1, 1, 0, 1, &[0; 4])).is_none());
        assert_eq!(r.refused_blocks(), 1, "one block past the budget");
        assert_eq!(r.pending_bytes(), budget);
        r.retain(|download_id, _| download_id != 1);
        assert_eq!(r.pending_bytes(), SLOT_OVERHEAD + block);
        assert!(r.feed_ddb(&ddb(2, 1, 0, 1, &[0; 4])).is_some());
        assert_eq!(r.pending_bytes(), 0, "completion freed everything");
    }

    /// A version bump releases the old slot's blocks before the new slot is
    /// charged: the budget is replaced, not doubled.
    #[test]
    fn version_replacement_releases_the_old_slots_budget() {
        let mut r = ModuleReassembler::new(roomy());
        r.note_dii(&dii(1, 4, vec![module(1, 8, 0)]));
        assert!(r.feed_ddb(&ddb(1, 1, 0, 0, &[0; 4])).is_none());
        let held = r.pending_bytes();
        assert_eq!(held, SLOT_OVERHEAD + 4 + BLOCK_OVERHEAD);
        r.note_dii(&dii(1, 4, vec![module(1, 8, 1)]));
        assert_eq!(r.pending(), 1);
        assert_eq!(r.pending_bytes(), SLOT_OVERHEAD);
    }

    #[test]
    fn profile_presets_are_pinned() {
        let server = ReassemblerLimits::for_profile(broadcast_core::Profile::Server);
        assert_eq!(
            server,
            ReassemblerLimits {
                max_module_size: 16 << 20,
                max_total_bytes: 32 << 20,
                max_slots: 64,
                max_idle: 1024,
            }
        );
        let headend = ReassemblerLimits::for_profile(broadcast_core::Profile::Headend);
        assert_eq!(
            headend,
            ReassemblerLimits {
                max_module_size: 64 << 20,
                max_total_bytes: 128 << 20,
                max_slots: 256,
                max_idle: 4096,
            }
        );
        let embedded = ReassemblerLimits::for_profile(broadcast_core::Profile::Embedded);
        let device = ReassemblerLimits::for_profile(broadcast_core::Profile::Device);
        assert!(embedded.max_module_size <= device.max_module_size);
        assert!(device.max_module_size <= server.max_module_size);
        assert!(server.max_module_size <= headend.max_module_size);
        assert!(embedded.max_total_bytes <= device.max_total_bytes);
        assert!(device.max_total_bytes <= server.max_total_bytes);
        assert!(server.max_total_bytes <= headend.max_total_bytes);
        assert!(embedded.max_slots <= device.max_slots);
        assert!(device.max_slots <= server.max_slots);
        assert!(server.max_slots <= headend.max_slots);
        assert_eq!(headend.with_max_slots(1).max_slots, 1);
    }
}
