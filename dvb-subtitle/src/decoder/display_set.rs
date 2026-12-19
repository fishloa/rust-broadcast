//! Display-set collection for one subtitle service — ETSI EN 300 743 §5.0,
//! §5.1.2, §6.2 and §8.3 (`private/specs-verified/dvb/dvb-subtitle/tables/en_300_743/`
//! `05-subtitle-decoder-model-and-8-3-8-4.md`).
//!
//! The pre-processor of §5.0 filters the subtitle stream to the segments whose
//! `page_id` is the composition or ancillary page signalled in the subtitling
//! descriptor. A display set is the segments of one service carried in PES
//! packets with the same PTS (§5.1.2: "all of the segments of a single display
//! set shall be carried in one (or more) PES packets that have the same PTS
//! value"), ending with its `end_of_display_set_segment` (§7.2.6) or when a
//! PES carries a different PTS.
//!
//! "Different PTS" is an inequality, not "a larger PTS": §8.3 lets the PTS
//! sequence jump across a PCR discontinuity, and a 33-bit PTS wraps, so a
//! wrapped-to-small value still starts the next display set. The comparison
//! uses `broadcast_common::clock33::signed_distance`, which gives zero exactly
//! for equal 33-bit values and treats a value outside the 33-bit clock as
//! different too.
//!
//! A display set may have no page composition segment; it is then a page
//! update (§5.1.1).

use alloc::vec::Vec;

use broadcast_common::clock33;
use broadcast_core::damage::{Damage, DamageKind, Severity};

use broadcast_core::Parse;

use crate::{AnySegment, PesDataField};

/// The page ids of one subtitle service: the `composition_page_id` and
/// `ancillary_page_id` of the subtitling descriptor's entry for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServicePages {
    /// The `composition_page_id`: segments carrying this `page_id` are specific
    /// to the service (Table 9, Table 17 semantics).
    pub composition_page_id: u16,
    /// The `ancillary_page_id`: segments carrying this `page_id` carry data
    /// shared by several services (Table 17 semantics).
    pub ancillary_page_id: u16,
}

/// One display set: the segments of the service at one PTS, borrowed from the
/// PES data fields it was collected from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplaySet<'a> {
    /// The PTS shared by every PES packet the set was collected from (§5.1.2).
    pub pts: u64,
    /// The service's segments in arrival order, last segment of the set
    /// included (the `end_of_display_set_segment` when it closed the set).
    pub segments: Vec<AnySegment<'a>>,
}

/// One display set that owns its bytes: the service's PES data fields as
/// received, parsed on access.
///
/// Each field is a complete PES data field byte slice (not a copied view of
/// some other buffer), so a display set lives as long as the caller keeps it
/// and frees its memory with it; nothing is leaked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnedDisplaySet {
    /// The PTS shared by the PES packets of the set (§5.1.2).
    pub pts: u64,
    /// The service's PES data fields in arrival order: each is the original
    /// field bytes, so re-parsing yields the same typed segments.
    fields: Vec<Vec<u8>>,
}

impl OwnedDisplaySet {
    /// The set's service segments in arrival order, parsed from the owned
    /// field bytes: the typed segments whose `page_id` is the composition or
    /// ancillary page, the closing `end_of_display_set_segment` included
    /// when the set was closed by one.
    #[must_use]
    pub fn segments(&self) -> Vec<AnySegment<'_>> {
        let mut out = Vec::new();
        for field in &self.fields {
            let Ok(parsed) = PesDataField::parse(field) else {
                continue;
            };
            out.extend(parsed.segments);
        }
        out
    }

    /// The raw PES data fields the set was collected from, in arrival order.
    #[must_use]
    pub fn fields(&self) -> &[Vec<u8>] {
        &self.fields
    }

    /// This set's typed segment names in arrival order (diagnostic).
    #[must_use]
    pub fn names(&self) -> Vec<&'static str> {
        self.segments().iter().map(AnySegment::name).collect()
    }
}

/// Collects the segments of one subtitle service into display sets.
#[derive(Debug, Clone)]
pub struct DisplaySetCollector {
    pages: ServicePages,
    pts: Option<u64>,
    fields: Vec<Vec<u8>>,
    damage: Vec<Damage>,
}

impl DisplaySetCollector {
    /// A collector for the service with these page ids.
    #[must_use]
    pub fn new(pages: ServicePages) -> Self {
        Self {
            pages,
            pts: None,
            fields: Vec::new(),
            damage: Vec::new(),
        }
    }

    /// Whether a display set has started and not yet been returned.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }

    /// The PTS of the display set in progress, if one has started.
    #[must_use]
    pub fn pts(&self) -> Option<u64> {
        self.pts
    }

