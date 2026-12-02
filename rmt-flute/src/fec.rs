//! FEC Building Block — Block Partitioning Algorithm (RFC 5052 §9.1).
//!
//! RFC 5052 §9 ("FEC Schemes and CDPs SHOULD use these algorithms in
//! preference to scheme- or protocol-specific algorithms, where appropriate")
//! defines exactly one concrete *algorithm*: how to split an `L`-octet
//! transport object into `N` source blocks of as-equal-as-possible length,
//! given a maximum source block length `B` (symbols) and an encoding symbol
//! length `E` (octets). [`SourceBlockPartition`] is that algorithm — see
//! `private/specs-verified/ietf/rmt-flute/fec.md` §5/§9 for the full transcription and for why this module
//! stops there rather than reproducing any FEC-scheme-specific FEC Payload ID
//! (`private/specs-verified/ietf/rmt-flute/fec.md` §3/§8) or Scheme-specific FEC OTI layout (§2.3/§8). Those
//! stay opaque byte slices the caller supplies — exactly like
//! [`crate::AlcPacket::fec_payload_id`] and [`crate::FecPayloadId128`] already
//! do — because their bit layout is FEC-scheme dependent, not defined by
//! ALC/FLUTE/NORM or by this crate.
//!
//! This is deliberately the *only* thing this module does: it operates
//! entirely on symbol **counts**, never on FEC-scheme-specific bytes, so it is
//! equally usable by a Compact-No-Code, Raptor, RaptorQ, or any future FEC
//! scheme's consumer — `dvb-mabr` and `atsc3-route` both need exactly this
//! shape (issue #944).

use broadcast_core::error::FieldOverflow;
use broadcast_core::len::fit_bits;

use crate::error::{Error, Result};

/// Bit width of a [`crate::FecPayloadId128`] Source Block Number (`u32`).
const SOURCE_BLOCK_NUMBER_BITS: u32 = 32;
/// Bit width of a [`crate::FecPayloadId128`] Source Block Length (`u16`).
const SOURCE_BLOCK_LENGTH_BITS: u32 = 16;

/// The source-block structure of a transport object, per RFC 5052 §9.1's
/// Block Partitioning Algorithm.
///
/// Given a transport object of `transfer_length` octets (`L`), an
/// `encoding_symbol_length` (`E`) and a `max_source_block_length` (`B`), RFC
/// 5052 splits the object into `num_blocks` (`N`) source blocks: the first
/// `larger_blocks` (`I`) blocks each have `larger_block_len` (`A_large`)
/// source symbols, and the remaining `num_blocks - larger_blocks` blocks each
/// have `smaller_block_len` (`A_small`) source symbols. Every source symbol is
/// `E` octets, **except** the very last source symbol of the very last source
/// block ([`Self::last_symbol_len`]).
///
/// All three inputs are RFC 5052 Common FEC OTI elements (§6.2.4) — this type
/// does not read wire bytes; the caller supplies them from wherever the CDP
/// carried them (ALC's `EXT_FTI`, a FLUTE FDT attribute, …).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SourceBlockPartition {
    /// The transport object length in octets (`L`, Transfer-Length).
    transfer_length: u64,
    /// The encoding symbol length in octets (`E`, Encoding-Symbol-Length).
    encoding_symbol_length: u32,
    /// Total source symbols in the object (`T = ceil(L / E)`).
    source_symbols: u64,
    /// Number of source blocks (`N = ceil(T / B)`).
    num_blocks: u64,
    /// Source symbols in each of the first `larger_blocks` blocks
    /// (`A_large = ceil(T / N)`).
    larger_block_len: u64,
    /// Source symbols in each of the remaining blocks
    /// (`A_small = floor(T / N)`).
    smaller_block_len: u64,
    /// Number of "larger" blocks (`I = T - A_small * N`).
    larger_blocks: u64,
}

