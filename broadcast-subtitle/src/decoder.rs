//! The subtitle decoder: one service's PES data fields in, `Show`/`Clear`
//! events out.
//!
//! Each PES data field is dispatched by the selected [`SubtitleSource`]:
//!
//! - **DVB** (EN 300 743 §6.2 Table 3): the field is parsed as a
//!   [`PesDataField`](dvb_subtitle::PesDataField) and its display sets are
//!   collected across PES packets of the same PTS (§5.1.2: a set completes at
//!   the `end_of_display_set_segment` or when a PES carries a different PTS).
//!   Each display set is applied by [`dvb_subtitle::decoder::state::Decoder`]:
//!   a page with at least one visible region is a `Show` (the DDS display size,
//!   `timeout = Some(page_time_out)` §7.2.2, each region premultiplied); a page
//!   whose page composition lists no region is a `Clear`; before the service is
//!   acquired (§5.1.1) nothing is produced.
//! - **Teletext** (EN 301 775 §4.4.1 Table 1, §4.5; EN 300 706 §7.2.1): the
//!   field is parsed as a [`dvb_vbi::DataField`] and each EBU teletext data
//!   unit is fed to [`dvb_vbi::teletext::PageAssembler`] for the source's
//!   `(magazine, page)`. When a page transmission completes (the next page
//!   header), an inhibited page (C10) produces nothing, a page with no
//!   displayed row produces `Clear`, anything else a `Show` of styled rows at
//!   the PTS of the PES that completed the page.
//!
//! `push_pes` with a `data_identifier` that does not belong to the source's
//! format reports `Damage` and changes nothing (EN 300 743 §6.2 for 0x20; EN
//! 301 775 §4.4.2 Table 2 for 0x10-0x1F and 0x99-0x9B).
//!
//! # The pending-event bound is strict
//!
//! After every call to `push_pes` or `finish` the queue holds at most
//! `max_pending_events` events. The decision is made before any state
//! changes, from an upper bound the PES itself gives:
//!
//! - A DVB PES completes at most one event: the display-set collector holds
//!   one display set per PTS (§5.1.2), and one set applied to a page state
//!   yields at most one `Show`/`Clear`.
//! - A teletext PES completes one event for each page header of the target
//!   magazine (a page transmission ends at the next header of its magazine,
//!   EN 300 706 §7.2.1; a serial-mode header of another magazine may end one
//!   page and start another, and neither can outnumber the target-magazine
//!   headers in one field), and nothing else.
//!
//! When the upper bound added to the queued count would exceed
//! `max_pending_events`, the push is refused with [`Error::Full`] and nothing
//! is mutated: queue, collector, assembler and damage list are as they were.
//! When a single PES's own upper bound exceeds `max_pending_events`, it is
//! refused with [`Error::PesExceedsPendingBound`] even into an empty queue;
//! raise `max_pending_events` to that event count and push the same PES
//! again, never split it. Back-pressure never drops anything.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use broadcast_common::clock33;
use broadcast_core::Parse;
use broadcast_core::damage::{Damage, DamageKind, Severity};
use dvb_subtitle::decoder::state::{Decoder as DvbDecoder, DecoderLimits, Page};
use dvb_subtitle::decoder::{DisplaySetCollector, ServicePages};
use dvb_subtitle::{DATA_IDENTIFIER, PesDataField};
use dvb_vbi::teletext::{CompletedPage, PageAssembler, decode_packet_address};
use dvb_vbi::{DataField, DataUnitPayload, FRAMING_CODE_EBU};

use crate::error::{Error, Result};
use crate::event::{DisplaySize, Item, SubtitleEvent};
use crate::limits::SubtitleLimits;
use crate::source::SubtitleSource;

/// `data_identifier` range of the EBU Teletext-compatible VBI form
/// (EN 301 775 §4.4.2 Table 2): 0x10-0x1F.
const TELETEXT_DATA_IDENTIFIER_COMPATIBLE: core::ops::RangeInclusive<u8> = 0x10..=0x1F;
/// `data_identifier` range of the VBI form (EN 301 775 §4.4.2 Table 2):
/// 0x99-0x9B.
const TELETEXT_DATA_IDENTIFIER_VBI: core::ops::RangeInclusive<u8> = 0x99..=0x9B;
/// The 625-line teletext display width in pixels (EN 300 706 §12, 40
/// characters per row).
const TELETEXT_DISPLAY_WIDTH: u16 = 720;
/// The 625-line teletext display height in lines (EN 300 706 625-line system,
/// 576 active lines — the same display EN 300 743 §5.1.3 assumes without a
/// DDS).
const TELETEXT_DISPLAY_HEIGHT: u16 = 576;
/// Opaque 0 to 255 component maximum, for the premultiplication `rgb * a`.
const ALPHA_MAX: u32 = u8::MAX as u32;
/// Round-half-up term for `round(rgb * a / 255)`.
const ALPHA_ROUND: u32 = ALPHA_MAX / 2;
/// Channels of one RGBA pixel.
const RGBA_CHANNELS: usize = 4;
/// Index of the alpha channel within an RGBA pixel.
const ALPHA_CHANNEL: usize = 3;
/// The colour channels of an RGBA pixel, indices `0..3`.
const COLOUR_CHANNELS: core::ops::Range<usize> = 0..ALPHA_CHANNEL;
/// The packet number `Y` of a page header (`Y = 0`, EN 300 706 §6.2, §9.3.1).
const HEADER_ROW: u8 = 0;