    /// Feed one PES data field with its 90 kHz PTS.
    ///
    /// Returns the display set this push completed: the set in progress when
    /// the PES carries a different PTS than it, or the set the PES's
    /// `end_of_display_set_segment` closes. When a different PTS also carries
    /// the end of the previous set, the earlier set is returned by this push
    /// and the PES's own segments start the next one (closed at the next PTS
    /// change, or by [`Self::finish`]).
    pub fn push(&mut self, pts: u64, field: &PesDataField<'_>) -> Option<OwnedDisplaySet> {
        let mut completed = None;
        if let Some(current) = self.pts
            && !same_pts(current, pts)
        {
            completed = self.close();
        }
        let mut has_service_segment = false;
        let mut closes = false;
        for segment in &field.segments {
            let Some(page_id) = segment.page_id() else {
                report(&mut self.damage, MALFORMED_SEGMENT_RULE);
                continue;
            };
            if !self.is_service_page(page_id) {
                continue;
            }
            if let AnySegment::PageComposition(pcs) = segment
                && matches!(pcs.page_state, crate::PageState::Reserved(_))
            {
                report(&mut self.damage, RESERVED_PAGE_STATE_RULE);
            }
            if matches!(
                segment,
                AnySegment::Unknown { .. } | AnySegment::Malformed { .. }
            ) {
                report(&mut self.damage, UNOWNED_SEGMENT_RULE);
            }
            has_service_segment = true;
            if matches!(segment, AnySegment::EndOfDisplaySet(_)) {
                closes = true;
                break;
            }
        }
        if has_service_segment {
            self.pts.get_or_insert(pts);
            self.fields
                .push(field_bytes(field, self.pages, &mut self.damage));
            if closes {
                // `close` returns the set this EDS belongs to: every field
                // since it was opened (or since an earlier PTS was returned).
                let closed = self.close();
                match (completed.take(), closed) {
                    (None, Some(one)) => completed = Some(one),
                    (Some(first), Some(second)) => {
                        self.pts = Some(second.pts);
                        self.fields = second.fields;
                        completed = Some(first);
                    }
                    (first, None) => completed = first,
                }
            }
        }
        completed
    }

    /// End of stream: return the display set still in progress, if any.
    pub fn finish(&mut self) -> Option<OwnedDisplaySet> {
        self.close()
    }

    /// Move the findings of the last calls into `out` and clear them.
    pub fn take_damage(&mut self, out: &mut Vec<Damage>) {
        out.append(&mut self.damage);
    }

    fn close(&mut self) -> Option<OwnedDisplaySet> {
        let pts = self.pts.take()?;
        let fields = core::mem::take(&mut self.fields);
        Some(OwnedDisplaySet { pts, fields })
    }

    fn is_service_page(&self, page_id: u16) -> bool {
        page_id == self.pages.composition_page_id || page_id == self.pages.ancillary_page_id
    }
}

/// `what` of a segment whose typed parse failed (`AnySegment::Malformed`).
const MALFORMED_SEGMENT_RULE: &str = "decoder: segment kept as Malformed, omitted";
/// `what` of a PES data field closed by a truncated trailing segment: its
/// partial segment is not carried into the display set.
const TRUNCATED_FIELD_RULE: &str =
    "decoder: display set field has a truncated trailing segment, omitted";
/// `what` of a segment of the service whose variant could not be owned.
const UNOWNED_SEGMENT_RULE: &str =
    "decoder: segment variant not carried into the display set, omitted";
/// `what` of a page composition entry in a reserved page state (Table 10,
/// §5.1.1: the page state is not signalled).
const RESERVED_PAGE_STATE_RULE: &str =
    "decoder: reserved page_state (Table 10), the display set has no page state";

fn same_pts(a: u64, b: u64) -> bool {
    clock33::signed_distance(a, b) == 0
}

fn report(out: &mut Vec<Damage>, what: &'static str) {
    out.push(Damage::new(
        DamageKind::MetadataUninterpreted,
        Severity::Degraded,
        what,
    ));
}

/// The complete bytes of a PES data field, as received: the serializer
/// writes `subtitle_stream_id`, every segment's own bytes, the end marker and
/// the trailing bytes (`suffix`), so re-parsing the copy gives the same
/// typed segments. A field with a truncated trailing segment cannot produce
/// a `Segmented` copy that parses the same way (its raw tail is not a whole
/// segment); it is copied up to the last whole segment and the truncation is
/// reported.
fn field_bytes(field: &PesDataField<'_>, pages: ServicePages, damage: &mut Vec<Damage>) -> Vec<u8> {
    if field.truncated_segment {
        report(damage, TRUNCATED_FIELD_RULE);
    }
    let mut out = alloc::vec![crate::DATA_IDENTIFIER, field.subtitle_stream_id];
    for segment in &field.segments {
        let is_service = segment
            .page_id()
            .is_some_and(|id| id == pages.composition_page_id || id == pages.ancillary_page_id);
        if !is_service {
            continue;
        }
        let mut buf = alloc::vec![0u8; segment.serialized_len()];
        if segment.serialize_into(&mut buf).is_ok() {
            out.extend_from_slice(&buf);
        }
    }
    if field.end_of_pes_data_field_marker == Some(crate::END_OF_PES_MARKER) {
        out.push(crate::END_OF_PES_MARKER);
    }
    out
}
