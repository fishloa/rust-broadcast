//! Shared box helper layer — ISO/IEC 14496-12:2026 §4.2, §8.5–§8.7.
//!
//! The flat-table parse/serialize helpers, the container child walker, the
//! typed-child ordering, and the opaque-box round-trip carrier reused by every
//! box module in this crate. Extracted from `init_segment` so a leaf box module
//! depends on this file rather than on the whole `moov` tree.

use crate::box_types::{
    BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, FULLBOX_EXTRA_SIZE, LARGESIZE_SIZE,
    SIZE_INDICATES_LARGESIZE,
};
use crate::error::{Error, Result};
use alloc::vec::Vec;
use broadcast_core::Serialize;
use broadcast_core::error::BufferTooShort;
use broadcast_core::len::{need_in, need_out};
use broadcast_core::wire::{Reader, U24_LEN, Writer};

/// Byte offset of a FullBox 24-bit `flags` field in a whole box.
pub const FULLBOX_FLAGS_WIRE_OFFSET: usize =
    BOX_HEADER_MIN_SIZE + crate::box_types::FULLBOX_FLAGS_OFFSET;
/// Width of a FullBox `version` field in bytes.
pub const FULLBOX_VERSION_LEN: usize = 1;
/// Width of a FullBox `flags` field in bytes.
pub const FULLBOX_FLAGS_WIDTH: usize = FULLBOX_EXTRA_SIZE - FULLBOX_VERSION_LEN;
/// Prefix length of a flat FullBox table: header + version/flags + count.
pub const FLAT_TABLE_HEADER_LEN: usize =
    BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + core::mem::size_of::<u32>();
/// Byte offset of a flat table's `version` field.
pub const FLAT_TABLE_VERSION_OFFSET: usize = BOX_HEADER_MIN_SIZE;
/// Byte offset of a flat table's `flags` field.
pub const FLAT_TABLE_FLAGS_OFFSET: usize = FULLBOX_FLAGS_WIRE_OFFSET;
/// Byte offset of a flat table's `entry_count` field.
pub const FLAT_TABLE_COUNT_OFFSET: usize = BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE;

/// Bound an untrusted wire entry `count` (the FullBox array-count fields of
/// ISO/IEC 14496-12:2026 §8.5.2.3, §8.6.1.2.3, §8.7.4.3, e.g.
/// `stsc`/`stsz`/`stco`/`co64`/`stss`/`stsd`/`dref`'s `entry_count`) against how many fixed-size `entry_len`-byte
/// records the bytes remaining after the count field could actually hold,
/// **before** it drives an allocation — the same discipline
/// [`crate::cenc::SampleEncryptionBox::parse_body`] applies against `senc`'s
/// `sample_count` (Common Encryption, de facto). Without this, a 16-byte `co64`
/// declaring `count = 0xFFFFFFFF` reaches `Vec::with_capacity` asking for
/// ~32 GB up front — a remote denial of service, since every one of these
/// boxes is untrusted wire data (audit finding #4).
///
/// The per-entry parse loops already re-check their own bounds each
/// iteration and stop (rather than reading past the buffer) once bytes run
/// out, so capping the count fed to `Vec::with_capacity` changes no
/// successful parse's resulting `entries` — only how large the up-front
/// allocation is allowed to be.
pub fn bounded_entry_count(remaining: usize, entry_len: usize, count: usize) -> usize {
    if entry_len == 0 {
        // Zero-width entries: the buffer length bounds nothing, so never size
        // an up-front allocation from the wire count (#1130). The `Vec` still
        // grows normally if the entries really are that many.
        return count.min(ZERO_WIDTH_PREALLOC);
    }
    count.min(remaining / entry_len)
}

/// Largest up-front allocation (in entries) for a table whose entries are zero
/// bytes wide; see [`bounded_entry_count`].
pub const ZERO_WIDTH_PREALLOC: usize = 1024;

/// Reject a declared `count` that the body cannot hold, before its loop runs.
///
/// Every table's parse loop used to `break` when bytes ran out, so a truncated
/// `stsc`/`stco`/`stss`/`stsz` parsed to *fewer* entries than its own
/// `entry_count` claimed while still returning `Ok` — the sample tables then
/// disagreed with each other and demux produced misaligned samples with no
/// signal at all (audit r05-W13, second bullet; the W17/W25 class on the
/// output side). A declared count is a promise about the box's own size
/// (ISO/IEC 14496-12:2026 §8.7.4.3: `entry_count` "gives the number of entries
/// in the following table"), so a body that cannot hold it is a malformed box,
/// not a short one.
pub fn check_entry_count(
    remaining: usize,
    entry_len: usize,
    count: usize,
    what: &'static str,
) -> Result<()> {
    if entry_len == 0 {
        return Ok(());
    }
    let needed = count.saturating_mul(entry_len);
    if needed > remaining {
        return Err(Error::BufferTooShort(BufferTooShort::new(
            remaining.saturating_add(needed),
            remaining,
            what,
        )));
    }
    Ok(())
}

/// Parse a flat FullBox table: return the version, flags and `count` entries, refusing a count longer than the body.
pub fn parse_flat_table<E>(
    bytes: &[u8],
    what: &'static str,
    count_field: &'static str,
    entry_len: usize,
    read: fn(&[u8]) -> E,
) -> Result<(u8, u32, Vec<E>)> {
    let compact = crate::box_types::compact_form(bytes)?;
    let bytes: &[u8] = &compact;
    if bytes.len() < FLAT_TABLE_HEADER_LEN {
        return Err(Error::BufferTooShort(BufferTooShort::new(
            FLAT_TABLE_HEADER_LEN,
            bytes.len(),
            what,
        )));
    }
    let flags = Reader::at(bytes, FLAT_TABLE_FLAGS_OFFSET).u24("u24 field")?;
    let count = Reader::at(bytes, FLAT_TABLE_COUNT_OFFSET).u32("u32 field")? as usize;
    let body = &bytes[FLAT_TABLE_HEADER_LEN..];
    check_entry_count(body.len(), entry_len, count, count_field)?;
    let mut entries = Vec::with_capacity(bounded_entry_count(body.len(), entry_len, count));
    entries.extend(body.chunks_exact(entry_len).take(count).map(read));
    Ok((bytes[FLAT_TABLE_VERSION_OFFSET], flags, entries))
}

