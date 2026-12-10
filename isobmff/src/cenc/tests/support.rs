use super::*;
use broadcast_core::error::BufferTooShort;

pub(super) const KID_A: [u8; 16] = [0xA1; 16];
pub(super) const KID_B: [u8; 16] = [0xB2; 16];

pub(super) fn two_keys() -> Vec<SeigKey> {
    alloc::vec![SeigKey::new(16, KID_A, None), SeigKey::new(8, KID_B, None)]
}

pub(super) fn tenc_v1_with_constant_iv() -> TrackEncryptionBox {
    TrackEncryptionBox {
        wire: Default::default(),
        version: 1,
        default_crypt_byte_block: 1,
        default_skip_byte_block: 9,
        default_is_protected: 1,
        default_per_sample_iv_size: 0,
        default_kid: [
            0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1A, 0x1B, 0x1C, 0x1D, 0x1E,
            0x1F, 0x20,
        ],
        default_constant_iv: Some(alloc::vec![0x11; 16]),
    }
}

pub(super) fn buffer_too_short(err: Error) -> BufferTooShort {
    match err {
        Error::BufferTooShort(b) => b,
        other => panic!("expected BufferTooShort, got {other:?}"),
    }
}
