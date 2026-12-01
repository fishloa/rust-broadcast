//! Which `seig` sample group entry (ISO/IEC 23001-7) describes a sample's
//! key and IV parameters: the `sbgp`/`sgpd` mapping of ISO/IEC 14496-12:2026
//! §8.9.2 to §8.9.4, at track (`stbl`) and fragment (`traf`) level. The
//! entry's layout is de facto, recorded with its evidence in
//! `private/specs-verified/de-facto/isobmff/seig-sample-encryption-group.md`.

use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::cenc::SampleEncryptionGroupEntry;
use crate::error::{Error, Result};
use crate::sample_groups::{
    GROUPING_TYPE_SEIG, SampleGroupDescriptionBox, SampleToGroupBox, SbgpEntry, SgpdEntry,
};

/// A `traf` `sbgp` index above this names an entry of the fragment's own
/// `sgpd`; this value itself names none (§8.9.4).
const FRAGMENT_LOCAL_BASE: u32 = 0x1_0000;

/// `sgpd` version 1: `default_length` 0 gives every entry its own length.
const SGPD_VERSION_PER_ENTRY_LENGTH: u8 = 1;

/// One container's `seig` grouping: its `sgpd` entries, its `sbgp` runs and
/// the `sgpd`'s default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct KeyGroups {
    entries: Vec<Arc<SampleEncryptionGroupEntry>>,
    /// One past each run's last sample, and the run's
    /// `group_description_index`.
    runs: Vec<(u32, u32)>,
    /// `default_group_description_index` when this container has a `seig`
    /// `sgpd` (0 below version 2, §8.9.3.3).
    default_index: Option<u32>,
}

impl KeyGroups {
    /// The grouping one container states through its `seig` `sgpd` and the
    /// first `seig` `sbgp`; `None` when it states neither.
    pub(crate) fn new(
        sgpd: Option<SampleGroupDescriptionBox>,
        sbgp: Option<SampleToGroupBox>,
    ) -> Result<Option<Self>> {
        if sgpd.is_none() && sbgp.is_none() {
            return Ok(None);
        }
        let mut groups = Self::default();
        if let Some(sgpd) = sgpd {
            groups.default_index = Some(sgpd.default_group_description_index.unwrap_or(0));
            for entry in &sgpd.entries {
                let SgpdEntry::Unknown(bytes) = entry else {
                    return Err(Error::InvalidInput("seig sgpd entry is not a seig entry"));
                };
                groups
                    .entries
                    .push(Arc::new(SampleEncryptionGroupEntry::parse(bytes)?));
            }
        }
        if let Some(sbgp) = sbgp {
            let mut end = 0u32;
            for entry in &sbgp.entries {
                end = end
                    .checked_add(entry.sample_count)
                    .ok_or(Error::InvalidInput("seig sbgp sample counts overflow"))?;
                groups.runs.push((end, entry.group_description_index));
            }
        }
        Ok(Some(groups))
    }