/// The serialized length of a flat table with `entries` entries of `entry_len` bytes each.
pub fn flat_table_len(entries: usize, entry_len: usize) -> usize {
    crate::box_types::box_len(FLAT_TABLE_HEADER_LEN + entries * entry_len)
}

/// Serialize a flat FullBox table, checking the output buffer and entry count before writing.
pub fn serialize_flat_table<E>(
    buf: &mut [u8],
    fourcc: &[u8; BOX_TYPE_SIZE],
    (version, flags): (u8, u32),
    entries: &[E],
    entry_len: usize,
    mut write: impl FnMut(&E, &mut [u8]) -> Result<usize>,
) -> Result<usize> {
    let need = flat_table_len(entries.len(), entry_len);
    need_out(buf, need, "flat table box")?;
    let mut c = crate::box_types::write_full_box_header(buf, fourcc, need, version, flags, false)?;
    let entry_count = broadcast_core::len::fit_u32(entries.len(), "entry_count")?;
    buf[c..c + BOX_TYPE_SIZE].copy_from_slice(&entry_count.to_be_bytes());
    c += BOX_TYPE_SIZE;
    for entry in entries {
        c += write(entry, &mut buf[c..])?;
    }
    Ok(c)
}

/// The wire order of a container's children, recorded at parse time so the
/// serializer can reproduce it.
///
/// A container's typed fields have no order of their own, so serializing them
/// in declaration order silently *reorders* a file whose children were not
/// written that way — `moov` lost its `pssh` to after the `trak`s, and a
/// subtitle track's `sthd`/`nmhd` (which §7.3.4 places first in `minf`, and
/// which strict readers require there) ended up after `stbl` (audit r05-W12).
/// Every container built by this crate's own muxers writes the conventional
/// order, so the round-trip break showed up only on files other muxers wrote.
///
/// An empty `order` means "conventional order, once per populated typed
/// field" — the state a hand-built container is in; see
/// `resolve` (private)
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ChildOrder {
    /// One entry per child, in wire order.
    entries: Vec<[u8; BOX_TYPE_SIZE]>,
    /// `true` where the corresponding entry was stored in the container's
    /// `opaque` list rather than in a typed field.
    opaque: Vec<bool>,
}

impl ChildOrder {
    /// Record one typed child's four-CC, in wire order.
    pub fn push(&mut self, four_cc: [u8; BOX_TYPE_SIZE]) {
        self.entries.push(four_cc);
        self.opaque.push(false);
    }

    /// Record one opaque child's four-CC, in wire order.
    pub fn push_opaque(&mut self, four_cc: [u8; BOX_TYPE_SIZE]) {
        self.entries.push(four_cc);
        self.opaque.push(true);
    }

    /// Whether no wire order was recorded (a hand-built container).
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Append one opaque child's four-CC to the recorded order.
    ///
    /// A caller that pushes onto a container's `opaque` list must call this
    /// too, and in the same position, or the two fall out of step: the
    /// serializer pairs the Nth `None` slot of the resolved order with the
    /// Nth opaque child. (A container whose `order` is empty emits its typed
    /// children first and then its opaque ones, so a hand-built container
    /// needs only the `opaque` push.)
    pub fn append_opaque(&mut self, four_cc: [u8; BOX_TYPE_SIZE]) {
        self.push_opaque(four_cc);
    }

    /// Keep a parsed child typed or record it as opaque, in both cases in its
    /// wire position.
    pub fn keep_or_opaque<T>(
        &mut self,
        opaque: &mut Vec<OpaqueBox>,
        child: &crate::box_types::BoxItem<'_>,
        parsed: Option<T>,
    ) -> Option<T> {
        if parsed.is_some() {
            self.push(child.four_cc());
        } else {
            self.push_opaque(child.four_cc());
            opaque.push(opaque_child(child));
        }
        parsed
    }

    /// Resolve this order into the typed children to emit, in sequence, each
    /// named by its **position** in `typed_four_ccs`.
    ///
    /// `typed_four_ccs` lists the container's typed children in declaration
    /// order. Repeated four-CCs (`trak`) consume the typed entries in order; a
    /// four-CC with no remaining typed entry is an opaque child and resolves
    /// to `None`. Any typed child left over — one *added* to a parsed
    /// container, as `protect_init_segment` does when it rewrites a sample
    /// entry — is appended in declaration order, so a rewrite can never drop
    /// a child.
    pub fn resolve(&self, typed_four_ccs: &[&[u8; BOX_TYPE_SIZE]]) -> Vec<Option<usize>> {
        if self.entries.is_empty() {
            return (0..typed_four_ccs.len()).map(Some).collect();
        }
        let mut used = alloc::vec![false; typed_four_ccs.len()];
        let mut out: Vec<Option<usize>> = Vec::with_capacity(self.entries.len());
        for (i, four_cc) in self.entries.iter().enumerate() {
            if self.opaque.get(i).copied().unwrap_or(false) {
                out.push(None);
                continue;
            }
            // A *typed* wire entry whose typed child has since been removed
            // (as `progressive.rs` does when it drops `mvex`) emits nothing.
            let mut found = None;
            for (slot, cc) in typed_four_ccs.iter().enumerate() {
                if !used[slot] && four_cc == *cc {
                    found = Some(slot);
                    break;
                }
            }
            if let Some(slot) = found {
                used[slot] = true;
                out.push(Some(slot));
            }
        }
        for (slot, _) in typed_four_ccs.iter().enumerate() {
            if !used[slot] {
                out.push(Some(slot));
            }
        }
        out
    }
}

