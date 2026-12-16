# Changelog

## [Unreleased]

- Add `ProcessProfile`, a counting global allocator reporting allocation count, requested bytes and live-byte peak over one measurement window. Realloc records the free before the new allocation so peak is the true live high-water mark; disarming does no counter work and arming resets the counters for an exact measured pass.