impl SourceBlockPartition {
    /// Apply RFC 5052 §9.1's Block Partitioning Algorithm.
    ///
    /// `transfer_length` is the transport object length in octets (`L`),
    /// `encoding_symbol_length` is `E`, and `max_source_block_length` is `B`.
    ///
    /// A zero-length object (`transfer_length == 0`) yields zero source
    /// symbols and zero source blocks — RFC 5052's ceiling division treats
    /// `ceil(0/E)` as `0`, not `1`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidField`] if `encoding_symbol_length` or
    /// `max_source_block_length` is `0` (both are divisors in the algorithm;
    /// RFC 5052 gives no meaning to either being zero), and
    /// [`Error::FieldOverflow`] if the block counts exceed the ranges a
    /// [`crate::FecPayloadId128`] addresses: more than `u32::MAX` source
    /// blocks, or more source symbols in one block than its `u16` Source
    /// Block Length can name.
    pub fn new(
        transfer_length: u64,
        encoding_symbol_length: u32,
        max_source_block_length: u32,
    ) -> Result<Self> {
        if encoding_symbol_length == 0 {
            return Err(Error::InvalidField(
                broadcast_core::error::InvalidField::new(
                    "Encoding-Symbol-Length",
                    "must be non-zero",
                ),
            ));
        }
        if max_source_block_length == 0 {
            return Err(Error::InvalidField(
                broadcast_core::error::InvalidField::new(
                    "Maximum-Source-Block-Length",
                    "must be non-zero",
                ),
            ));
        }
        let e = encoding_symbol_length as u64;
        let b = max_source_block_length as u64;

        // First step (§9.1.1): T = ceil(L/E); N = ceil(T/B). `div_ceil` is
        // division-based (not addition-based), so it cannot overflow here.
        let source_symbols = transfer_length.div_ceil(e);
        let num_blocks = if source_symbols == 0 {
            0
        } else {
            source_symbols.div_ceil(b)
        };

        // Second step (§9.1.2): A_large, A_small, I.
        let (larger_block_len, smaller_block_len, larger_blocks) = if num_blocks == 0 {
            (0, 0, 0)
        } else {
            let a_large = source_symbols.div_ceil(num_blocks);
            let a_small = source_symbols / num_blocks;
            let i = source_symbols - a_small * num_blocks;
            (a_large, a_small, i)
        };

        let blocks_overflow = || {
            Error::FieldOverflow(FieldOverflow::new(
                "Source Block Number",
                num_blocks,
                u64::from(u32::MAX),
            ))
        };
        if fit_bits(num_blocks, SOURCE_BLOCK_NUMBER_BITS, "Source Block Number").is_err() {
            return Err(blocks_overflow());
        }
        if fit_bits(
            larger_block_len,
            SOURCE_BLOCK_LENGTH_BITS,
            "Source Block Length",
        )
        .is_err()
        {
            return Err(Error::FieldOverflow(FieldOverflow::new(
                "Source Block Length",
                larger_block_len,
                u64::from(u16::MAX),
            )));
        }

        Ok(SourceBlockPartition {
            transfer_length,
            encoding_symbol_length,
            source_symbols,
            num_blocks,
            larger_block_len,
            smaller_block_len,
            larger_blocks,
        })
    }

    /// The transport object length in octets (`L`, Transfer-Length).
    pub fn transfer_length(&self) -> u64 {
        self.transfer_length
    }

    /// The encoding symbol length in octets (`E`).
    pub fn encoding_symbol_length(&self) -> u32 {
        self.encoding_symbol_length
    }

    /// Total source symbols in the object (`T = ceil(L / E)`).
    pub fn source_symbols(&self) -> u64 {
        self.source_symbols
    }

    /// Number of source blocks (`N = ceil(T / B)`).
    pub fn num_blocks(&self) -> u64 {
        self.num_blocks
    }

    /// Source symbols in each of the first [`Self::larger_blocks`] blocks
    /// (`A_large = ceil(T / N)`).
    pub fn larger_block_len(&self) -> u64 {
        self.larger_block_len
    }

    /// Source symbols in each of the remaining blocks
    /// (`A_small = floor(T / N)`).
    pub fn smaller_block_len(&self) -> u64 {
        self.smaller_block_len
    }

