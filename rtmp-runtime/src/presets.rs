//! The `broadcast_core::Profile` presets of this crate's bounds. Every number is
//! a documented constant used only by a `for_profile` body; the caller replaces
//! any field through its typed `with_*` setter. Embedded values are provisional
//! until measured on armv7/wasm32 (#4766).

use broadcast_core::Profile;

const CHUNK_MAX_CHUNK_SIZE_EMBEDDED: u32 = 1 << 16;
const CHUNK_MAX_CHUNK_SIZE_DEVICE: u32 = 1 << 20;
const CHUNK_MAX_CHUNK_SIZE_SERVER: u32 = 16 * 1024 * 1024;
const CHUNK_MAX_CHUNK_SIZE_HEADEND: u32 = 16 * 1024 * 1024;

const CHUNK_MAX_MESSAGE_LEN_EMBEDDED: u32 = 1 << 16;
const CHUNK_MAX_MESSAGE_LEN_DEVICE: u32 = 1 << 20;
const CHUNK_MAX_MESSAGE_LEN_SERVER: u32 = 8 * 1024 * 1024;
const CHUNK_MAX_MESSAGE_LEN_HEADEND: u32 = 8 * 1024 * 1024;

const CHUNK_MAX_CSID_EMBEDDED: usize = 16;
const CHUNK_MAX_CSID_DEVICE: usize = 32;
const CHUNK_MAX_CSID_SERVER: usize = 64;
const CHUNK_MAX_CSID_HEADEND: usize = 256;

const CHUNK_MAX_IN_PROGRESS_BYTES_EMBEDDED: usize = 1 << 20;
const CHUNK_MAX_IN_PROGRESS_BYTES_DEVICE: usize = 4 * 1024 * 1024;
const CHUNK_MAX_IN_PROGRESS_BYTES_SERVER: usize = 16 * 1024 * 1024;
const CHUNK_MAX_IN_PROGRESS_BYTES_HEADEND: usize = 64 * 1024 * 1024;

const AMF0_MAX_DEPTH_EMBEDDED: usize = 8;
const AMF0_MAX_DEPTH_DEVICE: usize = 16;
const AMF0_MAX_DEPTH_SERVER: usize = 32;
const AMF0_MAX_DEPTH_HEADEND: usize = 32;

const AMF0_MAX_VALUES_EMBEDDED: usize = 256;
const AMF0_MAX_VALUES_DEVICE: usize = 1024;
const AMF0_MAX_VALUES_SERVER: usize = 4096;
const AMF0_MAX_VALUES_HEADEND: usize = 16_384;

const SERVER_MAX_COMMAND_LEN_EMBEDDED: usize = 16 * 1024;
const SERVER_MAX_COMMAND_LEN_DEVICE: usize = 32 * 1024;
const SERVER_MAX_COMMAND_LEN_SERVER: usize = 64 * 1024;
const SERVER_MAX_COMMAND_LEN_HEADEND: usize = 64 * 1024;

const SERVER_MAX_FAILED_PUBLISH_ATTEMPTS_EMBEDDED: u32 = 2;
const SERVER_MAX_FAILED_PUBLISH_ATTEMPTS_DEVICE: u32 = 2;
const SERVER_MAX_FAILED_PUBLISH_ATTEMPTS_SERVER: u32 = 3;
const SERVER_MAX_FAILED_PUBLISH_ATTEMPTS_HEADEND: u32 = 8;

impl crate::chunk::ChunkLimits {
    /// The [`Profile`] preset, replaceable through its `with_*` setters.
    #[must_use]
    pub fn for_profile(profile: Profile) -> Self {
        Self {
            max_chunk_size: profile.select(
                CHUNK_MAX_CHUNK_SIZE_EMBEDDED,
                CHUNK_MAX_CHUNK_SIZE_DEVICE,
                CHUNK_MAX_CHUNK_SIZE_SERVER,
                CHUNK_MAX_CHUNK_SIZE_HEADEND,
            ),
            max_message_len: profile.select(
                CHUNK_MAX_MESSAGE_LEN_EMBEDDED,
                CHUNK_MAX_MESSAGE_LEN_DEVICE,
                CHUNK_MAX_MESSAGE_LEN_SERVER,
                CHUNK_MAX_MESSAGE_LEN_HEADEND,
            ),
            max_csids: profile.select(
                CHUNK_MAX_CSID_EMBEDDED,
                CHUNK_MAX_CSID_DEVICE,
                CHUNK_MAX_CSID_SERVER,
                CHUNK_MAX_CSID_HEADEND,
            ),
            max_in_progress_bytes: profile.select(
                CHUNK_MAX_IN_PROGRESS_BYTES_EMBEDDED,
                CHUNK_MAX_IN_PROGRESS_BYTES_DEVICE,
                CHUNK_MAX_IN_PROGRESS_BYTES_SERVER,
                CHUNK_MAX_IN_PROGRESS_BYTES_HEADEND,
            ),
        }
    }

    /// Replace [`Self::max_chunk_size`].
    #[must_use]
    pub fn with_max_chunk_size(mut self, value: u32) -> Self {
        self.max_chunk_size = value;
        self
    }

    /// Replace [`Self::max_message_len`].
    #[must_use]
    pub fn with_max_message_len(mut self, value: u32) -> Self {
        self.max_message_len = value;
        self
    }

    /// Replace [`Self::max_csids`].
    #[must_use]
    pub fn with_max_csids(mut self, value: usize) -> Self {
        self.max_csids = value;
        self
    }

    /// Replace [`Self::max_in_progress_bytes`].
    #[must_use]
    pub fn with_max_in_progress_bytes(mut self, value: usize) -> Self {
        self.max_in_progress_bytes = value;
        self
    }
}

