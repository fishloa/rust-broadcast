//! The 16-bit CRC of the AC-3 / E-AC-3 and AC-4 syncframes: one generator,
//! ETSI TS 102 366 §6.10.1 and ETSI TS 103 190-1 G.4.2.

/// Generator `x^16 + x^15 + x^2 + 1`, the low 16 bits of which are `0x8005`.
const CRC_POLYNOMIAL: u16 = 0x8005;
/// The top bit of the 16-bit CRC register, shifted out each step.
const CRC_TOP_BIT: u16 = 0x8000;

/// CRC-16 of `bytes` with the AC-3 generator, register initialised to zero, no
/// reflection, no final XOR. Run over a whole syncframe **after** the 16-bit
/// syncword, the stored `crc2` (§4.4.5.2: "applies to the entire syncframe")
/// drives it to zero, so `== 0` means the frame is intact.
pub fn ac3_crc16(bytes: &[u8]) -> u16 {
    let mut crc = 0u16;
    for &byte in bytes {
        crc ^= u16::from(byte) << u8::BITS;
        for _ in 0..u8::BITS {
            crc = if crc & CRC_TOP_BIT != 0 {
                (crc << 1) ^ CRC_POLYNOMIAL
            } else {
                crc << 1
            };
        }
    }
    crc
}
