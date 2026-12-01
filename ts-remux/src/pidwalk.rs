//! Descriptors that carry a PID, rewritten through their typed form.
//!
//! The set is enumerated from `dvb-si`'s descriptor modules: a field that names a transport PID.
//! `tests/it/descriptor_pid_drift.rs` scans those modules and fails when one gains a PID field this
//! walk does not handle.
//!
//! | Descriptor | Field | `dvb-si` module |
//! |---|---|---|
//! | `CA_descriptor` (0x09) | `CA_PID` | `descriptors/ca.rs` |
//! | `CP_descriptor` (extension 0x02) | `CP_PID` | `descriptors/extension/cp.rs` |
//! | `xait_pid_descriptor` (extension 0x0C) | `xait_PID` | `descriptors/extension/xait_pid.rs` |
//! | `Virtual_segmentation_descriptor` (MPEG-2 extension 0x10) | `boundary_PID` | `descriptors/mpeg2_ext_misc.rs` |
//! | Dolby Vision (0xB0, scoped by a `DOVI` registration descriptor in the same loop) | `dependency_pid` | `descriptors/dovi_video_stream.rs` |
//!
//! Two more descriptors carry a PID but have no scope a stream states: the China caption service
//! descriptor (0x86, `caption_service_pid`) and the AVS3 library reference (0x3E,
//! `ref_library_stream_PEID`). `dvb-si` dispatches them only on an explicit caller opt-in, so a
//! generic stream's tag 0x86 or 0x3E may mean something else. They are passed through unchanged and
//! reported as [`Finding::Scoped`], so a remap that could break them is visible.
//!
//! Spec: ITU-T H.222.0 clause 2.6 (descriptors), ETSI EN 300 468 clause 6.4.3 (CP) and
//! `private/specs-verified/dvb/dvb-si/`.

use alloc::vec::Vec;

use broadcast_core::{Parse, Serialize};
use dvb_si::descriptors::any::DescriptorLoop;
use dvb_si::descriptors::ca::{self, CaDescriptor};
use dvb_si::descriptors::dovi_video_stream::{self, DoviVideoStreamDescriptor};
use dvb_si::descriptors::extension::{self, ExtensionBody, ExtensionDescriptor};
use dvb_si::descriptors::mpeg2_ext_misc::VirtualSegmentationBoundary;
use dvb_si::descriptors::mpeg2_extension::{self, Mpeg2ExtensionBody, Mpeg2ExtensionDescriptor};
use dvb_si::descriptors::{china_caption_service, registration, tuwa_avs3_video};
use mpeg_ts::descriptor_loop::DESCRIPTOR_HEADER_LEN;
use mpeg_ts::pid::Pid;

/// Something a walk could not rewrite faithfully.
#[non_exhaustive]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Finding {
    /// A PID-bearing descriptor whose scope the stream does not state; passed through.
    Scoped {
        /// The `descriptor_tag`.
        tag: u8,
    },
    /// A descriptor of a PID-bearing kind that failed to parse; passed through.
    Unparsed {
        /// The `descriptor_tag`.
        tag: u8,
    },
}

impl Finding {
    /// Label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Scoped { .. } => "scoped descriptor with a PID passed through",
            Self::Unparsed { .. } => "PID-bearing descriptor did not parse",
        }
    }
}
broadcast_core::impl_spec_display!(Finding);

/// A descriptor loop after the walk.
pub(crate) struct Walked {
    pub(crate) bytes: Vec<u8>,
    pub(crate) findings: Vec<Finding>,
}

const HEADER_LEN: usize = DESCRIPTOR_HEADER_LEN;

fn full(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(HEADER_LEN + body.len());
    v.push(tag);
    v.push(u8::try_from(body.len()).unwrap_or(u8::MAX));
    v.extend_from_slice(body);
    v
}

fn pid(f: &mut dyn FnMut(u16) -> u16, p: Pid) -> Pid {
    Pid::from_wire_masked(f(p.value()))
}

/// Walk `src`, calling `f` on every PID a descriptor names and writing back the value it returns.
/// An entry `f` leaves unchanged is copied verbatim, so an identity map is byte-exact.
pub(crate) fn walk(src: &[u8], f: &mut dyn FnMut(u16) -> u16) -> Walked {
    let dvb_loop = DescriptorLoop::new(src);
    let dovi_scope = dvb_loop.raw_tags().any(|(t, b)| {
        t == registration::TAG && b.starts_with(&dovi_video_stream::FORMAT_IDENTIFIER)
    });
    let mut bytes = Vec::with_capacity(src.len());
    let mut findings = Vec::new();
    let mut consumed = 0;
    for (tag, body) in dvb_loop.raw_tags() {
        let original = full(tag, body);
        consumed += original.len();
        let rewritten = match tag {
            ca::TAG => rewrite_ca(&original, f),
            extension::TAG => rewrite_extension(&original, f),
            mpeg2_extension::TAG => rewrite_mpeg2_extension(&original, f),
            dovi_video_stream::TAG if dovi_scope => rewrite_dovi(&original, f),
            china_caption_service::TAG | tuwa_avs3_video::TAG => {
                findings.push(Finding::Scoped { tag });
                Ok(None)
            }
            _ => Ok(None),
        };
        match rewritten {
            Ok(Some(new)) => bytes.extend_from_slice(&new),
            Ok(None) => bytes.extend_from_slice(&original),
            Err(()) => {
                findings.push(Finding::Unparsed { tag });
                bytes.extend_from_slice(&original);
            }
        }
    }
    bytes.extend_from_slice(src.get(consumed..).unwrap_or(&[]));
    Walked { bytes, findings }
}