/// `what` of a PES data field whose `data_identifier` is not the source's
/// format (EN 300 743 §6.2 for 0x20; EN 301 775 §4.4.2 Table 2).
const WHAT_WRONG_FORMAT: &str =
    "broadcast-subtitle: PES data field is not the source's format (data_identifier), ignored";
/// `what` of a PES data field the DVB subtitle parser refused (`PesDataField`
/// keeps only its framing rules as errors).
const WHAT_BAD_DVB_FIELD: &str = "broadcast-subtitle: PES data field refused by the DVB subtitle parser (EN 300 743 §6.2), ignored";
/// `what` of a PES data field the VBI parser refused (`DataField::parse`
/// runs to the end of the buffer and errors on a short data unit).
const WHAT_BAD_TELETEXT_FIELD: &str =
    "broadcast-subtitle: PES data field refused by the EN 301 775 data field parser, ignored";
/// `what` of a PES whose PTS steps backwards on the 33-bit clock (EN 300 743
/// §8.3: successive subtitling PES PTS "shall either remain the same or
/// proceed monotonically" apart from PCR discontinuities).
const WHAT_PTS_BACKWARD: &str = "broadcast-subtitle: DVB subtitle PES PTS steps backwards (EN 300 743 §8.3), processed in arrival order";

/// The DVB side of a decoder: the display-set collector and the page state
/// machine of `dvb-subtitle`.
#[derive(Debug, Clone)]
struct DvbState {
    collector: DisplaySetCollector,
    decoder: DvbDecoder,
    last_pts: Option<u64>,
}

/// The teletext side of a decoder: the page assembler of `dvb-vbi`.
#[derive(Debug, Clone)]
struct TeletextState {
    /// Magazine number, 1..=8.
    magazine: u8,
    assembler: PageAssembler,
}

#[derive(Debug, Clone)]
enum State {
    Dvb(alloc::boxed::Box<DvbState>),
    Teletext(alloc::boxed::Box<TeletextState>),
}

/// One subtitle decoder for one service: feed each PES data field with its
/// 90 kHz PTS, then drain the events with [`poll`](Self::poll).
#[derive(Debug, Clone)]
pub struct SubtitleDecoder {
    limits: SubtitleLimits,
    state: State,
    pending: VecDeque<SubtitleEvent>,
    damage: Vec<Damage>,
}

impl SubtitleDecoder {
    /// A decoder for `source`, with the caller's `limits`.
    #[must_use]
    pub fn new(source: SubtitleSource, limits: &SubtitleLimits) -> Self {
        let state = match source {
            SubtitleSource::Dvb {
                composition_page_id,
                ancillary_page_id,
            } => {
                let pages = ServicePages {
                    composition_page_id,
                    ancillary_page_id,
                };
                let decoder_limits = DecoderLimits::for_profile(limits.profile)
                    .with_max_region_bytes(limits.max_region_bytes)
                    .with_max_regions(limits.max_regions)
                    .with_max_cluts(limits.max_cluts);
                State::Dvb(alloc::boxed::Box::new(DvbState {
                    collector: DisplaySetCollector::new(pages),
                    decoder: DvbDecoder::new(pages, &decoder_limits),
                    last_pts: None,
                }))
            }
            SubtitleSource::Teletext { magazine, page } => {
                State::Teletext(alloc::boxed::Box::new(TeletextState {
                    magazine,
                    assembler: PageAssembler::new(magazine, page),
                }))
            }
        };
        Self {
            limits: *limits,
            state,
            pending: VecDeque::new(),
            damage: Vec::new(),
        }
    }