/// Serialize a container's children in wire order: `typed` maps a child slot
/// to its bytes, `opaque` supplies the children the container does not model.
///
/// Shared by every container in this module so the "typed field or opaque
/// blob, at the position the file had it" walk exists once.
fn serialize_children<E: From<Error>>(
    order: &[Option<usize>],
    typed: &[Vec<u8>],
    opaque: &[OpaqueBox],
    buf: &mut [u8],
    c: &mut usize,
) -> core::result::Result<(), E> {
    let mut opaque_index = 0usize;
    for (i, slot) in order.iter().enumerate() {
        // A `size == 0` opaque child may only use that form when nothing
        // follows it in the container (§4.2: "extends to the end of the
        // enclosing container"); otherwise it would swallow the sibling after
        // it — which is exactly what happens when `protect_init_segment`
        // appends a `pssh` after a parsed size-0 child (audit item 2).
        let is_last = i + 1 == order.len();
        match slot {
            Some(index) => match typed.get(*index) {
                Some(bytes) => {
                    buf[*c..*c + bytes.len()].copy_from_slice(bytes);
                    *c += bytes.len();
                }
                None => {
                    return Err(E::from(Error::InvalidInput(
                        "container child order names a typed child that is not present",
                    )));
                }
            },
            None => match opaque.get(opaque_index) {
                Some(o) => {
                    *c += o
                        .serialize_child_into(&mut buf[*c..], is_last)
                        .map_err(E::from)?
                }
                None => {
                    return Err(E::from(Error::InvalidInput(
                        "container child order names an opaque child that is not present",
                    )));
                }
            },
        }
        if slot.is_none() {
            opaque_index += 1;
        }
    }
    Ok(())
}

/// Serialize every typed child of a container to its own box bytes, in
/// declaration order, so [`serialize_children`] can place each at the wire
/// position [`ChildOrder::resolve`] chose for it.
fn typed_child_bytes<E>(
    children: &[&dyn SerializeBox<Error = E>],
) -> core::result::Result<Vec<Vec<u8>>, E> {
    children.iter().map(|b| b.serialize_box()).collect()
}

/// Serialize a container box: header, then its children in wire order.
///
/// Generic over the child serializer's error `E` so a container whose typed
/// children still live in a crate above this one (their `Serialize` impl uses
/// that crate's error) can use the same walk: `E: From<Error>` is the only
/// requirement, and the crate that owns the children supplies its own error.
pub(crate) fn serialize_container<E: From<Error>>(
    fourcc: &[u8; BOX_TYPE_SIZE],
    need: usize,
    order: &[Option<usize>],
    typed_children: &[&dyn SerializeBox<Error = E>],
    opaque: &[OpaqueBox],
    buf: &mut [u8],
) -> core::result::Result<usize, E> {
    need_out(buf, need, "box")
        .map_err(Error::from)
        .map_err(E::from)?;
    let mut c = crate::box_types::write_box_header(buf, fourcc, need).map_err(E::from)?;
    let typed = typed_child_bytes(typed_children)?;
    serialize_children(order, &typed, opaque, buf, &mut c)?;
    if c != need {
        return Err(E::from(Error::InvalidInput(
            "container child order does not account for the whole box",
        )));
    }
    Ok(c)
}

/// A typed child of one of this module's containers, which the shared child
/// walker serializes positionally.
pub(crate) trait SerializeBox {
    /// The child's own error type (the `Serialize` impl it wraps).
    type Error;

    /// This child's own box bytes (header + body).
    fn serialize_box(&self) -> core::result::Result<Vec<u8>, Self::Error>;

    /// The length [`SerializeBox::serialize_box`] will produce.
    fn box_len(&self) -> usize;
}

impl<T: Serialize> SerializeBox for T {
    type Error = <T as Serialize>::Error;

    fn serialize_box(&self) -> core::result::Result<Vec<u8>, Self::Error> {
        self.try_to_bytes()
    }

    fn box_len(&self) -> usize {
        self.serialized_len()
    }
}

/// A sample entry's child region captured for a byte-exact rewrite: every
/// complete child box in the compact, `largesize` or `size == 0` form, plus
/// the tail a walk could not represent (ISO/IEC 14496-12:2026 §4.2).
///
/// A child whose declared size runs past the region is *not* shortened and
/// re-emitted: its bytes go into `trailing` verbatim, so a parse -> serialize
/// trip never rewrites a wire length the entry did not state.
pub(crate) struct CapturedChildren {
    boxes: Vec<OpaqueBox>,
    trailing: Vec<u8>,
}

impl CapturedChildren {
    /// Take the child boxes apart from the trailing bytes.
    pub(crate) fn into_parts(self) -> (Vec<OpaqueBox>, Vec<u8>) {
        (self.boxes, self.trailing)
    }
}

/// A box a tolerant walk kept as raw bytes, or one whose typed parse carried
/// bytes its declared fields do not describe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Note {
    /// The typed parse failed; the box is carried opaque, in its own position.
    Unrepresentable {
        box_type: [u8; BOX_TYPE_SIZE],
        offset: u64,
        reason: crate::error::OpaqueReason,
    },
    /// A header the walk needs was absent; a default was synthesized for it.
    Missing {
        box_type: [u8; BOX_TYPE_SIZE],
        offset: u64,
    },
    /// The typed parse succeeded and kept bytes past its last declared field.
    Trailing {
        box_type: [u8; BOX_TYPE_SIZE],
        offset: u64,
        carried: usize,
    },
    /// Children past the caller's box budget were skipped, not typed or kept.
    OverCap {
        box_type: [u8; BOX_TYPE_SIZE],
        offset: u64,
        skipped: u64,
    },
}

/// The sink a tolerant box walk reports into, anchored at the container the
/// walk started from so every note names an absolute file offset.
pub(crate) struct Notes<'a> {
    anchor: usize,
    anchor_len: usize,
    base: u64,
    degrade: bool,
    out: &'a mut Vec<Note>,
}

impl<'a> Notes<'a> {
    /// A sink for `anchor`, which sits at absolute offset `base` in the file.
    /// `degrade` says whether a failed typed parse is kept opaque (`true`) or
    /// is still the error it was (`false`).
    pub(crate) fn new(anchor: &[u8], base: u64, degrade: bool, out: &'a mut Vec<Note>) -> Self {
        Self {
            anchor: anchor.as_ptr() as usize,
            anchor_len: anchor.len(),
            base,
            degrade,
            out,
        }
    }