    /// Number of "larger" blocks (`I = T - A_small * N`).
    pub fn larger_blocks(&self) -> u64 {
        self.larger_blocks
    }

    /// Number of source symbols in source block `index` (0-based), or `None`
    /// if `index >= num_blocks`.
    ///
    /// The first `larger_blocks` blocks (indices `0..larger_blocks`) each have
    /// `larger_block_len` symbols; the remaining blocks have
    /// `smaller_block_len`.
    pub fn block_len(&self, index: u64) -> Option<u64> {
        if index < self.larger_blocks {
            Some(self.larger_block_len)
        } else if index < self.num_blocks {
            Some(self.smaller_block_len)
        } else {
            None
        }
    }

    /// Length in octets of the very last source symbol of the very last
    /// source block (RFC 5052 §9.1: `L - floor((L-1)/E)*E`) — the object's
    /// actual trailing remainder, since `L` is not generally an exact
    /// multiple of `E`. `None` if the object has zero source symbols (there
    /// is no "last symbol" to speak of).
    pub fn last_symbol_len(&self) -> Option<u32> {
        if self.source_symbols == 0 {
            return None;
        }
        let l = self.transfer_length;
        let e = self.encoding_symbol_length as u64;
        let len = l - ((l - 1) / e) * e;
        Some(len as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    #[test]
    fn rejects_zero_divisors() {
        assert!(matches!(
            SourceBlockPartition::new(100, 0, 10),
            Err(Error::InvalidField(broadcast_core::error::InvalidField {
                field: "Encoding-Symbol-Length",
                ..
            }))
        ));
        assert!(matches!(
            SourceBlockPartition::new(100, 10, 0),
            Err(Error::InvalidField(broadcast_core::error::InvalidField {
                field: "Maximum-Source-Block-Length",
                ..
            }))
        ));
    }

    #[test]
    fn zero_length_object_has_no_symbols_or_blocks() {
        // L=0: T = ceil(0/E) = 0, N = ceil(0/B) = 0 (RFC 5052 §9.1.1).
        let p = SourceBlockPartition::new(0, 1000, 10).unwrap();
        assert_eq!(p.source_symbols(), 0);
        assert_eq!(p.num_blocks(), 0);
        assert_eq!(p.larger_block_len(), 0);
        assert_eq!(p.smaller_block_len(), 0);
        assert_eq!(p.larger_blocks(), 0);
        assert_eq!(p.block_len(0), None);
        assert_eq!(p.last_symbol_len(), None);
    }

    // Exact-multiple worked example, hand-derived from RFC 5052 §9.1's own
    // formulas (the RFC gives no numeric worked example itself — verified
    // against the IETF-published text of RFC 5052 §9.1):
    //   L=10000, E=1000, B=3
    //   T = ceil(10000/1000) = 10
    //   N = ceil(10/3) = 4
    //   A_large = ceil(10/4) = 3, A_small = floor(10/4) = 2, I = 10-2*4 = 2
    // so blocks 0,1 have 3 symbols; blocks 2,3 have 2 symbols (3+3+2+2=10).
    #[test]
    fn exact_multiple_worked_example() {
        let p = SourceBlockPartition::new(10_000, 1000, 3).unwrap();
        assert_eq!(p.source_symbols(), 10);
        assert_eq!(p.num_blocks(), 4);
        assert_eq!(p.larger_block_len(), 3);
        assert_eq!(p.smaller_block_len(), 2);
        assert_eq!(p.larger_blocks(), 2);

        let lens: Vec<u64> = (0..p.num_blocks())
            .map(|i| p.block_len(i).unwrap())
            .collect();
        assert_eq!(lens, [3, 3, 2, 2]);
        assert_eq!(lens.iter().sum::<u64>(), p.source_symbols());
        assert_eq!(p.block_len(p.num_blocks()), None);

        // L is an exact multiple of E, so the trailing remainder is a full
        // symbol.
        assert_eq!(p.last_symbol_len(), Some(1000));
    }

    // Non-exact-multiple worked example (trailing remainder exercised):
    //   L=10005, E=1000, B=3
    //   T = ceil(10005/1000) = 11
    //   N = ceil(11/3) = 4
    //   A_large = ceil(11/4) = 3, A_small = floor(11/4) = 2, I = 11-2*4 = 3
    // so blocks 0,1,2 have 3 symbols; block 3 has 2 symbols (3+3+3+2=11).
    #[test]
    fn non_exact_multiple_worked_example() {
        let p = SourceBlockPartition::new(10_005, 1000, 3).unwrap();
        assert_eq!(p.source_symbols(), 11);
        assert_eq!(p.num_blocks(), 4);
        assert_eq!(p.larger_block_len(), 3);
        assert_eq!(p.smaller_block_len(), 2);
        assert_eq!(p.larger_blocks(), 3);

        let lens: Vec<u64> = (0..p.num_blocks())
            .map(|i| p.block_len(i).unwrap())
            .collect();
        assert_eq!(lens, [3, 3, 3, 2]);
        assert_eq!(lens.iter().sum::<u64>(), p.source_symbols());

        // 10005 = 10*1000 + 5, so the trailing remainder is 5 octets.
        assert_eq!(p.last_symbol_len(), Some(5));
    }

    // B larger than T collapses to a single source block (N=1), and A_large
    // == A_small == T in that case (I = T - T*1 = 0).
    #[test]
    fn max_block_length_exceeding_total_symbols_yields_one_block() {
        let p = SourceBlockPartition::new(100, 10, 1000).unwrap();
        assert_eq!(p.source_symbols(), 10);
        assert_eq!(p.num_blocks(), 1);
        assert_eq!(p.larger_block_len(), 10);
        assert_eq!(p.smaller_block_len(), 10);
        assert_eq!(p.larger_blocks(), 0);
        assert_eq!(p.block_len(0), Some(10));
        assert_eq!(p.block_len(1), None);
    }

    // A single-symbol object smaller than E: T=1 regardless of how small L is.
    #[test]
    fn sub_symbol_object_rounds_up_to_one_symbol() {
        let p = SourceBlockPartition::new(5, 1000, 10).unwrap();
        assert_eq!(p.source_symbols(), 1);
        assert_eq!(p.num_blocks(), 1);
        // The one and only symbol IS the last symbol: full L, not full E.
        assert_eq!(p.last_symbol_len(), Some(5));
    }

    #[test]
    fn rejects_partitions_outside_the_payload_id_ranges() {
        // One block per symbol: 2^32 blocks is the first Source Block Number
        // a `FecPayloadId128` cannot address.
        assert!(matches!(
            SourceBlockPartition::new(1 << 32, 1, 1),
            Err(Error::FieldOverflow(broadcast_core::error::FieldOverflow {
                field: "Source Block Number",
                max,
                ..
            })) if max == u64::from(u32::MAX)
        ));
        // A single block of 65536 symbols is one past the `u16` Source
        // Block Length.
        assert!(matches!(
            SourceBlockPartition::new(65_536, 1, 65_536),
            Err(Error::FieldOverflow(broadcast_core::error::FieldOverflow {
                field: "Source Block Length",
                max,
                ..
            })) if max == u64::from(u16::MAX)
        ));
        // The largest addressable partition still builds.
        let p = SourceBlockPartition::new(65_535, 1, 65_535).unwrap();
        assert_eq!(p.num_blocks(), 1);
        assert_eq!(p.larger_block_len(), 65_535);
    }

    #[test]
    fn mutating_transfer_length_changes_partition() {
        let a = SourceBlockPartition::new(10_000, 1000, 3).unwrap();
        let b = SourceBlockPartition::new(10_005, 1000, 3).unwrap();
        assert_ne!(a.source_symbols(), b.source_symbols());
        assert_ne!(a.larger_blocks(), b.larger_blocks());
        assert_ne!(a.last_symbol_len(), b.last_symbol_len());
    }

    #[test]
    fn the_original_inputs_are_reported_verbatim() {
        let p = SourceBlockPartition::new(10_005, 1_000, 3).unwrap();
        assert_eq!(p.transfer_length(), 10_005);
        assert_eq!(p.encoding_symbol_length(), 1_000);
    }
}
