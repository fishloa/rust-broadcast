//! [`media_plane::PushEgress`] over a [`PushTransport`] (issue #942).
//!
//! # The finding this closes
//!
//! Issue #942 asked whether `media-plane`'s `PushEgress` and this crate's
//! own [`PushTransport`] are duplicate abstractions for the same job.
//! Reading both before writing this module says no — they are two
//! different layers that compose, not two implementations of one layer:
//!
//! - [`PushEgress`] is the **sample-to-wire-message** layer: negotiate which
//!   tracks a container format can carry, mux one drained sample into that
//!   format's native messages. It is deliberately **synchronous** (`send`
//!   returns `Result<(), Self::Error>` directly, no `Future`) — see its own
//!   module doc, "`poll_transmit` mirrors `IngestSession::poll_transmit`
//!   exactly": outbound bytes are *produced* sans-IO and *drained* by an
//!   external caller, the same split every ingest session in this crate
//!   already draws between parsing (sans-IO) and the real socket read/write
//!   (an async driver loop it does not own).
//! - [`PushTransport`] is that external driver's **byte/socket** layer: real
//!   `connect`/`send`/`close` over a live `TcpStream`. It has to be async —
//!   there is a real socket underneath every implementor (SRT/RTMP/RTSP).
//!
//! [`PushTransportEgress`] is the seam: it owns a `T: PushTransport` and
//! implements `PushEgress` over it by routing every sample through the
//! transport's per-connection muxer ([`PushTransport::media_muxer`]) and
//! queuing the resulting wire messages rather than writing them itself.
//! [`PushTransportEgress::flush_transmit`] is the async half a driving loop
//! (`crate::push::drive_push`) calls once per iteration to actually push
//! those queued messages out over `T`. A caller that drives the queue itself
//! pops each message with [`PushEgress::poll_transmit`] and writes it with
//! [`PushTransport::write_message`], the same write path `flush_transmit`
//! uses, where an RTP transport stamps it.
//!
//! # Encoded-frame ordering is load-bearing (I3)
//!
//! An RTMP message is chunk-stream-framed relative to the previous message on
//! its chunk stream, so once the connection muxer has produced a frame, that
//! frame must be written **in order** and **exactly once** — a
//! dropped, reordered or half-written frame leaves the peer's chunk-header
//! state disagreeing with the sender's, i.e. a corrupt stream rather than a
//! clean error. `outbound` is therefore a strict FIFO: [`PushEgress::send`]
//! only appends, [`Self::flush_transmit`] and [`PushEgress::poll_transmit`]
//! only pop the front, and
//! [`Self::flush_transmit`] awaits [`PushTransport::write_message`] (which
//! writes verbatim — see that method) for each popped message before popping
//! the next. A write that fails mid-flush returns
//! [`FlushOutcome::Failed`], which `drive_push` turns into a connection
//! teardown that discards the transport (and its queue) **together** — so a
//! later frame is never written on a connection whose header state the peer
//! did not see.
//!
//! # Where the codec-refusal vocabulary moved
//!
//! `push::rtmp::RtmpTransport` used to decide "can I carry this track" via
//! its own private `is_flv_codec` predicate, checked ad-hoc in both `setup`
//! (hard error if *nothing* is carriable) and its batch path (warn once, then
//! silently exclude, if only *some* tracks are). [`PushTransport::
//! supports_codec`] is now the one predicate (RTMP overrides it; SRT/RTSP
//! keep TS's broad default); [`PushTransportEgress::negotiate`]/
//! [`renegotiate`](PushEgress::renegotiate) are the one structured place
//! that predicate is applied, returning:
//!
//! - [`NegotiationOutcome::Error`] when the proposed set has **no**
//!   carriable track at all — the offer itself is unsatisfiable, matching
//!   what `RtmpTransport::setup` used to return as a hard connect-time
//!   error.
//! - [`NegotiationOutcome::Accepted`] with a [`TrackSelection`] naming
//!   exactly the carriable subset, when at least one track is — the
//!   selection itself *is* the structured "some tracks were excluded"
//!   signal a caller can diff against the proposal and log once, replacing
//!   `RtmpTransport`'s own `warned_refused_tracks` flag.
//! - [`NegotiationOutcome::Refused`] from `renegotiate` only, when the
//!   *proposed* carriable subset differs from what was already accepted —
//!   once a connection has committed to a track selection (RTMP: sequence
//!   headers already sent for it), changing which tracks are carried
//!   requires the caller to notice and truthfully refuse (issue #781) rather
//!   than silently carrying an uninitialised new track or dropping a
//!   previously-carried one. A carried video or audio track that another one
//!   replaces is an `Error` instead: the caller reconnects with the new set.

use broadcast_core::ids::TrackId;
use std::collections::VecDeque;

use bytes::Bytes;
use media_plane::egress::{NegotiationOutcome, PushEgress, TrackSelection};
use media_plane::trunk::SampleCursorItem;
use transmux::ir::TrackSpec;
use transmux::segmenter::MediaPreference;

use crate::push::{MuxError, PushTransport, SendMediaError, WriteOutcome};

/// [`PushEgress`] over an owned `T: PushTransport` — see the module doc.
pub struct PushTransportEgress<T: PushTransport> {
    transport: T,
    /// The currently-accepted selection (empty until the first successful
    /// `negotiate`).
    selection: TrackSelection,
    /// The full [`TrackSpec`]s backing `selection`, in the same order —
    /// `send` looks a drained item's spec up here to decide whether its track
    /// is carried.
    specs: Vec<TrackSpec>,
    /// Set once the first `negotiate` accepts a selection — governs whether
    /// `renegotiate` may still freely adopt a changed proposal (see the
    /// module doc's `Refused` bullet).
    committed: bool,
    /// Encoded wire messages [`PushEgress::send`] has queued, awaiting
    /// [`Self::flush_transmit`].
    outbound: VecDeque<Bytes>,
    /// `true` from the first accepted `negotiate` until the first video sync
    /// sample is seen (audit r07-W17): a (re)connect lands mid-GOP, and a
    /// receiver handed non-IDR slices first shows garbage / fails to start.
    /// Every sample before that first sync sample is dropped (all tracks, so
    /// audio does not run ahead of video). Never set when the selection has no
    /// video track.
    sync_gate: transmux::live_join::SyncGate,
    /// Samples offered for a track outside the negotiated selection, dropped
    /// by [`PushEgress::send`].
    unselected_samples: u64,
    /// Payload bytes [`Self::flush_transmit`] has written successfully over
    /// the transport, for [`crate::push::PushMetrics::bytes_sent`].
    bytes_sent: u64,
    /// A write began and did not finish (cancelled, timed out or failed
    /// part-way): what the transport put on the wire ends mid-message.
    write_cut_off: bool,
}