    /// Whether a failed typed parse is kept opaque rather than returned.
    pub(crate) fn degrades(&self) -> bool {
        self.degrade
    }

    /// A sink for `anchor` at `base`, sharing this sink's report list and
    /// degrade policy.
    pub(crate) fn anchored(&mut self, anchor: &[u8], base: u64) -> Notes<'_> {
        Notes {
            anchor: anchor.as_ptr() as usize,
            anchor_len: anchor.len(),
            base,
            degrade: self.degrade,
            out: self.out,
        }
    }

    /// `slice`'s absolute offset, when it lies inside the anchor.
    pub(crate) fn offset_of(&self, slice: &[u8]) -> u64 {
        let start = slice.as_ptr() as usize;
        match start.checked_sub(self.anchor) {
            Some(delta) if delta <= self.anchor_len => self
                .base
                .saturating_add(u64::try_from(delta).unwrap_or(u64::MAX)),
            _ => self.base,
        }
    }

    /// Report a child the typed parse refused and the walk kept opaque.
    pub(crate) fn unrepresentable(&mut self, bytes: &[u8], error: &Error) {
        let box_type = crate::box_types::parse_box(bytes)
            .map(|(item, _)| item.four_cc())
            .unwrap_or([0u8; BOX_TYPE_SIZE]);
        self.out.push(Note::Unrepresentable {
            box_type,
            offset: self.offset_of(bytes),
            reason: crate::error::OpaqueReason::of(error),
        });
    }

    /// Report a typed child that would not write its own bytes back.
    pub(crate) fn not_reproducible(&mut self, bytes: &[u8]) {
        let box_type = crate::box_types::parse_box(bytes)
            .map(|(item, _)| item.four_cc())
            .unwrap_or([0u8; BOX_TYPE_SIZE]);
        self.out.push(Note::Unrepresentable {
            box_type,
            offset: self.offset_of(bytes),
            reason: crate::error::OpaqueReason::NotReproducible,
        });
    }

    /// Report a header that was missing, so a default replaced it.
    pub(crate) fn missing(&mut self, bytes: &[u8], fourcc: [u8; BOX_TYPE_SIZE]) {
        self.out.push(Note::Missing {
            box_type: fourcc,
            offset: self.offset_of(bytes),
        });
    }

    /// Report the children a budgeted walk skipped.
    pub(crate) fn over_cap(&mut self, skipped: Skipped<'_>) {
        self.out.push(Note::OverCap {
            box_type: skipped.box_type,
            offset: self.offset_of(skipped.first),
            skipped: skipped.count,
        });
    }

    /// Report bytes a typed parse carried past its last declared field.
    pub(crate) fn trailing(&mut self, bytes: &[u8], carried: usize) {
        if carried == 0 {
            return;
        }
        let box_type = crate::box_types::parse_box(bytes)
            .map(|(item, _)| item.four_cc())
            .unwrap_or([0u8; BOX_TYPE_SIZE]);
        self.out.push(Note::Trailing {
            box_type,
            offset: self.offset_of(bytes),
            carried,
        });
    }
}

/// Refuse bytes a fixed-layout box's declared fields do not account for. The
/// type writes only what it models, so keeping them would make the rewrite
/// differ from the input.
pub(crate) fn reject_past_fields(body: &[u8], declared: usize, what: &'static str) -> Result<()> {
    if body.len() > declared {
        return Err(Error::InvalidInput(what));
    }
    Ok(())
}

/// The boxes one top-level structure may still type or keep.
///
/// Every child of the structure is counted with its whole subtree before any
/// of it is typed, so a child that does not fit is skipped without its heap
/// ever being allocated.
pub(crate) struct BoxBudget {
    pub(crate) remaining: u64,
    pub(crate) limit: u32,
    pub(crate) depth: u32,
    pub(crate) what: &'static str,
}

impl BoxBudget {
    pub(crate) fn new(limit: u32, depth: u32, what: &'static str) -> Self {
        Self {
            remaining: u64::from(limit),
            limit,
            depth,
            what,
        }
    }
}

/// The children a budgeted walk skipped: the first one and how many boxes
/// (children and everything inside them) there were.
#[derive(Clone, Copy)]
pub(crate) struct Skipped<'a> {
    pub(crate) first: &'a [u8],
    pub(crate) box_type: [u8; BOX_TYPE_SIZE],
    pub(crate) count: u64,
}

/// What a budgeted walk answers: the kept children, the unwalkable tail and
/// the skipped run.
type BudgetedChildren<'a> = (
    Vec<crate::box_types::BoxItem<'a>>,
    Option<&'a [u8]>,
    Option<Skipped<'a>>,
);

/// Containers whose children are counted against a [`BoxBudget`].
const COUNTED_CONTAINERS: [[u8; BOX_TYPE_SIZE]; 20] = [
    *b"moov", *b"trak", *b"mdia", *b"minf", *b"stbl", *b"dinf", *b"edts", *b"mvex", *b"udta",
    *b"meta", *b"ilst", *b"tref", *b"moof", *b"traf", *b"sinf", *b"schi", *b"mfra", *b"wave",
    *b"iprp", *b"ipco",
];

/// Four-CC of the Meta Box, a FullBox.
const META_BOX: [u8; BOX_TYPE_SIZE] = *b"meta";

/// Four-CC of the Sample Description Box, a FullBox with an entry count.
const STSD_BOX: [u8; BOX_TYPE_SIZE] = *b"stsd";

/// Bytes of the Sample Description Box before its first entry: the FullBox
/// header and the entry count.
const STSD_PREFIX_SIZE: usize = crate::box_types::FULLBOX_EXTRA_SIZE + core::mem::size_of::<u32>();