type Rewrite = Result<Option<Vec<u8>>, ()>;

fn rewrite_ca(original: &[u8], f: &mut dyn FnMut(u16) -> u16) -> Rewrite {
    let mut d = CaDescriptor::parse(original).map_err(|_| ())?;
    let new = pid(f, d.ca_pid);
    if new == d.ca_pid {
        return Ok(None);
    }
    d.ca_pid = new;
    d.try_to_bytes().map(Some).map_err(|_| ())
}

fn rewrite_extension(original: &[u8], f: &mut dyn FnMut(u16) -> u16) -> Rewrite {
    let mut d = ExtensionDescriptor::parse(original).map_err(|_| ())?;
    let changed = match &mut d.body {
        ExtensionBody::Cp(cp) => {
            let new = pid(f, cp.cp_pid);
            let changed = new != cp.cp_pid;
            cp.cp_pid = new;
            changed
        }
        ExtensionBody::XaitPid(x) => {
            let new = f(x.xait_pid);
            let changed = new != x.xait_pid;
            x.xait_pid = new;
            changed
        }
        _ => false,
    };
    if !changed {
        return Ok(None);
    }
    d.try_to_bytes().map(Some).map_err(|_| ())
}

fn rewrite_mpeg2_extension(original: &[u8], f: &mut dyn FnMut(u16) -> u16) -> Rewrite {
    let mut d = Mpeg2ExtensionDescriptor::parse(original).map_err(|_| ())?;
    let mut changed = false;
    if let Mpeg2ExtensionBody::VirtualSegmentation(vs) = &mut d.body
        && let Some(config) = &mut vs.config
    {
        for partition in &mut config.partitions {
            if let VirtualSegmentationBoundary::Reference { boundary_pid, .. } =
                &mut partition.boundary
            {
                let new = f(*boundary_pid);
                changed |= new != *boundary_pid;
                *boundary_pid = new;
            }
        }
    }
    if !changed {
        return Ok(None);
    }
    d.try_to_bytes().map(Some).map_err(|_| ())
}

fn rewrite_dovi(original: &[u8], f: &mut dyn FnMut(u16) -> u16) -> Rewrite {
    let mut d = DoviVideoStreamDescriptor::parse(original).map_err(|_| ())?;
    let Some(p) = d.dependency_pid else {
        return Ok(None);
    };
    let new = f(p);
    if new == p {
        return Ok(None);
    }
    d.dependency_pid = Some(new);
    d.try_to_bytes().map(Some).map_err(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ca_descriptor(pid: u16) -> Vec<u8> {
        let d = CaDescriptor::new(0x0B00, Pid::from_const(pid), &[0xAA]);
        d.try_to_bytes().expect("serialises")
    }

    #[test]
    fn an_identity_map_is_byte_exact() {
        let mut loop_bytes = ca_descriptor(0x0200);
        loop_bytes.extend_from_slice(&[0x52, 0x01, 0x07]);
        let walked = walk(&loop_bytes, &mut |p| p);
        assert_eq!(walked.bytes, loop_bytes);
        assert!(walked.findings.is_empty());
    }

    #[test]
    fn the_ca_pid_is_rewritten_and_other_descriptors_are_kept() {
        let mut loop_bytes = ca_descriptor(0x0200);
        loop_bytes.extend_from_slice(&[0x52, 0x01, 0x07]);
        let walked = walk(&loop_bytes, &mut |p| if p == 0x0200 { 0x0300 } else { p });
        let mut expected = ca_descriptor(0x0300);
        expected.extend_from_slice(&[0x52, 0x01, 0x07]);
        assert_eq!(walked.bytes, expected);
    }

    #[test]
    fn a_scoped_pid_descriptor_is_reported_and_kept() {
        let loop_bytes = [china_caption_service::TAG, 0x01, 0x00];
        let walked = walk(&loop_bytes, &mut |_| 0x0555);
        assert_eq!(walked.bytes, loop_bytes);
        assert_eq!(
            walked.findings,
            alloc::vec![Finding::Scoped {
                tag: china_caption_service::TAG
            }]
        );
    }
}
