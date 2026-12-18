//! Display-set collection for one subtitle service — ETSI EN 300 743 §5.1.2,
//! §6.2 and §8.3 (`private/specs-verified/dvb/dvb-subtitle/tables/en_300_743/`
//! `05-subtitle-decoder-model-and-8-3-8-4.md`).
//!
//! Segments come from the crate's own serializers: one PES data field is
//! built from `AnySegment`s, serialized, parsed and pushed at a PTS.

use super::decoder_support::{
    ANCILLARY, COMPOSITION, OTHER_PAGE, clut_bytes, eds, entry, pc, pes_bytes, region,
};
use broadcast_core::damage::Damage;
use dvb_subtitle::PixelDepth;
use dvb_subtitle::decoder::{DisplaySetCollector, OwnedDisplaySet, ServicePages};
use dvb_subtitle::{AnySegment, PageState};

const WRAP: u64 = 1 << 33;
const OTHER: u16 = OTHER_PAGE;

fn pages() -> ServicePages {
    ServicePages {
        composition_page_id: COMPOSITION,
        ancillary_page_id: ANCILLARY,
    }
}

fn push(
    collector: &mut DisplaySetCollector,
    pts: u64,
    typed: &[AnySegment<'_>],
    raw: &[&[u8]],
) -> Option<OwnedDisplaySet> {
    let bytes = pes_bytes(typed, raw);
    crate::decoder_support::push(collector, pts, &bytes)
}

fn rcs(page_id: u16, region_id: u8) -> AnySegment<'static> {
    region(
        page_id,
        region_id,
        4,
        2,
        PixelDepth::Four,
        0,
        None,
        Vec::new(),
    )
}

fn cds(page_id: u16, id: u8) -> Vec<u8> {
    clut_bytes(
        page_id,
        0,
        &[entry(id, PixelDepth::Four, 0xEB, 0x80, 0x80, 0)],
    )
}

fn names(set: &OwnedDisplaySet) -> Vec<&'static str> {
    set.names()
}

#[test]
fn same_pts_pes_are_one_display_set() {
    let mut collector = DisplaySetCollector::new(pages());
    assert!(collector.pts().is_none());
    let first = push(
        &mut collector,
        9000,
        &[
            pc(COMPOSITION, 10, PageState::ModeChange, &[(0, 10, 20)]),
            rcs(COMPOSITION, 0),
        ],
        &[],
    );
    assert!(first.is_none(), "first half of the set is not complete yet");
    let second = push(&mut collector, 9000, &[], &[&cds(COMPOSITION, 5)]);
    assert!(
        second.is_none(),
        "second PES at the same PTS closes nothing"
    );
    assert_eq!(collector.pts(), Some(9000));
    let third = push(
        &mut collector,
        12600,
        &[pc(COMPOSITION, 10, PageState::Normal, &[(0, 10, 20)])],
        &[],
    );
    let set = third.expect("a different PTS completes the previous set");
    assert_eq!(set.pts, 9000);
    assert_eq!(
        names(&set),
        ["PAGE_COMPOSITION", "REGION_COMPOSITION", "CLUT_DEFINITION"]
    );
    let next = collector
        .finish()
        .expect("the PCS at 12600 started the next set");
    assert_eq!(next.pts, 12600);
    assert_eq!(names(&next), ["PAGE_COMPOSITION"]);
}

#[test]
fn same_pts_eds_closes_every_half_of_the_set() {
    let mut collector = DisplaySetCollector::new(pages());
    assert!(
        push(
            &mut collector,
            9000,
            &[
                pc(COMPOSITION, 10, PageState::ModeChange, &[(0, 10, 20)]),
                rcs(COMPOSITION, 0)
            ],
            &[],
        )
        .is_none()
    );
    assert!(push(&mut collector, 9000, &[], &[&cds(COMPOSITION, 5)]).is_none());
    let set = push(&mut collector, 9000, &[eds(COMPOSITION)], &[])
        .expect("EDS closes the set collected across the same-PTS PES packets");
    assert_eq!(set.pts, 9000);
    assert_eq!(
        names(&set),
        [
            "PAGE_COMPOSITION",
            "REGION_COMPOSITION",
            "CLUT_DEFINITION",
            "END_OF_DISPLAY_SET"
        ]
    );
    assert!(collector.is_empty());
    assert_eq!(collector.pts(), None);
}

#[test]
fn eds_completes_immediately() {
    let mut collector = DisplaySetCollector::new(pages());
    let set = push(
        &mut collector,
        9000,
        &[
            pc(COMPOSITION, 10, PageState::ModeChange, &[(0, 10, 20)]),
            eds(COMPOSITION),
        ],
        &[],
    )
    .expect("the push carrying the EDS returns the set");
    assert_eq!(set.pts, 9000);
    assert_eq!(names(&set), ["PAGE_COMPOSITION", "END_OF_DISPLAY_SET"]);
    assert_eq!(collector.pts(), None, "the EDS closes the PTS in progress");
}

