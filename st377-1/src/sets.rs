//! Shared decode/encode helpers for the four typed Root Metadata Sets
//! (Annex A: [`crate::Preface`], [`crate::Identification`],
//! [`crate::ContentStorage`], [`crate::EssenceContainerData`]).
//!
//! Every typed Set is an **owned** struct (no borrowed lifetime — these are
//! small, KB-scale structures, unlike the essence payload [`broadcast_common::klv::KlvItem`]
//! walks zero-copy) built by decoding known local tags out of a parsed
//! [`crate::LocalSet`] into typed fields, and preserving every other tag
//! (including "dyn"-tagged optional properties this first pass does not
//! individually type — see `private/specs-verified/smpte/st377-1/st377-1.md`'s Scope section) in a `dark`
//! catch-all so nothing is ever silently dropped.

extern crate alloc;

use alloc::vec::Vec;

use crate::error::{Error, Result};
use crate::local_set::{ItemLengthMode, LocalSet, LocalSetItem, StructuralSetKind};
use crate::types::UL_LEN;
use crate::types::{StrongRef, UidBatch, UlBytes, serialize_uid_batch_owned};

/// The two Interchange Object (Annex A.1) properties with a static local
/// tag, common to every Root Metadata Set.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InterchangeObjectFields {
    /// Instance UID (`0x3C0A`) — required on every Set.
    pub instance_uid: UlBytes,
    /// Generation UID (`0x0102`) — optional (and never encoded on
    /// `Identification` per A.3's closing note).
    pub generation_uid: Option<UlBytes>,
    /// Object Class (`0x0101`) — optional.
    pub object_class: Option<UlBytes>,
}

/// Local tag: Instance UID (A.1).
pub const TAG_INSTANCE_UID: u16 = 0x3C0A;
/// Local tag: Generation UID (A.1).
pub const TAG_GENERATION_UID: u16 = 0x0102;
/// Local tag: Object Class (A.1).
pub const TAG_OBJECT_CLASS: u16 = 0x0101;
/// Local tag: Data Definition (B.8), carried by every Structural Component.
pub const TAG_DATA_DEFINITION: u16 = 0x0201;
/// Local tag: Duration (B.8), carried by every Structural Component.
pub const TAG_DURATION: u16 = 0x0202;

impl InterchangeObjectFields {
    /// Decode from a parsed [`LocalSet`]'s items, collecting any of the
    /// three tags it doesn't recognize is not this function's job — the
    /// caller removes the tags it consumes from its own dark-item pass.
    pub fn decode(items: &[LocalSetItem<'_>], set_name: &'static str) -> Result<Self> {
        let instance_uid = UlBytes(get_required_fixed::<UL_LEN>(
            items,
            TAG_INSTANCE_UID,
            "Instance UID",
            set_name,
        )?);
        let generation_uid =
            get_optional_fixed::<UL_LEN>(items, TAG_GENERATION_UID, "Generation UID")?.map(UlBytes);
        let object_class =
            get_optional_fixed::<UL_LEN>(items, TAG_OBJECT_CLASS, "Object Class")?.map(UlBytes);
        Ok(Self {
            instance_uid,
            generation_uid,
            object_class,
        })
    }

    /// Emit this Set's Interchange Object items in canonical order.
    pub fn encode_into(&self, out: &mut Vec<LocalSetOwnedItem>) {
        out.push(LocalSetOwnedItem::fixed(
            TAG_INSTANCE_UID,
            self.instance_uid.0,
        ));
        if let Some(g) = self.generation_uid {
            out.push(LocalSetOwnedItem::fixed(TAG_GENERATION_UID, g.0));
        }
        if let Some(o) = self.object_class {
            out.push(LocalSetOwnedItem::fixed(TAG_OBJECT_CLASS, o.0));
        }
    }
}

/// An owned `{tag, value}` pair, used to build a fresh [`LocalSet`] for
/// serialization (the borrowed [`LocalSetItem`] can't hold bytes owned by
/// the very struct being serialized).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalSetOwnedItem {
    /// The local tag.
    pub tag: u16,
    /// The value bytes.
    pub value: Vec<u8>,
}

impl LocalSetOwnedItem {
    /// Build an owned item from a fixed-size array value.
    #[must_use]
    pub fn fixed<const N: usize>(tag: u16, value: [u8; N]) -> Self {
        LocalSetOwnedItem {
            tag,
            value: value.to_vec(),
        }
    }

    /// Build an owned item from already-owned bytes.
    #[must_use]
    pub fn owned(tag: u16, value: Vec<u8>) -> Self {
        LocalSetOwnedItem { tag, value }
    }
}

