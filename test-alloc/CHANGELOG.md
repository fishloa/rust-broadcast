# Changelog

## [Unreleased]

- `ProcessPeak::size_classes`: a block allocated before `arm_sizes` and freed after it wrapped the per-class counters (`fetch_sub` from zero); updates now saturate, `disarm_sizes` stops counting, and a size of more than half the address space is clamped to the top class instead of indexing past the array.

- Add `ProcessProfile`, a counting global allocator reporting allocation count, requested bytes and live-byte peak over one measurement window. Realloc records the free before the new allocation so peak is the true live high-water mark; disarming does no counter work and arming resets the counters for an exact measured pass.
- `ProcessPeak::arm_sizes` and `ProcessPeak::size_classes`: live bytes and live blocks per power-of-two size class, armed for the duration of a measurement, to say what grew and which size of allocation holds it.