#[test]
fn pts_wrap_completes_previous_set() {
    let mut collector = DisplaySetCollector::new(pages());
    let before_wrap = WRAP - 100;
    assert!(
        push(
            &mut collector,
            before_wrap,
            &[pc(
                COMPOSITION,
                10,
                PageState::AcquisitionPoint,
                &[(0, 10, 20)]
            )],
            &[],
        )
        .is_none()
    );
    let set = push(
        &mut collector,
        50,
        &[pc(COMPOSITION, 10, PageState::Normal, &[(0, 10, 20)])],
        &[],
    )
    .expect("a smaller PTS after a wrap is a different PTS and completes the set");
    assert_eq!(set.pts, before_wrap);
    assert_eq!(names(&set), ["PAGE_COMPOSITION"]);
    assert_eq!(collector.pts(), Some(50));
}

#[test]
fn other_page_ids_are_dropped() {
    let mut collector = DisplaySetCollector::new(pages());
    assert!(
        push(
            &mut collector,
            OTHER as u64,
            &[pc(OTHER, 10, PageState::ModeChange, &[]), eds(OTHER)],
            &[],
        )
        .is_none()
    );
    assert!(collector.is_empty());
    assert_eq!(collector.pts(), None, "another service's PES opens no set");
    let mut damage: Vec<Damage> = Vec::new();
    collector.take_damage(&mut damage);
    assert!(
        damage.is_empty(),
        "another service's segments are not damage"
    );

    assert!(
        push(
            &mut collector,
            9000,
            &[
                pc(OTHER, 10, PageState::ModeChange, &[]),
                pc(COMPOSITION, 10, PageState::ModeChange, &[(0, 10, 20)]),
                rcs(OTHER, 0),
            ],
            &[&cds(OTHER, 3), &cds(COMPOSITION, 1)],
        )
        .is_none(),
        "the other page's PCS and RCS are dropped; this service's segments stay"
    );
    let set = push(&mut collector, 12600, &[], &[]).expect("the next PTS completes the set");
    assert_eq!(set.pts, 9000);
    assert_eq!(names(&set), ["PAGE_COMPOSITION", "CLUT_DEFINITION"]);
}

#[test]
fn ancillary_segments_join_the_set() {
    let mut collector = DisplaySetCollector::new(pages());
    assert!(
        push(
            &mut collector,
            9000,
            &[pc(COMPOSITION, 10, PageState::ModeChange, &[(0, 10, 20)])],
            &[],
        )
        .is_none()
    );
    assert!(
        push(
            &mut collector,
            9000,
            &[rcs(ANCILLARY, 0)],
            &[&cds(ANCILLARY, 5)],
        )
        .is_none()
    );
    let set = push(&mut collector, 9000, &[eds(ANCILLARY)], &[])
        .expect("an ancillary EDS completes the set too");
    assert_eq!(set.pts, 9000);
    assert_eq!(
        names(&set),
        [
            "PAGE_COMPOSITION",
            "REGION_COMPOSITION",
            "CLUT_DEFINITION",
            "END_OF_DISPLAY_SET"
        ]
    );
}

#[test]
fn finish_returns_the_set_in_progress() {
    let mut collector = DisplaySetCollector::new(pages());
    assert!(
        push(
            &mut collector,
            9000,
            &[pc(
                COMPOSITION,
                10,
                PageState::AcquisitionPoint,
                &[(0, 10, 20)]
            )],
            &[],
        )
        .is_none()
    );
    let set = collector
        .finish()
        .expect("unfinished set is returned at end of stream");
    assert_eq!(set.pts, 9000);
    assert_eq!(names(&set), ["PAGE_COMPOSITION"]);
    assert!(collector.finish().is_none());
    assert!(collector.pts().is_none());
}

#[test]
fn a_set_without_a_pcs_is_a_page_update() {
    let mut collector = DisplaySetCollector::new(pages());
    let set = push(
        &mut collector,
        9000,
        &[rcs(COMPOSITION, 0), eds(COMPOSITION)],
        &[],
    )
    .expect("EDS completes a set that has no PCS");
    assert_eq!(names(&set), ["REGION_COMPOSITION", "END_OF_DISPLAY_SET"]);
}

#[test]
fn a_complete_set_closes_the_previous_one_first() {
    let mut collector = DisplaySetCollector::new(pages());
    assert!(
        push(
            &mut collector,
            9000,
            &[pc(COMPOSITION, 10, PageState::ModeChange, &[(0, 10, 20)])],
            &[],
        )
        .is_none()
    );
    let first = push(
        &mut collector,
        12600,
        &[rcs(COMPOSITION, 0), eds(COMPOSITION)],
        &[],
    )
    .expect("the different PTS completes the open set; the new PES's own set awaits its EDS");
    assert_eq!(first.pts, 9000);
    assert_eq!(names(&first), ["PAGE_COMPOSITION"]);
    let second = collector.finish().expect("the 12600 set is still open");
    assert_eq!(second.pts, 12600);
    assert_eq!(names(&second), ["REGION_COMPOSITION", "END_OF_DISPLAY_SET"]);
}