/// Where the child boxes of a sample entry can start in its body: after the
/// sample entry base, after the visual fields, and after the audio fields of
/// version 0, 1 and 2.
const ENTRY_CHILDREN_AT: [usize; 5] = [
    crate::meta_track::SAMPLE_ENTRY_FIXED_LEN,
    crate::sample_entries::VISUAL_SAMPLE_ENTRY_SIZE,
    crate::quicktime::sound::V0_FIXED_LEN,
    crate::quicktime::sound::V1_FIXED_LEN,
    crate::quicktime::sound::V2_FIXED_LEN,
];

/// Boxes in `item` and the containers inside it, stopping once the count passes
/// `stop`. Nothing is allocated.
pub(crate) fn count_boxes(
    item: &crate::box_types::BoxItem<'_>,
    depth: u32,
    stop: Option<u64>,
) -> u64 {
    count_boxes_in(item, depth, stop, false)
}

/// [`count_boxes`], where `in_entry` says that `item` is inside a sample entry.
/// A Sample Description Box there is kept opaque, so it is one box. Opening it
/// would also let nested entries, each walked from every offset of
/// [`ENTRY_CHILDREN_AT`], multiply the work.
fn count_boxes_in(
    item: &crate::box_types::BoxItem<'_>,
    depth: u32,
    stop: Option<u64>,
    in_entry: bool,
) -> u64 {
    let mut count = 1u64;
    let four_cc = item.four_cc();
    let is_open = COUNTED_CONTAINERS.contains(&four_cc) || (four_cc == STSD_BOX && !in_entry);
    if depth == 0 || !is_open {
        return count;
    }
    let skip = match four_cc {
        META_BOX => crate::box_types::FULLBOX_EXTRA_SIZE,
        STSD_BOX => STSD_PREFIX_SIZE,
        _ => 0,
    };
    let body = item.body.get(skip..).unwrap_or_default();
    for child in crate::box_types::BoxIter::new(body).map_while(core::result::Result::ok) {
        let remaining = stop.map(|stop| stop.saturating_sub(count));
        let inside = if four_cc == STSD_BOX {
            count_entry_boxes(&child, depth - 1, remaining)
        } else {
            count_boxes_in(&child, depth - 1, remaining, in_entry)
        };
        count = count.saturating_add(inside);
        if stop.is_some_and(|stop| count > stop) {
            break;
        }
    }
    count
}

/// Boxes in one sample entry and its children. The entry's own fields come
/// first and their length depends on the entry, so the children are counted
/// from every offset they can start at and the largest count stands.
fn count_entry_boxes(entry: &crate::box_types::BoxItem<'_>, depth: u32, stop: Option<u64>) -> u64 {
    let mut most = 0u64;
    if depth > 0 {
        for at in ENTRY_CHILDREN_AT {
            let mut inside = 0u64;
            let children = entry.body.get(at..).unwrap_or_default();
            for child in
                crate::box_types::BoxIter::new(children).map_while(core::result::Result::ok)
            {
                inside = inside.saturating_add(count_boxes_in(
                    &child,
                    depth - 1,
                    stop.map(|stop| stop.saturating_sub(inside)),
                    true,
                ));
                if stop.is_some_and(|stop| inside > stop) {
                    break;
                }
            }
            most = most.max(inside);
        }
    }
    most.saturating_add(1)
}

/// One container's children, walking strictly unless the sink degrades.
///
/// A best-effort walk stops at a trailing run too short to be a box and hands
/// that tail back, so the caller can report it instead of failing the
/// container. A strict walk keeps every error.
pub(crate) fn container_children<'a>(
    body: &'a [u8],
    degrade: bool,
) -> Result<(Vec<crate::box_types::BoxItem<'a>>, Option<&'a [u8]>)> {
    let (items, tail, _) = container_children_budgeted(body, degrade, None)?;
    Ok((items, tail))
}

/// [`container_children`] keeping only the children `budget` has room for.
///
/// A child that does not fit is never collected, so the heap the excess would
/// cost does not grow with its size. A best-effort walk reports the skipped
/// children in the third answer; a strict walk is [`Error::LimitExceeded`] at
/// the first one.
pub(crate) fn container_children_budgeted<'a>(
    body: &'a [u8],
    degrade: bool,
    mut budget: Option<&mut BoxBudget>,
) -> Result<BudgetedChildren<'a>> {
    let mut items = Vec::new();
    let mut end = 0usize;
    let mut skipped: Option<Skipped<'a>> = None;
    for item in crate::box_types::BoxIter::new(body) {
        let item = match item {
            Ok(item) => item,
            // A strict walk keeps every error, and the caller's caps bind in
            // every mode: a limit is never a fault a best-effort walk reads
            // past.
            Err(err) if !degrade || matches!(err, Error::LimitExceeded(_)) => return Err(err),
            // A child that overruns the container, or a run too short to be a
            // box, ends the walk: the bytes from the last child's end are the
            // tail the caller reports.
            Err(_) => break,
        };
        end = item.end;
        if let Some(budget) = budget.as_deref_mut() {
            let fits = count_boxes(&item, budget.depth, Some(budget.remaining));
            if fits > budget.remaining {
                if !degrade {
                    return Err(Error::limit_exceeded(
                        budget.what,
                        u64::from(budget.limit),
                        u64::from(budget.limit).saturating_add(1),
                    ));
                }
                let all = count_boxes(&item, budget.depth, None);
                match &mut skipped {
                    Some(run) => run.count = run.count.saturating_add(all),
                    None => {
                        skipped = Some(Skipped {
                            first: item.bytes,
                            box_type: item.four_cc(),
                            count: all,
                        });
                    }
                }
                continue;
            }
            budget.remaining -= fits;
        }
        items.push(item);
    }
    let tail = (degrade && end < body.len()).then(|| &body[end..]);
    Ok((items, tail, skipped))
}

/// A sibling the crate does not type, kept opaque with its header form.
pub(crate) fn opaque_child(item: &crate::box_types::BoxItem<'_>) -> OpaqueBox {
    OpaqueBox {
        box_type: item.four_cc(),
        data: item.payload().to_vec(),
        to_end: item.to_end(),
        largesize: item.has_largesize(),
    }
}

