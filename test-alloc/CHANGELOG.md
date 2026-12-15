# Changelog

## [Unreleased]

- Add `ProcessProfile`, a counting global allocator reporting allocation count, requested bytes and live-byte peak over one measurement window. Realloc records the free before the new allocation so peak is the true live high-water mark; frees always adjust live bytes even when counting is disarmed.
