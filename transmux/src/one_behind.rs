pub(crate) const SATURATED_SAMPLE_DURATION: u32 = !0;

/// The span from one sample's timestamp to the next, or `None` past the
/// sample-duration field's range.
pub(crate) fn one_behind_span(previous: i128, next: i128) -> Option<u32> {
    u32::try_from(next.saturating_sub(previous).max(0)).ok()
}
