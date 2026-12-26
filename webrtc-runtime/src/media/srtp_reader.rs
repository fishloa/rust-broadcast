//! The read side of SRTP for one set of keys, with a bound on the SSRCs it
//! keeps state for.
//!
//! An SRTP receiver holds a rollover counter and two replay lists per SSRC
//! (RFC 3711 §3.2.3), and a peer names as many SSRCs as it likes under its own
//! keys. `rtc-srtp` never forgets one, so each SSRC gets a context of its own
//! here, which is dropped with it.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use broadcast_core::wire::Reader;
use bytes::BytesMut;
use rtc_dtls::crypto_provider::RTCCryptoProvider;
use rtc_srtp::context::Context;
use rtc_srtp::option::{srtcp_replay_protection, srtp_replay_protection};
use rtc_srtp::protection_profile::ProtectionProfile;

use crate::error::MediaError;

/// A source silent this long has left the session: five RTCP intervals of the
/// minimum five seconds (RFC 3550 §6.3.5, §6.2).
const SSRC_TIMEOUT: Duration = Duration::from_secs(25);

/// How many SSRCs that lost their place are remembered, for each place: with 64 places 2048, more
/// than a day of a peer that changes its SSRC every minute.
const REMEMBERED_PER_PLACE: usize = 32;

/// Offset of the SSRC in an RTP packet (RFC 3550 §5.1).
const RTP_SSRC_OFFSET: usize = 8;
/// Offset of the sender's SSRC in an RTCP packet (RFC 3550 §6.4.1).
const RTCP_SSRC_OFFSET: usize = 4;

/// Why a packet was not decrypted.
#[derive(Debug)]
pub(super) enum Refusal {
    /// It did not authenticate, or is a replay.
    Packet(MediaError),
    /// Its SSRC has no place: every place is taken, or it lost its place before.
    NoPlace {
        /// The SSRC.
        ssrc: u32,
    },
}

/// The SRTP master key and salt one direction is protected with.
pub(super) struct ReadKeys {
    pub(super) key: Vec<u8>,
    pub(super) salt: Vec<u8>,
    pub(super) profile: ProtectionProfile,
    pub(super) crypto: Arc<dyn RTCCryptoProvider>,
}

struct Source {
    context: Context,
    heard: Instant,
}

/// Decrypts what one peer sends under one set of keys.
pub(super) struct SrtpReader {
    keys: ReadKeys,
    replay_window: usize,
    max_ssrcs: usize,
    sources: HashMap<u32, Source>,
    /// The SSRCs that lost their place, oldest first. Their rollover counts and replay lists are
    /// gone, so a packet of one may be a replay (RFC 3711 §3.3.2) and is not read under these
    /// keys again.
    former: VecDeque<u32>,
    /// The context the next new SSRC takes. A packet that does not
    /// authenticate leaves nothing in it.
    spare: Option<Context>,
}

impl SrtpReader {
    pub(super) fn new(
        keys: ReadKeys,
        replay_window: usize,
        max_ssrcs: usize,
    ) -> Result<Self, MediaError> {
        let mut reader = Self {
            keys,
            replay_window,
            max_ssrcs,
            sources: HashMap::new(),
            former: VecDeque::new(),
            spare: None,
        };
        reader.spare = Some(reader.context()?);
        Ok(reader)
    }

    fn context(&self) -> Result<Context, MediaError> {
        Context::new(
            &self.keys.key,
            &self.keys.salt,
            self.keys.profile,
            Some(srtp_replay_protection(self.replay_window)),
            Some(srtcp_replay_protection(self.replay_window)),
            self.keys.crypto.crypto(),
        )
        .map_err(|e| MediaError::Srtp(format!("build srtp decrypt context: {e}")))
    }

    /// The plaintext of one SRTP or SRTCP packet received at `now`. `announced`
    /// are the SSRCs the peer's SDP names: they always have a place.
    pub(super) fn decrypt(
        &mut self,
        now: Instant,
        announced: &HashSet<u32>,
        is_rtcp: bool,
        packet: &[u8],
    ) -> Result<BytesMut, Refusal> {
        let ssrc = ssrc_of(is_rtcp, packet).map_err(Refusal::Packet)?;
        if let Some(source) = self.sources.get_mut(&ssrc) {
            let plaintext = open(&mut source.context, is_rtcp, packet)?;
            source.heard = now;
            return Ok(plaintext);
        }
        if !announced.contains(&ssrc) && self.former.contains(&ssrc) {
            return Err(Refusal::NoPlace { ssrc });
        }
        let replaced = if self.has_room(ssrc, announced) {
            None
        } else {
            Some(
                self.longest_silent(now, announced)
                    .ok_or(Refusal::NoPlace { ssrc })?,
            )
        };
        let mut context = match self.spare.take() {
            Some(context) => context,
            None => self.context().map_err(Refusal::Packet)?,
        };
        match open(&mut context, is_rtcp, packet) {
            Ok(plaintext) => {
                if let Some(replaced) = replaced {
                    self.forget(replaced);
                }
                self.sources.insert(
                    ssrc,
                    Source {
                        context,
                        heard: now,
                    },
                );
                Ok(plaintext)
            }
            Err(refusal) => {
                self.spare = Some(context);
                Err(refusal)
            }
        }
    }

    fn forget(&mut self, ssrc: u32) {
        self.sources.remove(&ssrc);
        while self.former.len() >= self.max_ssrcs.saturating_mul(REMEMBERED_PER_PLACE) {
            self.former.pop_front();
        }
        self.former.push_back(ssrc);
    }

    fn has_room(&self, ssrc: u32, announced: &HashSet<u32>) -> bool {
        let kept_free = if announced.contains(&ssrc) {
            0
        } else {
            announced
                .iter()
                .filter(|ssrc| !self.sources.contains_key(ssrc))
                .count()
        };
        self.sources.len() + kept_free < self.max_ssrcs
    }

    fn longest_silent(&self, now: Instant, announced: &HashSet<u32>) -> Option<u32> {
        self.sources
            .iter()
            .filter(|(ssrc, source)| {
                !announced.contains(ssrc)
                    && now.saturating_duration_since(source.heard) >= SSRC_TIMEOUT
            })
            .min_by_key(|(_, source)| source.heard)
            .map(|(ssrc, _)| *ssrc)
    }
}

fn ssrc_of(is_rtcp: bool, packet: &[u8]) -> Result<u32, MediaError> {
    let offset = if is_rtcp {
        RTCP_SSRC_OFFSET
    } else {
        RTP_SSRC_OFFSET
    };
    let mut reader = Reader::new(packet);
    reader
        .skip(offset, "srtp header")
        .and_then(|_| reader.u32("srtp ssrc"))
        .map_err(|e| MediaError::Srtp(e.to_string()))
}

fn open(context: &mut Context, is_rtcp: bool, packet: &[u8]) -> Result<BytesMut, Refusal> {
    if is_rtcp {
        context.decrypt_rtcp(packet)
    } else {
        context.decrypt_rtp(packet)
    }
    .map_err(|e| {
        let what = if is_rtcp { "srtcp" } else { "srtp" };
        Refusal::Packet(MediaError::Other(format!("{what} decrypt: {e}")))
    })
}