///How a [`PushTransportEgress::flush_transmit_bounded`] ended.
#[derive(Debug)]
pub(crate) enum FlushOutcome {
    /// Everything queued was written.
    Flushed,
    /// The cancellation token fired first.
    Cancelled,
    /// The write did not finish within the limit (a stalled peer).
    TimedOut,
    /// The transport reported a write failure.
    Failed(MuxError),
    /// The connection's muxer failed to drain what it had ready: its state is
    /// no longer known, so the connection is not reported as flushed.
    MuxFailed(SendMediaError),
}

impl<T: PushTransport> PushTransportEgress<T> {
    /// Wrap an already-connected `transport`. A proposed track set with no carriable track at all
    /// is [`MuxError::NoCarriableTrack`] from both `negotiate` and `renegotiate`.
    pub fn new(transport: T) -> Self {
        PushTransportEgress {
            transport,
            selection: TrackSelection::new(Vec::new()),
            specs: Vec::new(),
            committed: false,
            outbound: VecDeque::new(),
            sync_gate: transmux::live_join::SyncGate::new(false),
            unselected_samples: 0,
            bytes_sent: 0,
            write_cut_off: false,
        }
    }

    /// How many samples [`PushEgress::send`] dropped because their track is
    /// not in the negotiated selection.
    pub fn unselected_samples(&self) -> u64 {
        self.unselected_samples
    }

    /// Payload bytes this adapter has written over its transport.
    pub fn bytes_sent(&self) -> u64 {
        self.bytes_sent
    }

    /// The [`TrackSpec`]s currently selected (the last `Accepted` outcome) —
    /// what a driving loop passes to [`PushTransport::setup`] after a
    /// successful [`PushEgress::negotiate`].
    pub fn selected_tracks(&self) -> &[TrackSpec] {
        &self.specs
    }

    /// Tear the transport down and hand it back — mirrors
    /// [`PushTransport::close`], exposed here since [`PushEgress`] itself
    /// has no teardown method (a driving loop that owns this adapter reaches
    /// through to the transport for lifecycle calls `PushEgress` doesn't
    /// model: `connect`/`setup`/`close`).
    pub fn transport_mut(&mut self) -> &mut T {
        &mut self.transport
    }

    /// Drains every wire message [`PushEgress::send`] has queued and
    /// actually writes each one out over
    /// the real transport, via [`PushTransport::write_message`] (**not**
    /// [`PushTransport::send`] — `send`'s contract is "frame this payload",
    /// which would double-frame what the connection muxer already produced;
    /// see that method's own doc) — the async half of
    /// this adapter, called once per driving-loop iteration after a batch
    /// of `send` calls (see the module doc for why `PushEgress::send`
    /// itself cannot do this: it is synchronous). It first queues what the
    /// muxer has ready ([`Self::drain_ready`]), never what its decode-order
    /// hold still keeps.
    pub async fn flush_transmit(&mut self) -> Result<(), SendMediaError> {
        self.drain_ready()?;
        while let Some(message) = self.outbound.front() {
            let message = message.clone();
            self.write_cut_off = !self.transport.resumes_interrupted_writes();
            self.transport
                .write_message(&message)
                .await
                .map_err(|e| SendMediaError::Transport(Box::new(e)))?;
            self.write_cut_off = false;
            self.outbound.pop_front();
            self.bytes_sent = self.bytes_sent.saturating_add(message.len() as u64);
        }
        Ok(())
    }

    /// Whether a write began and never finished (its future was cancelled or
    /// timed out, or the transport failed part-way) on a transport that cannot
    /// resume it ([`PushTransport::resumes_interrupted_writes`]): the peer's
    /// view of the stream ends mid-message, so nothing more may be written
    /// after it. A resumable write (UDP/RTP: whole datagrams, the unsent ones
    /// kept pending) never cuts the stream off.
    pub fn write_cut_off(&self) -> bool {
        self.write_cut_off
    }

    /// Queue every wire message the transport's muxer can emit without giving
    /// up its decode-order hold ([`MediaMuxer::drain_ready`](crate::push::MediaMuxer::drain_ready)); the samples it
    /// holds wait for the next sample of the track that may precede them.
    pub fn drain_ready(&mut self) -> Result<(), SendMediaError> {
        if let Some(muxer) = self.transport.media_muxer() {
            let messages = muxer.drain_ready()?;
            self.outbound.extend(messages);
        }
        Ok(())
    }

    /// The stream ended: queue everything the transport's muxer still holds
    /// ([`MediaMuxer::finish`](crate::push::MediaMuxer::finish)) for [`Self::flush_transmit`].
    pub fn finish(&mut self) -> Result<(), SendMediaError> {
        if let Some(muxer) = self.transport.media_muxer() {
            let messages = muxer.finish()?;
            self.outbound.extend(messages);
        }
        Ok(())
    }