impl crate::amf0::Amf0Limits {
    /// The [`Profile`] preset, replaceable through its `with_*` setters.
    #[must_use]
    pub fn for_profile(profile: Profile) -> Self {
        Self {
            max_depth: profile.select(
                AMF0_MAX_DEPTH_EMBEDDED,
                AMF0_MAX_DEPTH_DEVICE,
                AMF0_MAX_DEPTH_SERVER,
                AMF0_MAX_DEPTH_HEADEND,
            ),
            max_values: profile.select(
                AMF0_MAX_VALUES_EMBEDDED,
                AMF0_MAX_VALUES_DEVICE,
                AMF0_MAX_VALUES_SERVER,
                AMF0_MAX_VALUES_HEADEND,
            ),
        }
    }

    /// Replace [`Self::max_depth`].
    #[must_use]
    pub fn with_max_depth(mut self, value: usize) -> Self {
        self.max_depth = value;
        self
    }

    /// Replace [`Self::max_values`].
    #[must_use]
    pub fn with_max_values(mut self, value: usize) -> Self {
        self.max_values = value;
        self
    }
}

impl crate::client::ClientLimits {
    /// The [`Profile`] preset, replaceable through its `with_*` setters.
    #[must_use]
    pub fn for_profile(profile: Profile) -> Self {
        Self {
            chunk: crate::chunk::ChunkLimits::for_profile(profile),
            amf0: crate::amf0::Amf0Limits::for_profile(profile),
        }
    }

    /// Replace [`Self::chunk`].
    #[must_use]
    pub fn with_chunk(mut self, value: crate::chunk::ChunkLimits) -> Self {
        self.chunk = value;
        self
    }

    /// Replace [`Self::amf0`].
    #[must_use]
    pub fn with_amf0(mut self, value: crate::amf0::Amf0Limits) -> Self {
        self.amf0 = value;
        self
    }
}

impl crate::server::ServerLimits {
    /// The [`Profile`] preset, replaceable through its `with_*` setters.
    #[must_use]
    pub fn for_profile(profile: Profile) -> Self {
        Self {
            chunk: crate::chunk::ChunkLimits::for_profile(profile),
            amf0: crate::amf0::Amf0Limits::for_profile(profile),
            max_command_len: profile.select(
                SERVER_MAX_COMMAND_LEN_EMBEDDED,
                SERVER_MAX_COMMAND_LEN_DEVICE,
                SERVER_MAX_COMMAND_LEN_SERVER,
                SERVER_MAX_COMMAND_LEN_HEADEND,
            ),
            max_failed_publish_attempts: profile.select(
                SERVER_MAX_FAILED_PUBLISH_ATTEMPTS_EMBEDDED,
                SERVER_MAX_FAILED_PUBLISH_ATTEMPTS_DEVICE,
                SERVER_MAX_FAILED_PUBLISH_ATTEMPTS_SERVER,
                SERVER_MAX_FAILED_PUBLISH_ATTEMPTS_HEADEND,
            ),
        }
    }

    /// Replace [`Self::chunk`].
    #[must_use]
    pub fn with_chunk(mut self, value: crate::chunk::ChunkLimits) -> Self {
        self.chunk = value;
        self
    }

    /// Replace [`Self::amf0`].
    #[must_use]
    pub fn with_amf0(mut self, value: crate::amf0::Amf0Limits) -> Self {
        self.amf0 = value;
        self
    }

    /// Replace [`Self::max_command_len`].
    #[must_use]
    pub fn with_max_command_len(mut self, value: usize) -> Self {
        self.max_command_len = value;
        self
    }

    /// Replace [`Self::max_failed_publish_attempts`].
    #[must_use]
    pub fn with_max_failed_publish_attempts(mut self, value: u32) -> Self {
        self.max_failed_publish_attempts = value;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_and_headend_literals_are_pinned() {
        let chunk = crate::chunk::ChunkLimits::for_profile(Profile::Server);
        assert_eq!(chunk.max_chunk_size, 16 * 1024 * 1024);
        assert_eq!(chunk.max_message_len, 8 * 1024 * 1024);
        assert_eq!(chunk.max_csids, 64);
        assert_eq!(chunk.max_in_progress_bytes, 16 * 1024 * 1024);
        assert_eq!(
            crate::chunk::ChunkLimits::for_profile(Profile::Headend).max_in_progress_bytes,
            64 * 1024 * 1024
        );
        let amf0 = crate::amf0::Amf0Limits::for_profile(Profile::Server);
        assert_eq!(amf0.max_depth, 32);
        assert_eq!(amf0.max_values, 4096);
        assert_eq!(
            crate::amf0::Amf0Limits::for_profile(Profile::Headend).max_values,
            16_384
        );
        let server = crate::server::ServerLimits::for_profile(Profile::Server);
        assert_eq!(server.max_command_len, 64 * 1024);
        assert_eq!(server.max_failed_publish_attempts, 3);
        assert_eq!(server.chunk, chunk);
        assert_eq!(server.amf0, amf0);
        assert_eq!(
            crate::server::ServerLimits::for_profile(Profile::Headend).max_failed_publish_attempts,
            8
        );
    }

    #[test]
    fn capacities_grow_with_the_profile() {
        let sizes = Profile::ALL.map(|p| crate::chunk::ChunkLimits::for_profile(p).max_chunk_size);
        assert!(sizes.windows(2).all(|w| w[0] <= w[1]));
        let values = Profile::ALL.map(|p| crate::amf0::Amf0Limits::for_profile(p).max_values);
        assert!(values.windows(2).all(|w| w[0] <= w[1]));
        let bytes = Profile::ALL
            .map(|p| crate::server::ServerLimits::for_profile(p).max_command_len);
        assert!(bytes.windows(2).all(|w| w[0] <= w[1]));
    }
}