/// Report what an opaque container child could not represent, when it is a
/// `udta` or `meta` tree. Called while the child's bytes are still a slice of
/// the enclosing box, so the report names the failing atom's own offset. The
/// typed result is discarded: the reader parses metadata again on demand, and
/// this pass exists only to say what it will not be able to.
pub(crate) fn note_metadata_child(
    child: &crate::box_types::BoxItem<'_>,
    limits: &crate::limits::Limits,
    notes: &mut Notes<'_>,
) {
    if !notes.degrades() {
        return;
    }
    let fourcc = child.four_cc();
    let base = notes.offset_of(child.bytes);
    let mut sub = notes.anchored(child.bytes, base);
    if fourcc == crate::metadata::udta::UDTA {
        let _ = crate::metadata::Udta::parse_body_notes(child.body, limits, Some(&mut sub));
    } else if fourcc == META_FOURCC {
        let _ = keep_or_note(child.bytes, Some(&mut sub), |_| {
            crate::metadata::Meta::parse_body(child.body, limits)
        });
    }
}

/// Four-CC of the Meta Box (ISO/IEC 14496-12:2026 §8.11.1).
const META_FOURCC: [u8; BOX_TYPE_SIZE] = *b"meta";

/// Try a typed parse: on failure, report it through `notes` and answer `None`
/// so the caller can keep the child opaque instead of failing the file. With
/// no sink, or a sink that does not degrade, the error is returned.
pub(crate) fn keep_or_note<T>(
    bytes: &[u8],
    notes: Option<&mut Notes<'_>>,
    parse: impl for<'b> FnOnce(&'b [u8]) -> Result<T>,
) -> Result<Option<T>> {
    match parse(bytes) {
        Ok(value) => Ok(Some(value)),
        Err(err) => match notes {
            Some(notes) => {
                if !notes.degrades() {
                    return Err(err);
                }
                notes.unrepresentable(bytes, &err);
                Ok(None)
            }
            None => Err(err),
        },
    }
}

/// Walk a container's children, reporting an unwalkable tail to `notes`.
pub(crate) fn open_container<'a>(
    bytes: &'a [u8],
    notes: Option<&mut Notes<'_>>,
) -> Result<Vec<crate::box_types::BoxItem<'a>>> {
    open_container_budgeted(bytes, notes, None)
}

/// [`open_container`] keeping only the children `budget` has room for,
/// reporting the skipped ones to `notes` as one note.
pub(crate) fn open_container_budgeted<'a>(
    bytes: &'a [u8],
    notes: Option<&mut Notes<'_>>,
    budget: Option<&mut BoxBudget>,
) -> Result<Vec<crate::box_types::BoxItem<'a>>> {
    let parsed = crate::box_types::parse_box(bytes)?.0;
    let degrade = notes.as_deref().is_some_and(Notes::degrades);
    let (children, tail, skipped) = container_children_budgeted(parsed.body, degrade, budget)?;
    if let Some(notes) = notes {
        if let Some(skipped) = skipped {
            notes.over_cap(skipped);
        }
        if let Some(tail) = tail {
            notes.trailing(tail, tail.len());
        }
    }
    Ok(children)
}

/// Capture a sample entry's child region, complete boxes and an unwalkable
/// tail kept verbatim.
pub(crate) fn capture_children(region: &[u8]) -> CapturedChildren {
    let mut boxes = Vec::new();
    let mut consumed = 0usize;
    for item in crate::box_types::BoxIter::clamped(region) {
        let Ok(item) = item else {
            break;
        };
        if item.is_truncated() {
            break;
        }
        boxes.push(OpaqueBox {
            box_type: item.four_cc(),
            data: item.payload().to_vec(),
            to_end: item.to_end(),
            largesize: item.has_largesize(),
        });
        consumed = consumed.saturating_add(item.bytes.len());
        if item.to_end() {
            break;
        }
    }
    CapturedChildren {
        boxes,
        trailing: region.get(consumed..).unwrap_or_default().to_vec(),
    }
}

/// Split a FullBox of type `fourcc` into its `version`, its 24-bit `flags`
/// and the body after them (ISO/IEC 14496-12:2026 §4.2).
pub(crate) fn full_box_body<'a>(
    bytes: &'a [u8],
    fourcc: &[u8; BOX_TYPE_SIZE],
    what: &'static str,
) -> Result<(u8, u32, &'a [u8])> {
    let item = crate::box_types::parse_box(bytes)?.0;
    if item.four_cc() != *fourcc {
        return Err(Error::InvalidInput(what));
    }
    let body = item.body;
    need_in(body, FULLBOX_EXTRA_SIZE, what)?;
    Ok((
        body[0],
        Reader::at(body, FULLBOX_VERSION_LEN).u24("u24 field")?,
        &body[FULLBOX_EXTRA_SIZE..],
    ))
}

/// Copy `bytes` into `buf` at `*cursor`, advancing it. The caller has sized
/// `buf` from `serialized_len`.
pub(crate) fn put(buf: &mut [u8], cursor: &mut usize, bytes: &[u8]) {
    buf[*cursor..*cursor + bytes.len()].copy_from_slice(bytes);
    *cursor += bytes.len();
}

/// The total length of a box with a `body_len`-byte body, in the header form
/// the source used: the 64-bit `largesize` form when `largesize` is set
/// (§4.2), the compact form otherwise.
pub(crate) fn box_len_in_form(body_len: usize, largesize: bool) -> usize {
    if largesize {
        crate::box_types::BOX_HEADER_LARGESIZE_SIZE + body_len
    } else {
        crate::box_types::box_len(BOX_HEADER_MIN_SIZE + body_len)
    }
}

/// Write the header of a `need`-byte box in the form [`box_len_in_form`]
/// chose, returning the header length.
pub(crate) fn write_header_in_form(
    buf: &mut [u8],
    fourcc: &[u8; BOX_TYPE_SIZE],
    need: usize,
    largesize: bool,
) -> Result<usize> {
    if !largesize {
        return crate::box_types::write_box_header(buf, fourcc, need);
    }
    need_out(buf, crate::box_types::BOX_HEADER_LARGESIZE_SIZE, "box")?;
    let mut cursor = 0usize;
    put(buf, &mut cursor, &SIZE_INDICATES_LARGESIZE.to_be_bytes());
    put(buf, &mut cursor, fourcc);
    put(buf, &mut cursor, &(need as u64).to_be_bytes());
    Ok(cursor)
}