    /// [`Self::flush_transmit`], but bounded: ends early when `cancel` fires
    /// and gives up after `limit`. A transport write can block indefinitely
    /// on a live peer that keeps the connection up but stops consuming
    /// (SRT's `send` waits for flow-window room), and a driving loop that
    /// only polled its cancellation token between passes would then never
    /// notice a shutdown.
    pub(crate) async fn flush_transmit_bounded(
        &mut self,
        cancel: &tokio_util::sync::CancellationToken,
        limit: std::time::Duration,
    ) -> FlushOutcome {
        match self.drain_ready() {
            Ok(()) => {}
            Err(SendMediaError::Transport(err)) => {
                return FlushOutcome::Failed(MuxError::Transport(err));
            }
            Err(err) => return FlushOutcome::MuxFailed(err),
        }
        while let Some(message) = self.outbound.front() {
            let message = message.clone();
            self.write_cut_off = !self.transport.resumes_interrupted_writes();
            let outcome = tokio::select! {
                () = cancel.cancelled() => return FlushOutcome::Cancelled,
                outcome = self.transport.write_message_within(&message, limit) => outcome,
            };
            match outcome {
                WriteOutcome::Written => {
                    self.write_cut_off = false;
                    self.outbound.pop_front();
                    self.bytes_sent = self.bytes_sent.saturating_add(message.len() as u64);
                }
                WriteOutcome::TimedOut => return FlushOutcome::TimedOut,
                WriteOutcome::Failed(error) => {
                    return FlushOutcome::Failed(MuxError::Transport(Box::new(error)));
                }
            }
        }
        FlushOutcome::Flushed
    }

    /// `tracks` filtered to what `self.transport` can carry — the one
    /// predicate `negotiate`/`renegotiate` both apply (see the module doc's
    /// "Where the codec-refusal vocabulary moved" section).
    fn carriable(&self, tracks: &[TrackSpec]) -> Vec<TrackSpec> {
        tracks
            .iter()
            .filter(|t| self.transport.supports_codec(&t.config))
            .cloned()
            .collect()
    }

    /// Whether `tracks` has a new video or audio track where a carried one is
    /// gone, so that going on would never carry that media again.
    fn is_replaced_by(&self, tracks: &[TrackSpec]) -> bool {
        let is_in = |set: &[TrackSpec], spec: &TrackSpec| {
            set.iter().any(|t| t.track_id == spec.track_id)
        };
        let kind = |spec: &TrackSpec| MediaPreference::of(&spec.config);
        let mut gone = self
            .specs
            .iter()
            .filter(|old| kind(old) != MediaPreference::Other && !is_in(tracks, old));
        gone.any(|old| {
            tracks
                .iter()
                .any(|new| !is_in(&self.specs, new) && kind(new) == kind(old))
        })
    }
}

impl<T: PushTransport> PushEgress for PushTransportEgress<T> {
    type Error = SendMediaError;

    fn negotiate(&mut self, tracks: &[TrackSpec]) -> NegotiationOutcome<Self::Error> {
        let carriable = self.carriable(tracks);
        if carriable.is_empty() {
            return NegotiationOutcome::Error(SendMediaError::Mux(MuxError::NoCarriableTrack));
        }
        self.selection = TrackSelection::new(carriable.iter().map(|t| t.track_id).collect());
        self.sync_gate =
            transmux::live_join::SyncGate::new(carriable.iter().any(|t| t.config.is_video()));
        self.specs = carriable;
        if let Some(muxer) = self.transport.media_muxer()
            && let Err(error) = muxer.set_tracks(&self.specs)
        {
            return NegotiationOutcome::Error(error);
        }
        self.committed = true;
        NegotiationOutcome::Accepted(self.selection.clone())
    }

    /// A carried track that is replaced by another of its media type ends the
    /// connection ([`MuxError::TrackReplaced`]): the next one announces the
    /// new set.
    ///
    /// See the module doc's `Refused` bullet: once `committed`, a proposed
    /// carriable subset that differs from what is already selected is a
    /// truthful refusal (issue #781), not a silent re-adoption — the
    /// selection this adapter keeps carrying is whichever one was last
    /// `Accepted`. A proposal whose carriable subset is *unchanged* (e.g. an
    /// unrelated track's config was updated, or a non-carriable track came
    /// and went) is accepted trivially, since nothing about what this
    /// output actually carries would change.
    fn renegotiate(&mut self, tracks: &[TrackSpec]) -> NegotiationOutcome<Self::Error> {
        let carriable = self.carriable(tracks);
        if carriable.is_empty() {
            return NegotiationOutcome::Error(SendMediaError::Mux(MuxError::NoCarriableTrack));
        }
        let proposed_ids: Vec<TrackId> = carriable.iter().map(|t| t.track_id).collect();
        if self.committed && self.is_replaced_by(&carriable) {
            return NegotiationOutcome::Error(SendMediaError::Mux(MuxError::TrackReplaced));
        }
        if self.committed && proposed_ids != self.selection.track_ids {
            return NegotiationOutcome::Refused {
                reason: "already publishing; cannot change the carried track set mid-session",
            };
        }
        self.selection = TrackSelection::new(proposed_ids);
        self.specs = carriable;
        if let Some(muxer) = self.transport.media_muxer()
            && let Err(error) = muxer.set_tracks(&self.specs)
        {
            return NegotiationOutcome::Error(error);
        }
        self.committed = true;
        NegotiationOutcome::Accepted(self.selection.clone())
    }

