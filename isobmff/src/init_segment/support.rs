use super::*;

/// Byte offset just past the FullBox `version`/`flags` fields.
pub(super) const FULLBOX_BODY_OFFSET: usize = BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE;

/// Reserved bytes shared by sample-entry layouts.
pub(super) const SAMPLE_ENTRY_RESERVED_LEN: usize = AUDIO_SAMPLE_ENTRY_RESERVED_LEN;