/// Whether `value` writes back to exactly `bytes`.
pub(crate) fn same_bytes<T: Serialize<Error = Error>>(value: &T, bytes: &[u8]) -> bool {
    let mut out = alloc::vec![0u8; value.serialized_len()];
    value
        .serialize_into(&mut out)
        .is_ok_and(|n| n == bytes.len() && out.get(..n) == Some(bytes))
}

/// Re-read one captured child as the typed box `T`, when it parses and writes
/// back to the same bytes; a reader keeps it opaque otherwise.
pub(crate) fn typed_child<T>(child: &impl Serialize<Error = Error>) -> Option<T>
where
    T: for<'a> broadcast_core::Parse<'a, Error = Error> + Serialize<Error = Error>,
{
    let mut whole = alloc::vec![0u8; child.serialized_len()];
    child.serialize_into(&mut whole).ok()?;
    let value = T::parse(&whole).ok()?;
    same_bytes(&value, &whole).then_some(value)
}

/// A `uuid` FullBox split after its extended type (ISO/IEC 14496-12:2026
/// §4.2): `version`, `flags`, the fields that follow and the header form.
pub(crate) struct UuidFullBox<'a> {
    pub(crate) version: u8,
    pub(crate) flags: u32,
    pub(crate) body: &'a [u8],
    pub(crate) largesize: bool,
}

/// Split a `uuid` FullBox whose extended type is `usertype`. The `size == 0`
/// form is refused: a rewrite could not keep it.
pub(crate) fn uuid_full_box<'a>(
    bytes: &'a [u8],
    usertype: &[u8; crate::box_types::UUID_TYPE_SIZE],
    what: &'static str,
) -> Result<UuidFullBox<'a>> {
    let item = crate::box_types::parse_box(bytes)?.0;
    if item.four_cc() != crate::box_types::UUID
        || item.header.usertype.as_ref() != Some(usertype)
        || item.to_end()
    {
        return Err(Error::InvalidInput(what));
    }
    let body = item.body;
    need_in(body, FULLBOX_EXTRA_SIZE, what)?;
    Ok(UuidFullBox {
        version: body[0],
        flags: Reader::at(body, FULLBOX_VERSION_LEN).u24("u24 field")?,
        body: &body[FULLBOX_EXTRA_SIZE..],
        largesize: item.has_largesize(),
    })
}

/// The total length of a `uuid` FullBox whose fields after `flags` take
/// `fields_len` bytes, in the header form the source used.
pub(crate) fn uuid_full_box_len(fields_len: usize, largesize: bool) -> usize {
    box_len_in_form(
        crate::box_types::UUID_TYPE_SIZE + FULLBOX_EXTRA_SIZE + fields_len,
        largesize,
    )
}

/// Write a `uuid` FullBox header (size, `uuid`, extended type, `version`,
/// `flags`) for a `need`-byte box, returning the bytes written.
pub(crate) fn write_uuid_full_box_header(
    buf: &mut [u8],
    usertype: &[u8; crate::box_types::UUID_TYPE_SIZE],
    need: usize,
    largesize: bool,
    version: u8,
    flags: u32,
) -> Result<usize> {
    let mut cursor = write_header_in_form(buf, &crate::box_types::UUID, need, largesize)?;
    need_out(
        buf,
        cursor + crate::box_types::UUID_TYPE_SIZE + FULLBOX_EXTRA_SIZE,
        "output",
    )?;
    put(buf, &mut cursor, usertype);
    put(buf, &mut cursor, &[version]);
    Writer::at(buf, cursor).u24::<Error>(flags, "flags")?;
    Ok(cursor + U24_LEN)
}

// ---------------------------------------------------------------------------
// OpaqueBox — round-trip unknown child boxes
// ---------------------------------------------------------------------------

/// An opaque box whose contents we do not parse — round-tripped verbatim.
/// Preserves the exact bytes so the real-fixture test stays byte-identical.
///
/// `data` is the payload *after* the 8-byte `size`+`type` header;
/// [`OpaqueBox::serialize_into`] writes `size`, `type`, then `data`. For a
/// `uuid` child that includes the 16-byte `usertype` (§4.2), which is what
/// keeps a PlayReady/ISMV `uuid` (and a Smooth `tfxd`) intact through a
/// rewrite (audit item 1).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct OpaqueBox {
    /// The four-character box type stored in the header. (ISO/IEC 14496-12:2026 §4.2)
    pub box_type: [u8; BOX_TYPE_SIZE],
    /// The box payload bytes after the header, carried verbatim. (ISO/IEC 14496-12:2026 §4.2)
    pub data: Vec<u8>,
    /// Whether the wire used the `size == 0` form ("extends to the end of the
    /// enclosing container", §4.2). Writing the length out instead makes the
    /// box semantically identical but changes its bytes, which breaks the
    /// real-fixture round-trip invariant.
    pub to_end: bool,
    /// Whether the wire used the `size == 1` + 64-bit `largesize` form
    /// (§4.2), so the round trip re-emits that form rather than the compact
    /// one.
    pub largesize: bool,
}

impl OpaqueBox {
    /// Build one from a child's four-CC and payload (both form flags clear —
    /// the box states its own 32-bit length).
    pub fn new(box_type: [u8; BOX_TYPE_SIZE], data: Vec<u8>) -> Self {
        Self {
            box_type,
            data,
            to_end: false,
            largesize: false,
        }
    }
}

impl OpaqueBox {
    /// The header this box writes. 8 bytes, or 16 under
    /// [`OpaqueBox::largesize`] (§4.2).
    fn header_len(&self) -> usize {
        BOX_HEADER_MIN_SIZE + if self.wide() { LARGESIZE_SIZE } else { 0 }
    }