    /// Feed one PES data field with its 90 kHz PTS.
    ///
    /// # Errors
    /// [`Error::Full`] when the events this PES can complete, added to the
    /// events already pending, exceed `max_pending_events`: drain with
    /// [`poll`](Self::poll) and push the same PES again. The decoder state is
    /// unchanged by the refused push (back-pressure, never a drop); once the
    /// queue has been drained enough, the same PES gives the same events. One
    /// DVB PES completes at most one event; one teletext PES completes one event
    /// per page header of the target magazine it carries (details at the module
    /// doc).
    ///
    /// [`Error::PesExceedsPendingBound`] when this single PES's own upper bound
    /// on the events it can complete is larger than `max_pending_events`, so it
    /// cannot be accepted even into an empty queue. Raise the bound to the
    /// reported event count and push the same PES again; the PES is never split
    /// and the queue never overshoots the bound.
    pub fn push_pes(&mut self, pts: u64, data: &[u8]) -> Result<()> {
        let Some(&identifier) = data.first() else {
            self.report(WHAT_WRONG_FORMAT);
            return Ok(());
        };
        match &mut self.state {
            State::Dvb(_) => {
                if identifier != DATA_IDENTIFIER {
                    self.report(WHAT_WRONG_FORMAT);
                    return Ok(());
                }
                self.check_bound(1)?;
            }
            State::Teletext(_) => {
                if !(TELETEXT_DATA_IDENTIFIER_COMPATIBLE.contains(&identifier)
                    || TELETEXT_DATA_IDENTIFIER_VBI.contains(&identifier))
                {
                    self.report(WHAT_WRONG_FORMAT);
                    return Ok(());
                }
                let Ok(field) = DataField::parse(data) else {
                    self.report(WHAT_BAD_TELETEXT_FIELD);
                    return Ok(());
                };
                let State::Teletext(state) = &self.state else {
                    return Ok(());
                };
                self.check_bound(teletext_event_bound(&field, state.magazine))?;
            }
        }
        let mut events: Vec<SubtitleEvent> = Vec::new();
        let mut damage: Vec<Damage> = Vec::new();
        match &mut self.state {
            State::Dvb(state) => {
                let Ok(field) = PesDataField::parse(data) else {
                    self.report(WHAT_BAD_DVB_FIELD);
                    return Ok(());
                };
                if let Some(previous) = state.last_pts
                    && clock33::signed_distance(previous, pts) < 0
                {
                    damage.push(damage_report(WHAT_PTS_BACKWARD));
                }
                state.last_pts = Some(pts);
                let collected = state.collector.push(pts, &field);
                state.collector.take_damage(&mut damage);
                if let Some(set) = collected
                    && let Some(page) = state.decoder.apply(&set)
                {
                    events.push(dvb_event(page));
                }
                state.decoder.take_damage(&mut damage);
            }
            State::Teletext(state) => {
                let Ok(field) = DataField::parse(data) else {
                    self.report(WHAT_BAD_TELETEXT_FIELD);
                    return Ok(());
                };
                for unit in &field.data_units {
                    let DataUnitPayload::Teletext(teletext) = &unit.payload else {
                        continue;
                    };
                    if let Some(page) = state.assembler.push(teletext)
                        && let Some(event) = teletext_event(pts, &page)
                    {
                        events.push(event);
                    }
                }
            }
        }
        debug_assert!(self.pending.len() + events.len() <= self.limits.max_pending_events);
        self.damage.extend(damage);
        self.pending.extend(events);
        Ok(())
    }

    /// End of stream: flush the display set (DVB) or page (teletext) still in
    /// progress; a DVB set in progress is returned as its last PTS's page.
    /// `finish` completes at most one event (one open display set; the teletext
    /// assembler completes a page only at the next header, which `finish` does
    /// not synthesise).
    ///
    /// # Errors
    /// [`Error::Full`] when `max_pending_events` events are already pending:
    /// drain with [`poll`](Self::poll) and call `finish` again. Nothing is
    /// flushed by the refused call.
    pub fn finish(&mut self) -> Result<()> {
        self.check_bound(1)?;
        let mut event = None;
        let mut damage = Vec::new();
        if let State::Dvb(state) = &mut self.state
            && let Some(set) = state.collector.finish()
            && let Some(page) = state.decoder.apply(&set)
        {
            event = Some(dvb_event(page));
        }
        if let State::Dvb(state) = &mut self.state {
            state.decoder.take_damage(&mut damage);
            state.collector.take_damage(&mut damage);
        }
        self.damage.extend(damage);
        self.pending.extend(event);
        Ok(())
    }

    /// Take the next event, oldest first.
    pub fn poll(&mut self) -> Option<SubtitleEvent> {
        self.pending.pop_front()
    }

    /// Take the `Damage` reports since the last call.
    pub fn take_damage(&mut self) -> Vec<Damage> {
        core::mem::take(&mut self.damage)
    }

    fn report(&mut self, what: &'static str) {
        self.damage.push(damage_report(what));
    }