    /// Encoding one drained sample through the transport's
    /// [`PushTransport::media_muxer`], queuing the resulting wire messages
    /// (sans-IO) for
    /// [`Self::flush_transmit`] to actually send. A track not in the current
    /// selection (excluded by negotiation, or dropped by a since-refused
    /// `renegotiate`) is silently skipped — exclusion was already reported
    /// structurally when it was decided, not new data loss each time a sample
    /// for it arrives. A [`SampleCursorItem::Lagged`]/`Degraded` loss report
    /// has no sample to encode; logging it here (rather than truly ignoring
    /// it, per this method's own trait contract) is this adapter's reaction.
    fn send(&mut self, item: &SampleCursorItem) -> Result<(), Self::Error> {
        let (track_id, sample) = match item {
            SampleCursorItem::Timed { track_id, sample }
            | SampleCursorItem::Sparse { track_id, sample } => (*track_id, sample.clone()),
            SampleCursorItem::Lagged { skipped } => {
                tracing::warn!(skipped, "push egress cursor lagged; samples were dropped");
                return Ok(());
            }
            SampleCursorItem::Degraded { skipped } => {
                tracing::warn!(
                    skipped,
                    "push egress cursor degraded (sparse-ring eviction); consumer state may be stale"
                );
                return Ok(());
            }
            SampleCursorItem::Discontinuity => {
                let Some(muxer) = self.transport.media_muxer() else {
                    return Err(SendMediaError::Mux(MuxError::NoMuxer));
                };
                self.outbound.extend(muxer.discontinuity()?);
                return Ok(());
            }
            // `#[non_exhaustive]`: a future cursor item this adapter has no
            // reaction to yet is treated as nothing to encode this call,
            // exactly like `crate::push::drive_push`'s own `_ => {}` arm.
            _ => return Ok(()),
        };
        let Some((carried_video, _timescale)) = self
            .specs
            .iter()
            .find(|s| s.track_id == track_id)
            .map(|s| (s.config.is_video(), s.timescale))
        else {
            self.unselected_samples = self.unselected_samples.saturating_add(1);
            tracing::warn!(
                track = track_id.value(),
                "push egress dropped a sample for a track outside the negotiated selection"
            );
            return Ok(());
        };
        if !self.sync_gate.admit(carried_video, sample.flags.is_sync) {
            return Ok(());
        }
        // The connection's muxer frames this sample directly, one message at a
        // time: no batch is built for it.
        let Some(muxer) = self.transport.media_muxer() else {
            return Err(SendMediaError::Mux(MuxError::NoMuxer));
        };
        self.outbound
            .extend(muxer.encode_sample(track_id, &sample)?);
        Ok(())
    }

    /// Pop the oldest queued wire message. It is still unstamped TS (or
    /// FLV) bytes: write it with [`PushTransport::write_message`] on
    /// [`Self::transport_mut`], the path [`Self::flush_transmit`] takes,
    /// before popping the next.
    fn poll_transmit(&mut self) -> Option<Bytes> {
        self.outbound.pop_front()
    }
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod tests {
    use super::*;
    use async_trait::async_trait;

    use test_harness::values::timescale;
    use transmux::CodecConfig;
    use transmux::ir::DataIdentity;

    /// A fake per-connection muxer producing a fixed set of wire messages per
    /// sample — enough to test [`PushTransportEgress`] without a real protocol.
    struct TestMuxer(&'static [&'static [u8]]);

    impl Default for TestMuxer {
        fn default() -> Self {
            Self(&[b"m"])
        }
    }

    impl crate::push::MediaMuxer for TestMuxer {
        fn set_tracks(&mut self, _tracks: &[TrackSpec]) -> Result<(), SendMediaError> {
            Ok(())
        }

        fn encode_sample(
            &mut self,
            _track: TrackId,
            _sample: &transmux::ir::Sample,
        ) -> Result<Vec<Bytes>, SendMediaError> {
            Ok(self.0.iter().map(|m| Bytes::copy_from_slice(m)).collect())
        }

        fn drain_ready(&mut self) -> Result<Vec<Bytes>, SendMediaError> {
            Ok(Vec::new())
        }

        fn finish(&mut self) -> Result<Vec<Bytes>, SendMediaError> {
            Ok(Vec::new())
        }

        fn discontinuity(&mut self) -> Result<Vec<Bytes>, SendMediaError> {
            Ok(vec![Bytes::from_static(b"d")])
        }
    }

    /// A fake transport double: no real socket, just an in-memory record of
    /// what `send`/the muxer were asked to do — enough to test
    /// [`PushTransportEgress`]'s negotiation/send logic without a real RTMP
    /// server (that's `multimux/tests/it/push_rtmp.rs`'s job, for the transport
    /// itself).
    #[derive(Default)]
    struct FakeTransport {
        sent: Vec<Bytes>,
        /// Only [`CodecConfig::Avc`]/[`CodecConfig::Aac`] — mirrors
        /// `push::rtmp::RtmpTransport`'s real restriction, so this double
        /// exercises the exact refusal shape RTMP needs.
        restrict_to_avc_aac: bool,
        muxer: TestMuxer,
    }

    #[derive(Debug, thiserror::Error)]
    #[error("fake transport error")]
    struct FakeError;

    #[async_trait]
    impl PushTransport for FakeTransport {
        type Config = ();
        type Error = FakeError;

        async fn connect(_url: &str, _config: &Self::Config) -> Result<Self, Self::Error> {
            Ok(Self::default())
        }

        async fn send(&mut self, data: &[u8]) -> Result<(), Self::Error> {
            self.sent.push(Bytes::copy_from_slice(data));
            Ok(())
        }

        fn supports_codec(&self, config: &CodecConfig) -> bool {
            if self.restrict_to_avc_aac {
                matches!(config, CodecConfig::Avc { .. } | CodecConfig::Aac { .. })
            } else {
                true
            }
        }

        fn media_muxer(&mut self) -> Option<&mut dyn crate::push::MediaMuxer> {
            Some(&mut self.muxer)
        }

        fn close(&mut self) {}
    }

    fn avc_spec(track_id: TrackId) -> TrackSpec {
        TrackSpec::new(
            track_id,
            timescale(90_000),
            CodecConfig::Avc {
                config: isobmff::AVCConfigurationBox::new(isobmff::AVCDecoderConfigurationRecord {
                    configuration_version: 1,
                    profile_indication: 0x42,
                    profile_compatibility: 0,
                    level_indication: 0x1f,
                    length_size_minus_one: 3,
                    sps: Vec::new(),
                    pps: Vec::new(),
                    chroma_format: None,
                    bit_depth_luma_minus8: None,
                    bit_depth_chroma_minus8: None,
                    sps_ext: Vec::new(),
                }),
                width: 0,
                height: 0,
            },
        )
    }