    /// The `seig` grouping among `stbl`-style children: whole `sgpd`/`sbgp`
    /// boxes, header included.
    pub(crate) fn from_boxes<'a>(boxes: impl Iterator<Item = &'a [u8]>) -> Result<Option<Self>> {
        let mut sgpd = None;
        let mut sbgp = None;
        for bytes in boxes {
            let Some(fourcc) =
                bytes.get(crate::box_types::BOX_TYPE_OFFSET..crate::box_types::BOX_HEADER_MIN_SIZE)
            else {
                continue;
            };
            if fourcc == b"sgpd" && sgpd.is_none() {
                let parsed = <SampleGroupDescriptionBox as broadcast_core::Parse>::parse(bytes)?;
                if parsed.grouping_type == GROUPING_TYPE_SEIG {
                    sgpd = Some(parsed);
                }
            } else if fourcc == b"sbgp" && sbgp.is_none() {
                let parsed = <SampleToGroupBox as broadcast_core::Parse>::parse(bytes)?;
                if parsed.grouping_type == GROUPING_TYPE_SEIG {
                    sbgp = Some(parsed);
                }
            }
        }
        Self::new(sgpd, sbgp)
    }

    /// The `seig` grouping among `traf`-style children: `sgpd`/`sbgp` bodies,
    /// after the box header.
    pub(crate) fn from_bodies<'a>(
        bodies: impl Iterator<Item = ([u8; crate::box_types::BOX_TYPE_SIZE], &'a [u8])>,
    ) -> Result<Option<Self>> {
        let mut sgpd = None;
        let mut sbgp = None;
        for (fourcc, body) in bodies {
            if fourcc == *b"sgpd" && sgpd.is_none() {
                let parsed = SampleGroupDescriptionBox::parse_body(body)?;
                if parsed.grouping_type == GROUPING_TYPE_SEIG {
                    sgpd = Some(parsed);
                }
            } else if fourcc == *b"sbgp" && sbgp.is_none() {
                let parsed = SampleToGroupBox::parse_body(body)?;
                if parsed.grouping_type == GROUPING_TYPE_SEIG {
                    sbgp = Some(parsed);
                }
            }
        }
        Self::new(sgpd, sbgp)
    }

    /// The container's `seig` entries, in `sgpd` order.
    pub(crate) fn entries(&self) -> &[Arc<SampleEncryptionGroupEntry>] {
        &self.entries
    }

    /// The `group_description_index` the `sbgp` maps `sample` to, `None` past
    /// its last run.
    fn mapped(&self, sample: u32) -> Option<u32> {
        let run = self.runs.partition_point(|&(end, _)| end <= sample);
        self.runs.get(run).map(|&(_, index)| index)
    }
}

/// The `sgpd`/`sbgp` pair of one `traf` that states `samples`' key rotation:
/// each distinct entry once in first-seen order, every run of samples mapped by
/// fragment-local index (§8.9.4), index 0 for a sample the track's `tenc`
/// covers. `None` when no sample is in a group.
pub(crate) fn fragment_boxes(
    samples: &[Option<Arc<SampleEncryptionGroupEntry>>],
) -> Result<Option<(SampleGroupDescriptionBox, SampleToGroupBox)>> {
    let mut distinct: Vec<&Arc<SampleEncryptionGroupEntry>> = Vec::new();
    let mut runs: Vec<SbgpEntry> = Vec::new();
    for sample in samples {
        let index = match sample {
            None => 0,
            Some(entry) => {
                let position = match distinct.iter().position(|seen| **seen == *entry) {
                    Some(position) => position,
                    None => {
                        distinct.push(entry);
                        distinct.len() - 1
                    }
                };
                FRAGMENT_LOCAL_BASE
                    + 1
                    + broadcast_core::len::fit_u32(position, "seig sgpd entry count")?
            }
        };
        match runs.last_mut() {
            Some(run) if run.group_description_index == index => run.sample_count += 1,
            _ => runs.push(SbgpEntry {
                sample_count: 1,
                group_description_index: index,
            }),
        }
    }
    if distinct.is_empty() {
        return Ok(None);
    }
    let entries = distinct
        .into_iter()
        .map(|entry| {
            let mut bytes = alloc::vec![0u8; broadcast_core::Serialize::serialized_len(&**entry)];
            broadcast_core::Serialize::serialize_into(&**entry, &mut bytes)?;
            Ok(SgpdEntry::Unknown(bytes))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(Some((
        SampleGroupDescriptionBox {
            version: SGPD_VERSION_PER_ENTRY_LENGTH,
            flags: 0,
            grouping_type: GROUPING_TYPE_SEIG,
            default_length: 0,
            default_group_description_index: None,
            entries,
        },
        SampleToGroupBox {
            version: 0,
            flags: 0,
            grouping_type: GROUPING_TYPE_SEIG,
            grouping_type_parameter: None,
            entries: runs,
        },
    )))
}

/// The `seig` entry of track sample `sample` (zero-based, in the `stbl`), or
/// `None` when it belongs to no `seig` group and the track's `tenc` applies.
///
/// The `stbl` `sbgp` maps the sample; one no run covers takes the `stbl`
/// `sgpd` default (§8.9.3).
pub(crate) fn entry_for(
    sample: u32,
    track: Option<&KeyGroups>,
) -> Result<Option<&Arc<SampleEncryptionGroupEntry>>> {
    let index = track
        .and_then(|groups| groups.mapped(sample).or(groups.default_index))
        .unwrap_or(0);
    named(index, None, track)
}

/// The `seig` entry of fragment sample `sample` (zero-based, in its `traf`),
/// or `None` when it belongs to no `seig` group and the track's `tenc`
/// applies.
///
/// Only the `traf`'s own `sbgp` maps a fragment sample; the `stbl` runs
/// number the track's samples, not the fragment's. An uncovered sample takes
/// the `traf` `sgpd` default, else the `stbl` one. An index above 0x10000
/// names the fragment's own entries, any other index the track's (§8.9.4).
pub(crate) fn fragment_entry_for<'a>(
    sample: u32,
    fragment: Option<&'a KeyGroups>,
    track: Option<&'a KeyGroups>,
) -> Result<Option<&'a Arc<SampleEncryptionGroupEntry>>> {
    let index = fragment
        .and_then(|groups| groups.mapped(sample))
        .or_else(|| fragment.and_then(|groups| groups.default_index))
        .or_else(|| track.and_then(|groups| groups.default_index))
        .unwrap_or(0);
    if index == FRAGMENT_LOCAL_BASE {
        return Ok(None);
    }
    named(index, fragment, track)
}