    /// Refuse a call that can complete `events` events when the queue plus
    /// that upper bound would exceed `max_pending_events`. Decided before any
    /// state changes: a refusal leaves the decoder exactly as it was.
    fn check_bound(&self, events: usize) -> Result<()> {
        let limit = self.limits.max_pending_events;
        if events > limit {
            return Err(Error::PesExceedsPendingBound { events, limit });
        }
        if self.pending.len() + events > limit {
            return Err(Error::Full);
        }
        Ok(())
    }
}

/// The event of one decoded DVB page: `Clear` when the page composition
/// lists no region, else `Show` of the premultiplied regions.
fn dvb_event(page: Page) -> SubtitleEvent {
    let display = DisplaySize {
        width: page.display.width,
        height: page.display.height,
    };
    if page.regions.is_empty() {
        return SubtitleEvent::Clear { pts: page.pts };
    }
    let items = page
        .regions
        .into_iter()
        .map(|region| Item::Bitmap {
            x: region.x,
            y: region.y,
            width: region.width,
            height: region.height,
            rgba: premultiply(&region.rgba),
        })
        .collect();
    SubtitleEvent::Show {
        pts: page.pts,
        timeout: Some(page.time_out),
        display,
        items,
    }
}

/// An upper bound on the events `field` can complete in a decoder for the
/// teletext source `(magazine, page)`: the number of teletext data units
/// carrying a page header of the target magazine.
///
/// A teletext page transmission is terminated by the next header packet of
/// the same magazine in parallel mode, or of any magazine in serial mode
/// (EN 300 706 §7.2.1); a header of the target magazine can always start a
/// new transmission of the tracked page, so every completed transmission is
/// ended by one of these units and one unit completes at most one page.
/// Headers of another magazine in serial mode can only terminate a
/// transmission a target-magazine header started, so they add no
/// completions to the bound. A teletext unit whose `framing_code` is not the
/// EBU one or whose address bytes fail Hamming-8/4 (`decode_packet_address`)
/// is ignored by the assembler and completes nothing, so it is not counted.
/// The page number, control bits and C4/C10 values do not change the bound:
/// a matching header completes the previous transmission whether or not the
/// page it starts is inhibited or empty, and a header that fails
/// `PageHeader::parse` (its control nibbles fail Hamming-8/4) still
/// terminates the transmission before it is read.
fn teletext_event_bound(field: &DataField<'_>, magazine: u8) -> usize {
    field
        .data_units
        .iter()
        .filter(|unit| {
            let DataUnitPayload::Teletext(teletext) = &unit.payload else {
                return false;
            };
            if teletext.framing_code != FRAMING_CODE_EBU {
                return false;
            }
            let block = teletext.txt_data_block_logical();
            decode_packet_address(block[0], block[1])
                .is_some_and(|address| address.row == HEADER_ROW && address.magazine == magazine)
        })
        .count()
}

/// The event of one completed teletext page: nothing when the page is
/// inhibited (C10), `Clear` when it has no displayed row, else `Show` of its
/// styled rows at the PTS of the PES that completed it.
fn teletext_event(pts: u64, page: &CompletedPage) -> Option<SubtitleEvent> {
    if page.header().inhibit_display {
        return None;
    }
    if page.rows().is_empty() {
        return Some(SubtitleEvent::Clear { pts });
    }
    let items = page
        .rows()
        .iter()
        .map(|row| Item::TextRow {
            row: row.row(),
            double_height: row.spans().iter().any(|span| span.style().double_height),
            spans: row.spans().to_vec(),
        })
        .collect();
    Some(SubtitleEvent::Show {
        pts,
        timeout: None,
        display: DisplaySize {
            width: TELETEXT_DISPLAY_WIDTH,
            height: TELETEXT_DISPLAY_HEIGHT,
        },
        items,
    })
}

/// An ignored PES data field is a `MetadataUninterpreted` damage (the PES is
/// not this source's format, or the parser refused it).
fn damage_report(what: &'static str) -> Damage {
    Damage::new(DamageKind::MetadataUninterpreted, Severity::Degraded, what)
}

/// Premultiply straight RGBA8 to premultiplied RGBA8: `r' = round(r * a /
/// 255)` per colour channel (half up), alpha unchanged. The input is
/// `width * height * 4` bytes (the DVB region output of `dvb-subtitle`).
fn premultiply(rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(rgba.len());
    for pixel in rgba.chunks_exact(RGBA_CHANNELS) {
        let alpha = u32::from(pixel[ALPHA_CHANNEL]);
        for &channel in &pixel[COLOUR_CHANNELS] {
            let scaled = u32::from(channel) * alpha;
            out.push(((scaled + ALPHA_ROUND) / ALPHA_MAX) as u8);
        }
        out.push(pixel[ALPHA_CHANNEL]);
    }
    out
}