    fn opaque_spec(track_id: TrackId) -> TrackSpec {
        TrackSpec::new(
            track_id,
            timescale(90_000),
            CodecConfig::Data {
                identity: DataIdentity::Ts {
                    stream_type: 0x06,
                    descriptors: Vec::new(),
                    carriage: transmux::ir::DataCarriage::Pes,
                },
            },
        )
    }

    /// One minimal length-prefixed (AVCC-style) NAL, valid enough for
    /// `TsMuxStage`'s AVC path (the default muxer) to package without
    /// erroring: a 4-byte big-endian length prefix + a one-byte IDR-slice
    /// NAL header (type 5, per ISO/IEC 14496-10 Table 7-1) and no payload.
    fn sample() -> transmux::ir::Sample {
        let nal: &[u8] = &[0, 0, 0, 1, 0x65];
        transmux::ir::Sample::new(
            bytes::Bytes::copy_from_slice(nal),
            Some(0),
            Some(0),
            Some(3_000),
            true,
        )
        .expect("valid timing")
    }

    /// Audit r07-W17: a (re)connect lands mid-GOP. Until the first video sync
    /// sample, every sample (video non-sync, and other tracks) is dropped;
    /// after it, everything flows.
    #[test]
    fn send_waits_for_the_first_video_sync_sample() {
        let mut egress = PushTransportEgress::new(FakeTransport::default());
        egress.negotiate(&[avc_spec(TrackId::new(1)), opaque_spec(TrackId::new(2))]);
        let non_sync = transmux::ir::Sample::new(
            bytes::Bytes::copy_from_slice(&[0, 0, 0, 1, 0x41]),
            Some(0),
            Some(0),
            Some(3_000),
            false,
        )
        .expect("valid timing");
        let item = |track: u32, s: &transmux::ir::Sample| SampleCursorItem::Timed {
            track_id: TrackId::new(track),
            sample: s.clone(),
        };
        egress.send(&item(1, &non_sync)).unwrap();
        egress.send(&item(2, &sample())).unwrap();
        assert!(
            egress.outbound.pop_front().is_none(),
            "nothing may be sent before the first video sync sample"
        );
        egress.send(&item(1, &sample())).unwrap();
        assert!(egress.outbound.pop_front().is_some());
        egress.send(&item(1, &non_sync)).unwrap();
        assert!(
            egress.outbound.pop_front().is_some(),
            "after the sync sample every sample flows"
        );
    }

    /// A transport with no codec restriction (SRT/RTSP's real shape)
    /// accepts every proposed track.
    #[test]
    fn unrestricted_transport_accepts_every_track() {
        let mut egress = PushTransportEgress::new(FakeTransport::default());
        match egress.negotiate(&[avc_spec(TrackId::new(1)), opaque_spec(TrackId::new(2))]) {
            NegotiationOutcome::Accepted(sel) => {
                assert_eq!(sel.track_ids, vec![TrackId::new(1), TrackId::new(2)]);
            }
            other => panic!("expected Accepted, got {other:?}"),
        }
    }

    /// MUTATION-CHECKED: this is the test that would have caught the
    /// pre-#942 `RtmpTransport::setup` hard error being silently dropped —
    /// changing `negotiate`'s empty-check from `carriable.is_empty()` to
    /// `false` (never refusing) makes this assert fail (`Accepted` instead
    /// of `Error`), because an opaque-only track set would then be
    /// (wrongly) accepted with an empty `TrackSelection`. Restored
    /// afterward; see the crate's own bite-proof discipline.
    #[test]
    fn restricted_transport_errors_when_nothing_is_carriable() {
        let transport = FakeTransport {
            restrict_to_avc_aac: true,
            ..Default::default()
        };
        let mut egress = PushTransportEgress::new(transport);
        match egress.negotiate(&[opaque_spec(TrackId::new(9))]) {
            NegotiationOutcome::Error(SendMediaError::Mux(MuxError::NoCarriableTrack)) => {}
            other => panic!("expected Error(Mux(..)), got {other:?}"),
        }
    }

    /// A restricted transport with a *mixed* track set accepts, but the
    /// selection names only the carriable subset — the structured
    /// replacement for `RtmpTransport`'s old `warned_refused_tracks` flag: a
    /// caller diffing `tracks.len()` against `sel.track_ids.len()` gets the
    /// same "some tracks excluded" fact, without a private flag inside the
    /// transport.
    #[test]
    fn restricted_transport_selects_only_the_carriable_subset() {
        let transport = FakeTransport {
            restrict_to_avc_aac: true,
            ..Default::default()
        };
        let mut egress = PushTransportEgress::new(transport);
        match egress.negotiate(&[avc_spec(TrackId::new(1)), opaque_spec(TrackId::new(2))]) {
            NegotiationOutcome::Accepted(sel) => assert_eq!(sel.track_ids, vec![TrackId::new(1)]),
            other => panic!("expected Accepted([1]), got {other:?}"),
        }
        assert_eq!(egress.selected_tracks().len(), 1);
    }

    /// Issue #781's shape, on the push side: once committed, a `renegotiate`
    /// that would change the carried set is truthfully `Refused`, not
    /// silently adopted.
    ///
    /// MUTATION-CHECKED: replacing the `Refused` branch with
    /// `self.selection = TrackSelection::new(proposed_ids); NegotiationOutcome::Accepted(..)`
    /// (silently adopting the change) makes this test's `match` fall into
    /// the `other => panic!` arm instead of matching `Refused` — exactly
    /// the silent-drop failure mode issue #781 already demonstrated on the
    /// ingest side. Reverted after confirming the failure.
    #[test]
    fn renegotiate_refuses_a_track_set_change_once_committed() {
        let mut egress = PushTransportEgress::new(FakeTransport::default());
        egress.negotiate(&[avc_spec(TrackId::new(1))]);
        match egress.renegotiate(&[avc_spec(TrackId::new(1)), avc_spec(TrackId::new(2))]) {
            NegotiationOutcome::Refused { reason } => assert!(!reason.is_empty()),
            other => panic!("expected Refused, got {other:?}"),
        }
        // Still carrying only the originally-accepted selection.
        assert_eq!(egress.selected_tracks().len(), 1);
    }