/// Fetch a required property's raw bytes, checked to be exactly `N` bytes.
pub fn get_required_fixed<const N: usize>(
    items: &[LocalSetItem<'_>],
    tag: u16,
    name: &'static str,
    set_name: &'static str,
) -> Result<[u8; N]> {
    let value = items.iter().find(|i| i.tag == tag).map(|i| i.value).ok_or(
        Error::MissingRequiredProperty {
            tag,
            name,
            set: set_name,
        },
    )?;
    <[u8; N]>::try_from(value).map_err(|_| Error::InvalidPropertyLength {
        tag,
        name,
        found: value.len(),
        expected: N,
    })
}

/// Fetch an optional property's raw bytes, checked to be exactly `N` bytes
/// if present.
pub fn get_optional_fixed<const N: usize>(
    items: &[LocalSetItem<'_>],
    tag: u16,
    name: &'static str,
) -> Result<Option<[u8; N]>> {
    match items.iter().find(|i| i.tag == tag) {
        None => Ok(None),
        Some(i) => {
            <[u8; N]>::try_from(i.value)
                .map(Some)
                .map_err(|_| Error::InvalidPropertyLength {
                    tag,
                    name,
                    found: i.value.len(),
                    expected: N,
                })
        }
    }
}

/// Fetch a required property's raw bytes (variable length — e.g. a Batch,
/// Array, or UTF-16 string).
pub fn get_required_raw<'a>(
    items: &[LocalSetItem<'a>],
    tag: u16,
    name: &'static str,
    set_name: &'static str,
) -> Result<&'a [u8]> {
    items
        .iter()
        .find(|i| i.tag == tag)
        .map(|i| i.value)
        .ok_or(Error::MissingRequiredProperty {
            tag,
            name,
            set: set_name,
        })
}

/// Fetch an optional property's raw bytes (variable length), if present.
pub fn get_optional_raw<'a>(items: &[LocalSetItem<'a>], tag: u16) -> Option<&'a [u8]> {
    items.iter().find(|i| i.tag == tag).map(|i| i.value)
}