    /// Whether the header uses the 64-bit `largesize` form: either the wire
    /// had it ([`OpaqueBox::largesize`]) or the box is too big for the 32-bit
    /// `size` field (§4.2, #1147) — never a silently wrapped size.
    fn wide(&self) -> bool {
        self.largesize
            || (BOX_HEADER_MIN_SIZE as u64 + self.data.len() as u64) > u64::from(u32::MAX)
    }

    /// The size this box declares.
    ///
    /// `is_last` says whether it is the final child of its container: only
    /// then may the `size == 0` form be used, because §4.2 defines it as
    /// "extends to the end of the enclosing container". Writing `0` for a
    /// child with a sibling after it would swallow that sibling.
    fn declared_size(&self, is_last: bool) -> Result<u64> {
        if self.to_end && is_last {
            return Ok(0);
        }
        let need = self.header_len() as u64 + self.data.len() as u64;
        Ok(need)
    }
}

impl Serialize for OpaqueBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        self.header_len() + self.data.len()
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        self.serialize_child_into(buf, true)
    }
}

impl OpaqueBox {
    /// Serialize as a child of a container, telling the writer whether it is
    /// the container's last child (see [`OpaqueBox::declared_size`]).
    pub(crate) fn serialize_child_into(&self, buf: &mut [u8], is_last: bool) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "OpaqueBox")?;
        let size = self.declared_size(is_last)?;
        // The header is written here, not through `BoxHeader`'s own
        // `Serialize`: that impl requires `usertype` to be present for a
        // `uuid` box, and this payload already *contains* the usertype (§4.2
        // puts it after `size`/`type`/`largesize`) — carrying it twice would
        // duplicate it.
        let mut c = 0usize;
        if self.wide() {
            buf[c..c + BOX_TYPE_SIZE].copy_from_slice(&SIZE_INDICATES_LARGESIZE.to_be_bytes());
            c += BOX_TYPE_SIZE;
            buf[c..c + BOX_TYPE_SIZE].copy_from_slice(&self.box_type);
            c += BOX_TYPE_SIZE;
            buf[c..c + LARGESIZE_SIZE].copy_from_slice(&size.to_be_bytes());
            c += LARGESIZE_SIZE;
        } else {
            let size32 = broadcast_core::len::fit_u32(size as usize, "opaque box size")?;
            buf[c..c + BOX_TYPE_SIZE].copy_from_slice(&size32.to_be_bytes());
            c += BOX_TYPE_SIZE;
            buf[c..c + BOX_TYPE_SIZE].copy_from_slice(&self.box_type);
            c += BOX_TYPE_SIZE;
        }
        buf[c..c + self.data.len()].copy_from_slice(&self.data);
        Ok(c + self.data.len())
    }
}

/// Read one NUL-terminated UTF-8 string (an ISO `utf8string` field) from
/// `reader`, advancing it past the terminator when one is present.
///
/// The bytes are returned verbatim (the terminator is not) so a box round-trips
/// even when a writer omitted the final NUL: [`write_c_string`] always adds it,
/// which is the form the standard specifies.
pub(crate) fn take_c_string(reader: &mut Reader<'_>, what: &'static str) -> Result<Vec<u8>> {
    Ok(take_c_string_terminated(reader, what)?.0)
}

/// [`take_c_string`], also reporting whether the string ended in the NUL a
/// writer is supposed to append, so a box whose last string omitted it can
/// re-emit the payload it parsed.
pub(crate) fn take_c_string_terminated(
    reader: &mut Reader<'_>,
    what: &'static str,
) -> Result<(Vec<u8>, bool)> {
    reader.skip(0, what)?;
    let rest = reader.clone().rest();
    let end = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
    let terminated = end < rest.len();
    let value = reader.bytes(end, what)?.to_vec();
    if terminated {
        reader.skip(1, what)?;
    }
    Ok((value, terminated))
}

/// Write one NUL-terminated string at `offset`, returning the bytes written.
pub(crate) fn write_c_string(buf: &mut [u8], offset: usize, value: &[u8]) -> Result<usize> {
    write_c_string_terminated(buf, offset, value, true)
}

/// [`write_c_string`], optionally omitting the NUL terminator so a payload
/// whose last string had none is re-emitted as parsed.
pub(crate) fn write_c_string_terminated(
    buf: &mut [u8],
    offset: usize,
    value: &[u8],
    terminated: bool,
) -> Result<usize> {
    let terminator = usize::from(terminated);
    need_out(
        buf,
        offset + value.len() + terminator,
        "write_c_string_terminated",
    )?;
    buf[offset..offset + value.len()].copy_from_slice(value);
    if terminated {
        buf[offset + value.len()] = 0;
    }
    Ok(value.len() + terminator)
}

#[cfg(test)]
mod count_tests {
    use super::*;
    use alloc::vec::Vec;

    fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = u32::try_from(body.len() + 8)
            .unwrap()
            .to_be_bytes()
            .to_vec();
        out.extend_from_slice(kind);
        out.extend_from_slice(body);
        out
    }

    fn stsd(entry_children: &[u8]) -> Vec<u8> {
        let mut entry = [0u8; crate::sample_entries::VISUAL_SAMPLE_ENTRY_SIZE].to_vec();
        entry.extend_from_slice(entry_children);
        let mut body = [0u8; STSD_PREFIX_SIZE].to_vec();
        body.extend_from_slice(&boxed(b"avc1", &entry));
        boxed(b"stsd", &body)
    }

    fn count(bytes: &[u8]) -> u64 {
        count_boxes(&crate::box_types::parse_box(bytes).unwrap().0, 16, None)
    }

    #[test]
    fn a_sample_description_inside_a_sample_entry_is_one_box() {
        let unknown = boxed(b"xxxx", &[]).repeat(5);
        assert_eq!(count(&stsd(&unknown)), 2 + 5);
        assert_eq!(count(&stsd(&stsd(&unknown))), 2 + 1);
        let hidden = boxed(b"sinf", &boxed(b"stbl", &stsd(&unknown)));
        assert_eq!(count(&stsd(&hidden)), 2 + 3);
    }
}