    /// A video track that is replaced by one with another id would never be
    /// sent again (#5265): the connection ends and the next one announces the
    /// new set. A track that only goes away leaves the rest as it is.
    #[test]
    fn a_replaced_track_ends_the_connection() {
        let (one, two) = (avc_spec(TrackId::new(1)), avc_spec(TrackId::new(2)));
        let mut egress = PushTransportEgress::new(FakeTransport::default());
        egress.negotiate(&[one.clone(), two.clone()]);
        assert!(matches!(
            egress.renegotiate(std::slice::from_ref(&two)),
            NegotiationOutcome::Refused { .. }
        ));
        assert!(matches!(
            egress.renegotiate(&[two, avc_spec(TrackId::new(900))]),
            NegotiationOutcome::Error(SendMediaError::Mux(MuxError::TrackReplaced))
        ));
    }

    /// A cursor discontinuity is the source timeline breaking before the next
    /// sample: it must reach the connection's own muxer, which frames the
    /// transport's in-stream marker, and its messages must be sent.
    #[test]
    fn a_cursor_discontinuity_reaches_the_muxer() {
        let mut egress = PushTransportEgress::new(FakeTransport::default());
        egress.negotiate(&[avc_spec(TrackId::new(1))]);
        egress
            .send(&SampleCursorItem::Discontinuity)
            .expect("the muxer accepts a break");
        assert_eq!(
            egress.outbound.pop_front().as_deref(),
            Some(&b"d"[..]),
            "the muxer's discontinuity marker must be sent to the peer"
        );
    }

    /// `send` for a track outside the negotiated selection is a no-op (not
    /// an error, not a panic) — the exclusion was already reported by
    /// `negotiate`/`renegotiate`.
    #[test]
    fn send_for_an_unselected_track_is_a_silent_no_op() {
        let transport = FakeTransport {
            restrict_to_avc_aac: true,
            ..Default::default()
        };
        let mut egress = PushTransportEgress::new(transport);
        egress.negotiate(&[avc_spec(TrackId::new(1))]);
        egress
            .send(&SampleCursorItem::Timed {
                track_id: TrackId::new(2), // never selected
                sample: sample(),
            })
            .expect("must not error");
        assert!(
            egress.outbound.pop_front().is_none(),
            "an unselected track's sample must never reach the transport"
        );
        assert_eq!(egress.unselected_samples(), 1, "the drop is counted");
    }

    /// Every sample dropped for an unselected track advances the counter by
    /// exactly one, starting from zero — a constant return or a no-op
    /// increment is observable.
    #[test]
    fn the_unselected_sample_counter_counts_every_drop() {
        let transport = FakeTransport {
            restrict_to_avc_aac: true,
            ..Default::default()
        };
        let mut egress = PushTransportEgress::new(transport);
        assert_eq!(egress.unselected_samples(), 0, "no send yet");
        egress.negotiate(&[avc_spec(TrackId::new(1))]);
        for expected in [1u64, 2u64] {
            egress
                .send(&SampleCursorItem::Timed {
                    track_id: TrackId::new(2),
                    sample: sample(),
                })
                .expect("must not error");
            assert_eq!(egress.unselected_samples(), expected, "one per drop");
        }
    }

    /// Once committed, `renegotiate` accepts an unchanged carriable set and
    /// refuses a genuine change with the documented reason; before the first
    /// commit it accepts whatever is proposed.
    #[test]
    fn renegotiate_accepts_an_unchanged_set_and_refuses_a_changed_one() {
        let mut fresh = PushTransportEgress::new(FakeTransport::default());
        match fresh.renegotiate(&[avc_spec(TrackId::new(9))]) {
            NegotiationOutcome::Accepted(sel) => {
                assert_eq!(sel.track_ids, vec![TrackId::new(9)]);
            }
            other => panic!("an uncommitted first renegotiate must accept, got {other:?}"),
        }

        let mut egress = PushTransportEgress::new(FakeTransport::default());
        let tracks = [avc_spec(TrackId::new(1)), avc_spec(TrackId::new(2))];
        egress.negotiate(&tracks);
        match egress.renegotiate(&tracks) {
            NegotiationOutcome::Accepted(sel) => {
                assert_eq!(sel.track_ids, vec![TrackId::new(1), TrackId::new(2)]);
            }
            other => panic!("an unchanged set must be accepted, got {other:?}"),
        }
        match egress.renegotiate(&[avc_spec(TrackId::new(1))]) {
            NegotiationOutcome::Refused { reason } => {
                assert!(reason.contains("already publishing"), "{reason}");
            }
            other => panic!("a changed set must be refused, got {other:?}"),
        }
        assert_eq!(egress.selected_tracks().len(), 2, "the original set stays");
    }