/// Every item's tag NOT in `known_tags`, copied into an owned dark list
/// (round-trip fidelity for properties this crate doesn't individually
/// decode — including every "dyn"-tagged optional property, see
/// `private/specs-verified/smpte/st377-1/st377-1.md`'s Scope section).
pub fn collect_dark(items: &[LocalSetItem<'_>], known_tags: &[u16]) -> Vec<(u16, Vec<u8>)> {
    items
        .iter()
        .filter(|i| !known_tags.contains(&i.tag))
        .map(|i| (i.tag, i.value.to_vec()))
        .collect()
}

/// The wire bytes of an owner's UL Batch property: the exact header the
/// Batch was parsed with when [`UidBatch`] retains one (and it still agrees
/// with `items`), else this crate's canonical header for `items`. The
/// infallible `OwnedItems` contract leaves no error to report for a count
/// over `u32::MAX`, so that case writes the canonical header, as a freshly
/// built batch does.
pub fn batch_bytes(batch: Option<&UidBatch>, items: &[UlBytes]) -> Vec<u8> {
    batch
        .filter(|b| b.items() == items)
        .and_then(|b| b.serialize().ok())
        .unwrap_or_else(|| serialize_uid_batch_owned(items))
}

/// [`batch_bytes`] for a Strong Reference Batch/Array (§4.3) — the wire bytes
/// are identical; the element type differs only in the typed API.
pub fn strong_ref_batch_bytes(batch: Option<&UidBatch>, items: &[StrongRef]) -> Vec<u8> {
    let as_uls: Vec<UlBytes> = items.iter().map(|r| UlBytes(r.0)).collect();
    batch_bytes(batch, &as_uls)
}

/// Largest value a two-byte local length can carry (§9.3): 65535.
const LOCAL_LENGTH_FIELD_MAX: usize = 0xFFFF;

/// Build the final [`LocalSet`]-shaped byte layout for a typed Set: choose
/// [`ItemLengthMode::TwoByte`] unless any item's value exceeds 65535 bytes
/// (§9.3 — BER local length encoding is required in that case), build the
/// Set Key, and hand back `(key, items)` ready for
/// [`LocalSet::serialize_into`] via a temporary borrowed [`LocalSet`].
pub fn finish_owned_set(
    kind: StructuralSetKind,
    mut owned_items: Vec<LocalSetOwnedItem>,
    dark: &[(u16, Vec<u8>)],
) -> (UlBytes, Vec<LocalSetOwnedItem>) {
    for (tag, value) in dark {
        owned_items.push(LocalSetOwnedItem {
            tag: *tag,
            value: value.clone(),
        });
    }
    let mode = if owned_items
        .iter()
        .any(|i| i.value.len() > LOCAL_LENGTH_FIELD_MAX)
    {
        ItemLengthMode::Ber
    } else {
        ItemLengthMode::TwoByte
    };
    (LocalSet::build_key(kind, mode), owned_items)
}

/// Declare the `Serialize` impl every typed Set shares (audit r13-MX-W5).
///
/// One line per Set — `declare_set_serialize!(Ty, StructuralSetKind variant)` —
/// replaces the identical two-method `serialized_len`/`serialize_into` skeleton
/// that was copied into thirteen files (`finish_owned_set` +
/// `serialize_owned_set` with the Set's `StructuralSetKind`), following the
/// workspace `declare_*!` pattern (one list line per type, one place to
/// change the behaviour). The type must provide
/// `fn owned_items(&self) -> Vec<LocalSetOwnedItem>` and a `dark` field of
/// `Vec<(u16, Vec<u8>)>`.
macro_rules! declare_set_serialize {
    ($ty:ty, $kind:ident) => {
        impl ::broadcast_core::Serialize for $ty {
            type Error = $crate::error::Error;

            fn serialized_len(&self) -> usize {
                let (key, items) = $crate::sets::finish_owned_set(
                    $crate::local_set::StructuralSetKind::$kind,
                    self.owned_items(),
                    &self.dark,
                );
                $crate::sets::owned_set_serialized_len(key, &items)
            }

            fn serialize_into(&self, buf: &mut [u8]) -> $crate::error::Result<usize> {
                let (key, items) = $crate::sets::finish_owned_set(
                    $crate::local_set::StructuralSetKind::$kind,
                    self.owned_items(),
                    &self.dark,
                );
                $crate::sets::serialize_owned_set(key, &items, buf)
            }
        }
    };
}
pub(crate) use declare_set_serialize;

/// Serialize `owned_items` under `key` by borrowing each owned item's bytes
/// into a transient [`LocalSet`], then delegating to its `Serialize` impl.
pub fn serialize_owned_set(
    key: UlBytes,
    owned_items: &[LocalSetOwnedItem],
    buf: &mut [u8],
) -> Result<usize> {
    use broadcast_core::Serialize;
    let items = owned_items
        .iter()
        .map(|i| LocalSetItem {
            tag: i.tag,
            value: i.value.as_slice(),
            ..Default::default()
        })
        .collect();
    let set = LocalSet {
        key,
        items,
        ..Default::default()
    };
    set.serialize_into(buf)
}

/// Length [`serialize_owned_set`] will need.
#[must_use]
pub fn owned_set_serialized_len(key: UlBytes, owned_items: &[LocalSetOwnedItem]) -> usize {
    use broadcast_core::Serialize;
    let items = owned_items
        .iter()
        .map(|i| LocalSetItem {
            tag: i.tag,
            value: i.value.as_slice(),
            ..Default::default()
        })
        .collect();
    LocalSet {
        key,
        items,
        ..Default::default()
    }
    .serialized_len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_required_property_names_the_tag_property_and_set() {
        let expected = Error::MissingRequiredProperty {
            tag: 0x3C0A,
            name: "Instance UID",
            set: "Preface",
        };
        assert_eq!(
            get_required_raw(&[], 0x3C0A, "Instance UID", "Preface"),
            Err(expected)
        );
        assert_eq!(
            get_required_fixed::<16>(&[], 0x3C0A, "Instance UID", "Preface"),
            Err(expected)
        );
    }

    /// §9.3: 65535 bytes is the largest value a two-byte local length can
    /// carry, so only 65536 switches the Set to the BER form.
    #[test]
    fn local_length_mode_switches_above_65535() {
        let mode_for = |len: usize| {
            let (key, _) = finish_owned_set(
                StructuralSetKind::Preface,
                alloc::vec![LocalSetOwnedItem::owned(0x1234, alloc::vec![0xAA; len])],
                &[],
            );
            LocalSet {
                key,
                items: alloc::vec::Vec::new(),
                len_size: Default::default(),
            }
            .item_length_mode()
        };
        assert_eq!(mode_for(65_534), ItemLengthMode::TwoByte);
        assert_eq!(mode_for(65_535), ItemLengthMode::TwoByte);
        assert_eq!(mode_for(65_536), ItemLengthMode::Ber);
    }
}
