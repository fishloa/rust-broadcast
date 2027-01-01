//! The segments a live MPD's `SegmentTimeline` states.

/// One segment a `SegmentTimeline` states: its number, `S@t` and `S@d`.
pub struct ListedSegment {
    pub number: u64,
    pub t: u64,
    pub d: u64,
}

/// The one `SegmentTemplate` of a single-rendition `period`.
pub fn template_of(period: &broadcast_dash::Period) -> &broadcast_dash::SegmentTemplate {
    template_of_set(&period.adaptation_sets[0])
}

/// The one `SegmentTemplate` of `set`, which has one `Representation`.
pub fn template_of_set(set: &broadcast_dash::AdaptationSet) -> &broadcast_dash::SegmentTemplate {
    set.representations[0]
        .segment
        .template
        .as_ref()
        .expect("a SegmentTemplate")
}

/// The segments `template`'s timeline states, numbered from `startNumber`.
pub fn listed_segments(template: &broadcast_dash::SegmentTemplate) -> Vec<ListedSegment> {
    let mut number = template.multi.start_number.expect("startNumber");
    let timeline = template.multi.timeline.as_ref().expect("a SegmentTimeline");
    let mut at = 0;
    let mut listed = Vec::new();
    for entry in &timeline.entries {
        at = entry.t.unwrap_or(at);
        let d = entry.d.expect("S@d");
        for _ in 0..=entry.r {
            listed.push(ListedSegment { number, t: at, d });
            at += d;
            number += 1;
        }
    }
    listed
}