    /// A cursor lag/degrade report has no sample to encode, but its loss is
    /// logged with the `skipped` count rather than falling into the
    /// `non_exhaustive` catch-all and vanishing.
    #[test]
    fn a_cursor_loss_report_is_logged_with_the_skipped_count() {
        #[derive(Clone, Default)]
        struct Capture(std::sync::Arc<std::sync::Mutex<String>>);

        impl tracing::Subscriber for Capture {
            fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
                true
            }
            fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
                tracing::span::Id::from_u64(1)
            }
            fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
            fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
            fn enter(&self, _: &tracing::span::Id) {}
            fn exit(&self, _: &tracing::span::Id) {}
            fn event(&self, event: &tracing::Event<'_>) {
                struct Fields<'a>(&'a mut String);
                impl tracing::field::Visit for Fields<'_> {
                    fn record_debug(
                        &mut self,
                        field: &tracing::field::Field,
                        value: &dyn std::fmt::Debug,
                    ) {
                        use std::fmt::Write as _;
                        let _ = write!(self.0, "{}={value:?} ", field.name());
                    }
                }
                let mut line = String::new();
                event.record(&mut Fields(&mut line));
                line.push('\n');
                let mut buffer = self
                    .0
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                buffer.push_str(&line);
            }
        }

        let capture = Capture::default();
        let buffer = capture.0.clone();
        tracing::subscriber::with_default(capture, || {
            let mut egress = PushTransportEgress::new(FakeTransport::default());
            egress.negotiate(&[avc_spec(TrackId::new(1))]);
            assert!(
                egress
                    .send(&SampleCursorItem::Lagged { skipped: 3 })
                    .is_ok(),
                "a lag report is not an error"
            );
            assert!(
                egress
                    .send(&SampleCursorItem::Degraded { skipped: 2 })
                    .is_ok(),
                "a degrade report is not an error"
            );
        });
        let logs = buffer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        assert!(logs.contains("push egress cursor lagged"), "{logs}");
        assert!(logs.contains("skipped=3 "), "{logs}");
        assert!(logs.contains("push egress cursor degraded"), "{logs}");
        assert!(logs.contains("skipped=2 "), "{logs}");
    }

    /// The real bite: `send` for a selected track queues a real encoded
    /// message, drained and written by
    /// `flush_transmit` — proving the sans-IO `send`/async
    /// `flush_transmit` split (the module doc's whole point) actually
    /// carries a byte through both halves.
    #[tokio::test]
    async fn send_then_flush_transmit_writes_a_real_encoded_message() {
        let mut egress = PushTransportEgress::new(FakeTransport::default());
        egress.negotiate(&[avc_spec(TrackId::new(1))]);
        egress
            .send(&SampleCursorItem::Timed {
                track_id: TrackId::new(1),
                sample: sample(),
            })
            .expect("send must not error");
        assert!(
            !egress.outbound.is_empty(),
            "send must have queued at least one encoded message"
        );
        egress.flush_transmit().await.expect("flush must not error");
        assert!(
            egress.outbound.is_empty(),
            "flush_transmit must drain everything it queued"
        );
        assert!(
            !egress.transport.sent.is_empty(),
            "the real transport must have received the flushed bytes"
        );
    }

    /// A transport whose writes never complete (a live peer that stopped
    /// consuming).
    #[derive(Default)]
    struct HangingTransport {
        muxer: TestMuxer,
    }

    #[async_trait]
    impl PushTransport for HangingTransport {
        /// Counts connects, so each test sees only its own.
        type Config = std::sync::Arc<std::sync::atomic::AtomicUsize>;
        type Error = FakeError;

        async fn connect(_url: &str, config: &Self::Config) -> Result<Self, Self::Error> {
            config.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(Self::default())
        }

        async fn send(&mut self, _data: &[u8]) -> Result<(), Self::Error> {
            std::future::pending().await
        }

        fn media_muxer(&mut self) -> Option<&mut dyn crate::push::MediaMuxer> {
            Some(&mut self.muxer)
        }

        fn close(&mut self) {}
    }

    fn egress_with_queued_message() -> PushTransportEgress<HangingTransport> {
        let mut egress = PushTransportEgress::new(HangingTransport::default());
        egress.negotiate(&[avc_spec(TrackId::new(1))]);
        egress
            .send(&SampleCursorItem::Timed {
                track_id: TrackId::new(1),
                sample: sample(),
            })
            .expect("send");
        assert!(!egress.outbound.is_empty());
        egress
    }

    /// A stalled write ends promptly on cancellation instead of wedging the
    /// push task (paused clock: no real waiting).
    #[tokio::test(start_paused = true)]
    async fn a_stalled_flush_is_cancellable() {
        let mut egress = egress_with_queued_message();
        let cancel = tokio_util::sync::CancellationToken::new();
        let canceller = cancel.clone();
        tokio::spawn(async move { canceller.cancel() });
        let outcome = egress
            .flush_transmit_bounded(&cancel, std::time::Duration::from_secs(3600))
            .await;
        assert!(matches!(outcome, FlushOutcome::Cancelled), "{outcome:?}");
    }

    /// A stalled write that nobody cancels times out, which `drive_push`
    /// treats as a push failure (reconnect).
    #[tokio::test(start_paused = true)]
    async fn a_stalled_flush_times_out() {
        let mut egress = egress_with_queued_message();
        let cancel = tokio_util::sync::CancellationToken::new();
        let outcome = egress
            .flush_transmit_bounded(&cancel, std::time::Duration::from_secs(5))
            .await;
        assert!(matches!(outcome, FlushOutcome::TimedOut), "{outcome:?}");
    }

    /// A healthy flush is unaffected.
    #[tokio::test]
    async fn a_healthy_flush_completes_within_the_bound() {
        let mut egress = PushTransportEgress::new(FakeTransport::default());
        egress.negotiate(&[avc_spec(TrackId::new(1))]);
        egress
            .send(&SampleCursorItem::Timed {
                track_id: TrackId::new(1),
                sample: sample(),
            })
            .expect("send");
        let cancel = tokio_util::sync::CancellationToken::new();
        let outcome = egress
            .flush_transmit_bounded(&cancel, std::time::Duration::from_secs(5))
            .await;
        assert!(matches!(outcome, FlushOutcome::Flushed), "{outcome:?}");
        assert!(egress.outbound.is_empty());
    }

    /// A `drive_push` whose transport write never completes (a live peer that
    /// stopped consuming) is wired through the bounded flush: cancellation
    /// ends the task promptly, and without cancellation the stall times out
    /// and the task reconnects. Both used to wedge the task (cancellation was
    /// only checked between passes, and the write had no timeout).
    async fn stalled_push_trunk() -> (
        std::sync::Arc<media_plane::trunk::Trunk>,
        media_plane::trunk::TrunkWriter,
    ) {
        use std::num::NonZeroUsize;
        let nz = |n| NonZeroUsize::new(n).unwrap();
        let trunk = media_plane::trunk::Trunk::new(
            crate::source::base_trunk_config()
                .with_timed_capacity(nz(64))
                .with_sparse_capacity(nz(64))
                .with_segment_capacity(nz(64))
                .with_event_capacity(nz(64))
                .with_part_capacity(nz(64)),
        );
        let writer = trunk.writer().expect("the writer is free");
        writer.set_tracks(vec![avc_spec(TrackId::new(1))]);
        (trunk, writer)
    }

    fn zero_backoff() -> broadcast_net::backoff::ReconnectPolicy {
        broadcast_net::backoff::ReconnectPolicy::doubling(
            std::time::Duration::ZERO,
            std::time::Duration::ZERO,
            broadcast_net::backoff::RetryLimit::Forever,
        )
    }

    #[tokio::test(start_paused = true)]
    async fn a_push_stalled_on_a_live_peer_ends_promptly_on_cancel() {
        let (trunk, writer) = stalled_push_trunk().await;
        let cancel = tokio_util::sync::CancellationToken::new();
        let task = tokio::spawn(crate::push::drive_push::<HangingTransport>(
            trunk,
            "push://stalled".to_string(),
            std::sync::Arc::default(),
            crate::config::PushFormat::Ts,
            zero_backoff(),
            cancel.clone(),
        ));
        // Let it connect (its cursor starts at the live edge), then publish a
        // sample: it is queued and the write blocks.
        for _ in 0..20 {
            tokio::time::advance(std::time::Duration::from_millis(100)).await;
            tokio::task::yield_now().await;
        }
        writer.publish(
            TrackId::new(1),
            media_plane::trunk::RetentionClass::Timed,
            sample(),
        );
        for _ in 0..20 {
            tokio::time::advance(std::time::Duration::from_millis(100)).await;
            tokio::task::yield_now().await;
        }
        assert!(!task.is_finished(), "still stuck in the stalled write");
        cancel.cancel();
        tokio::time::timeout(std::time::Duration::from_secs(1), task)
            .await
            .expect("cancel must end a push stalled in a write")
            .expect("join");
    }

    #[tokio::test(start_paused = true)]
    async fn a_push_stalled_on_a_live_peer_times_out_and_reconnects() {
        let (trunk, writer) = stalled_push_trunk().await;
        let cancel = tokio_util::sync::CancellationToken::new();
        let connects = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let task = tokio::spawn(crate::push::drive_push::<HangingTransport>(
            trunk,
            "push://stalled".to_string(),
            std::sync::Arc::clone(&connects),
            crate::config::PushFormat::Ts,
            zero_backoff(),
            cancel.clone(),
        ));
        // Well past the flush timeout, feeding one sample per step so every
        // fresh connection has something to block on.
        for _ in 0..300 {
            writer.publish(
                TrackId::new(1),
                media_plane::trunk::RetentionClass::Timed,
                sample(),
            );
            tokio::time::advance(std::time::Duration::from_millis(100)).await;
            tokio::task::yield_now().await;
        }
        cancel.cancel();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(1), task).await;
        assert!(
            connects.load(std::sync::atomic::Ordering::SeqCst) >= 2,
            "a stalled write must be treated as a push failure and reconnected"
        );
    }

    /// A transport double whose `write_message` fails on the Nth call,
    /// recording the (frame-index, order-of-write) of every attempt, to pin
    /// I3: the egress writes encoded frames strictly in order and, on a
    /// failure, never proceeds to a later frame (which would carry stale
    /// chunk-header state) — the caller tears the connection down instead.
    #[derive(Default)]
    struct FailingTransport {
        /// How many `write_message` calls succeed before failing.
        fail_after: usize,
        /// The payloads attempted, in order.
        attempted: Vec<Vec<u8>>,
        muxer: TestMuxer,
    }

    #[async_trait]
    impl PushTransport for FailingTransport {
        type Config = ();
        type Error = FakeError;

        async fn connect(_url: &str, _config: &Self::Config) -> Result<Self, Self::Error> {
            Ok(Self::default())
        }

        async fn send(&mut self, _data: &[u8]) -> Result<(), Self::Error> {
            Ok(())
        }

        /// One sample frames as two distinct messages, so ordering across
        /// messages is observable.
        fn media_muxer(&mut self) -> Option<&mut dyn crate::push::MediaMuxer> {
            Some(&mut self.muxer)
        }

        async fn write_message(&mut self, message: &[u8]) -> Result<(), Self::Error> {
            self.attempted.push(message.to_vec());
            if self.attempted.len() > self.fail_after {
                return Err(FakeError);
            }
            Ok(())
        }

        fn close(&mut self) {}
    }

    /// I3/m-4: with a FAILING writer (its second write errors), encoded frames
    /// are attempted strictly in order and the flush stops at the failure
    /// (returns `Failed`) rather than writing a later frame on a connection
    /// whose chunk-header state the peer never saw.
    #[tokio::test]
    async fn a_failing_writer_stops_the_flush_before_a_later_frame() {
        use media_plane::egress::PushEgress as _;
        let mut egress = PushTransportEgress::new(FailingTransport {
            fail_after: 1,
            attempted: Vec::new(),
            muxer: TestMuxer(&[b"f0", b"f1"]),
        });
        let tracks = [avc_spec(TrackId::new(1))];
        let _ = egress.negotiate(&tracks);
        // Queue two frames (the muxer yields f0, f1 for this sample).
        egress
            .send(&SampleCursorItem::Timed {
                track_id: TrackId::new(1),
                sample: sample(),
            })
            .expect("send");

        let outcome = egress
            .flush_transmit_bounded(
                &tokio_util::sync::CancellationToken::new(),
                std::time::Duration::from_secs(1),
            )
            .await;
        assert!(
            matches!(outcome, FlushOutcome::Failed(_)),
            "a mid-flush write failure must be reported as Failed, got {outcome:?}"
        );
        // f0 was written, f1 was attempted (and failed) — the second frame is
        // NOT skipped silently and no third frame follows.
        assert_eq!(
            egress.transport_mut().attempted,
            vec![b"f0".to_vec(), b"f1".to_vec()],
            "frames must be attempted strictly in order, stopping at the failure"
        );
    }
}