/// The entry a `group_description_index` names: 0 is none, above 0x10000 the
/// fragment's own `sgpd`, otherwise the track's.
fn named<'a>(
    index: u32,
    fragment: Option<&'a KeyGroups>,
    track: Option<&'a KeyGroups>,
) -> Result<Option<&'a Arc<SampleEncryptionGroupEntry>>> {
    if index == 0 {
        return Ok(None);
    }
    let (entries, position) = match fragment {
        Some(groups) if index > FRAGMENT_LOCAL_BASE => {
            (groups.entries(), index - FRAGMENT_LOCAL_BASE - 1)
        }
        _ => (track.map_or(&[][..], KeyGroups::entries), index - 1),
    };
    usize::try_from(position)
        .ok()
        .and_then(|position| entries.get(position))
        .map(Some)
        .ok_or(Error::InvalidInput(
            "seig group_description_index names no sgpd entry",
        ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample_groups::SbgpEntry;

    fn entry(kid: u8) -> SampleEncryptionGroupEntry {
        SampleEncryptionGroupEntry::new(0, 0, 1, 8, [kid; 16], None)
    }

    fn sgpd(kids: &[u8], default: Option<u32>) -> SampleGroupDescriptionBox {
        SampleGroupDescriptionBox {
            version: if default.is_some() { 2 } else { 1 },
            flags: 0,
            grouping_type: GROUPING_TYPE_SEIG,
            default_length: 20,
            default_group_description_index: default,
            entries: kids
                .iter()
                .map(|&kid| {
                    let entry = entry(kid);
                    let mut bytes =
                        alloc::vec![0u8; broadcast_core::Serialize::serialized_len(&entry)];
                    broadcast_core::Serialize::serialize_into(&entry, &mut bytes).expect("entry");
                    SgpdEntry::Unknown(bytes)
                })
                .collect(),
        }
    }

    fn sbgp(runs: &[(u32, u32)]) -> SampleToGroupBox {
        SampleToGroupBox {
            version: 0,
            flags: 0,
            grouping_type: GROUPING_TYPE_SEIG,
            grouping_type_parameter: None,
            entries: runs
                .iter()
                .map(|&(sample_count, group_description_index)| SbgpEntry {
                    sample_count,
                    group_description_index,
                })
                .collect(),
        }
    }

    fn kid_of(found: Option<&Arc<SampleEncryptionGroupEntry>>) -> Option<u8> {
        found.map(|entry| entry.kid()[0])
    }

    #[test]
    fn track_runs_name_track_entries_and_index_zero_is_no_group() {
        let track = KeyGroups::new(
            Some(sgpd(&[7, 9], None)),
            Some(sbgp(&[(2, 1), (1, 0), (2, 2)])),
        )
        .expect("groups")
        .expect("some");
        let kids: Vec<_> = (0..6)
            .map(|sample| kid_of(entry_for(sample, Some(&track)).expect("resolves")))
            .collect();
        assert_eq!(kids, [Some(7), Some(7), None, Some(9), Some(9), None]);
    }

    #[test]
    fn fragment_indexes_above_0x10000_name_the_fragment_entries() {
        let track = KeyGroups::new(Some(sgpd(&[7], Some(1))), None)
            .expect("groups")
            .expect("some");
        let fragment = KeyGroups::new(
            Some(sgpd(&[3, 4], None)),
            Some(sbgp(&[(1, 0x1_0002), (1, 1), (1, 0x1_0000)])),
        )
        .expect("groups")
        .expect("some");
        let kids: Vec<_> = (0..4)
            .map(|sample| {
                kid_of(fragment_entry_for(sample, Some(&fragment), Some(&track)).expect("resolves"))
            })
            .collect();
        assert_eq!(kids, [Some(4), Some(7), None, None]);
    }

    #[test]
    fn an_uncovered_fragment_sample_takes_the_track_default() {
        let track = KeyGroups::new(Some(sgpd(&[7, 8], Some(2))), None)
            .expect("groups")
            .expect("some");
        let fragment = KeyGroups::new(None, Some(sbgp(&[(1, 1)])))
            .expect("groups")
            .expect("some");
        assert_eq!(
            kid_of(fragment_entry_for(1, Some(&fragment), Some(&track)).expect("resolves")),
            Some(8)
        );
    }

    #[test]
    fn an_index_past_the_entries_is_an_error() {
        let track = KeyGroups::new(Some(sgpd(&[7], None)), Some(sbgp(&[(1, 2)])))
            .expect("groups")
            .expect("some");
        assert!(entry_for(0, Some(&track)).is_err());
    }

    #[test]
    fn a_fragment_sample_never_takes_a_track_run() {
        let track = KeyGroups::new(Some(sgpd(&[7, 8], Some(2))), Some(sbgp(&[(1, 1), (5, 9)])))
            .expect("groups")
            .expect("some");
        let kids: Vec<_> = (0..4)
            .map(|sample| kid_of(fragment_entry_for(sample, None, Some(&track)).expect("resolves")))
            .collect();
        assert_eq!(kids, [Some(8); 4]);
    }

    #[test]
    fn written_fragment_boxes_read_back_to_the_same_per_sample_entries() {
        let a = Arc::new(entry(7));
        let b = Arc::new(entry(9));
        let samples = [
            Some(a.clone()),
            Some(a.clone()),
            None,
            Some(b.clone()),
            Some(a.clone()),
        ];
        let (sgpd, sbgp) = fragment_boxes(&samples).expect("boxes").expect("some");
        assert_eq!(sgpd.entries.len(), 2, "each distinct entry once");
        assert_eq!(
            sbgp.entries
                .iter()
                .map(|run| run.sample_count)
                .collect::<Vec<_>>(),
            [2, 1, 1, 1]
        );
        let mut sgpd_bytes = alloc::vec![0u8; broadcast_core::Serialize::serialized_len(&sgpd)];
        broadcast_core::Serialize::serialize_into(&sgpd, &mut sgpd_bytes).expect("sgpd");
        let mut sbgp_bytes = alloc::vec![0u8; broadcast_core::Serialize::serialized_len(&sbgp)];
        broadcast_core::Serialize::serialize_into(&sbgp, &mut sbgp_bytes).expect("sbgp");
        let fragment = KeyGroups::from_bodies(
            [
                (
                    *b"sgpd",
                    &sgpd_bytes[crate::box_types::BOX_HEADER_MIN_SIZE..],
                ),
                (
                    *b"sbgp",
                    &sbgp_bytes[crate::box_types::BOX_HEADER_MIN_SIZE..],
                ),
            ]
            .into_iter(),
        )
        .expect("groups")
        .expect("some");
        for (index, expected) in samples.iter().enumerate() {
            let found = fragment_entry_for(index as u32, Some(&fragment), None).expect("resolves");
            assert_eq!(found.map(|entry| &**entry), expected.as_deref());
        }
    }

    #[test]
    fn a_fragment_without_a_grouped_sample_has_no_boxes() {
        assert!(fragment_boxes(&[None, None]).expect("boxes").is_none());
    }
}
