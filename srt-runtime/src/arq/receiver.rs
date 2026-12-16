//! ARQ receiver-side reliability state — `draft-sharabayko-srt-01` §4.8.1
//! (Full/Light ACK generation), §4.8.2 (loss detection + NAK), §4.10 (RTT
//! measurement via the ACK/ACKACK round trip). Curated rules:
//! `private/specs-verified/rules/srt-arq.md`.
//!
//! Sans-IO: [`Receiver`] never reads a wall clock — [`Receiver::feed_data`]
//! and [`Receiver::tick`] take a caller-supplied
//! `now: broadcast_core::stage::Instant` (monotonic time since a fixed
//! epoch the caller owns).
//!
//! # Delivery model
//! [`FeedOutcome::delivered`] lists the sequence numbers that became
//! cumulatively in-order-deliverable as a result of one `feed_data` call —
//! i.e. the ARQ engine's view of "no longer missing" (rule 8's ack point),
//! not a TSBPD-timed playout (that delay is `srt-tsbpd.md` scope, a
//! separate follow-up).
//!
//! # TLPKTDROP fake ACK
//! The receiver advances its ack point past packets the delivery side gave up
//! on only when told to (the crate-internal skip the tokio adapter calls when
//! the TSBPD scheduler reports a drop, rule 13); it never skips a gap on its
//! own, so without that call it keeps NAKing and never acknowledges what it
//! has not received.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;
use broadcast_core::stage::Instant;
use core::time::Duration;

use crate::packet::number::{AckNumber, SeqNo, SocketId, SrtTimestamp};
use crate::packet::{AckAckPacket, AckCif, AckPacket, ControlPacket, LossListEntry, NakPacket};

use super::rtt::RttEstimator;
use super::{FULL_ACK_PERIOD, LIGHT_ACK_THRESHOLD, nak_interval, seq, timestamp_to_wire_us};

/// The bounds an ARQ [`Receiver`] holds a peer to, all chosen by the caller: the crate supplies
/// none of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ReceiverBounds {
    /// The most sequence numbers ahead of the cumulative ack point this receiver will ever track
    /// (a bound on `loss_list` + `out_of_order`, which together can never name more sequence
    /// numbers than the window spans). The effective bound is the negotiated Maximum Flow Window
    /// Size (`draft-sharabayko-srt-01` §3.2.1: a packet further ahead than the window cannot be
    /// buffered by the peer's own flow control either), clamped to this value so a hostile or
    /// misconfigured window cannot turn one packet into unbounded work.
    pub max_tracked_window: u32,
    /// Most DROPREQ ranges held ahead of the ack point at once.
    pub max_pending_skips: usize,
    /// Hard cap on outstanding Full ACKs awaiting an ACKACK, however long the retention.
    pub max_outstanding_acks: usize,
}

/// IPv4 (20 B) + UDP (8 B) header bytes inside one MTU-sized datagram — what
/// the handshake's `MTU` field (§3.2.1, "Maximum Transmission Unit Size")
/// counts but a NAK's Control Information Field cannot use.
const IP_UDP_HEADER_LEN: usize = 28;

/// Encoded size of one loss-list entry: a single sequence number is one
/// 32-bit word, a range is two (Appendix A, Figures 21/22).
const LOSS_ENTRY_SINGLE_LEN: usize = 4;
const LOSS_ENTRY_RANGE_LEN: usize = 8;

/// How many multiples of the round-trip time a Full ACK waits for its ACKACK
/// before the entry is forgotten (the ACKACK was lost, or the peer never
/// sends one). Implementation-defined — `srt-arq.md` rules 26-28 do not say
/// when to give up.
const ACK_RETENTION_RTTS: u32 = 4;

/// Floor on the time an outstanding Full ACK is retained, so a very low RTT
/// estimate cannot expire an ACKACK that is merely queued.
const ACK_RETENTION_FLOOR: Duration = Duration::from_secs(1);

/// Outcome of one [`Receiver::feed_data`] call.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct FeedOutcome {
    /// Sequence numbers that became cumulatively in-order-deliverable as a
    /// result of this packet's arrival — includes `seq` itself when it was
    /// the next-expected packet, plus any previously-buffered out-of-order
    /// packets it consequently unblocked.
    pub delivered: Vec<u32>,
    /// An immediate NAK to send, if this packet's arrival revealed a new
    /// gap (`private/specs-verified/rules/srt-arq.md` rules 4, 14).
    pub nak: Option<Vec<u8>>,
    /// The packet was not a 31-bit sequence number (§3.1), or was further
    /// ahead of the cumulative ack point than the flow window allows, and was
    /// ignored entirely (not recorded, not
    /// NAKed): accepting it would let one crafted datagram inflate the loss
    /// list. The caller must not stage or deliver it.
    pub out_of_window: bool,
}

/// ARQ receiver-side state (`draft-sharabayko-srt-01` §4.8.1/§4.8.2/§4.10).
#[derive(Debug)]
pub struct Receiver {
    dest_socket_id: u32,
    /// Cumulative ack point: every seq strictly before this has been
    /// delivered in order (rule 8).
    next_expected: u32,
    /// Received but not yet in-order-deliverable (a gap remains below it).
    out_of_order: BTreeSet<u32>,
    /// Sequence numbers currently believed lost (rules 4, 14, 21).
    loss_list: BTreeSet<u32>,
    /// DROPREQ ranges (§3.2.9) still ahead of the ack point, keyed by their
    /// inclusive `first` sequence number with the inclusive `last` as the
    /// value. Coalesced on insert and queried by range, so a repeated or
    /// overlapping DROPREQ costs at most [`ReceiverBounds::max_pending_skips`] comparisons
    /// rather than a rescan of the tracking sets.
    pending_skips: BTreeMap<u32, u32>,
    /// The highest sequence number ever received, to detect newly-opened
    /// gaps (bookkeeping, not itself a spec-named field).
    highest_received: Option<u32>,
    /// Packets received since the last ACK of either kind (rule 12).
    packets_since_ack: u32,
    /// Absolute time the last Full ACK was sent (rule 11).
    last_full_ack_at: Instant,
    /// Absolute time the last periodic NAK was sent (rule 22).
    last_nak_at: Instant,
    /// Next Full ACK's Acknowledgement Number ("starting from 1", §3.2.4).
    next_ack_number: u32,
    /// Outstanding Full ACKs awaiting their ACKACK, send-time keyed by
    /// Acknowledgement Number (rules 24, 26-28).
    outstanding_acks: BTreeMap<u32, Instant>,
    rtt: RttEstimator,
    /// The Full ACK's "Available Buffer Size" (packets) — the negotiated
    /// Maximum Flow Window Size (§3.2.1), the most this receiver will ever
    /// have staged ahead of its delivery cursor (`Driver::ingress`'s flow-
    /// window overflow guard enforces that cap independently, so this is
    /// never an overstatement). A real libsrt sender's own flow control
    /// treats this field as "room for N more packets": reporting `0` here
    /// (this crate's old default, chosen to avoid fabricating a real
    /// buffer-occupancy estimate) reads as "no room at all" and a real
    /// libsrt Caller then withholds every DATA packet forever, connected but
    /// silent — a real, previously undetected interop stall found live
    /// against `srt-live-transmit`, independent of the caller-side
    /// CONCLUSION `dest_socket_id` bug `libsrt_interop.rs` was originally
    /// written to catch (libsrt interop; no tracked issue number for this
    /// one).
    avail_buf_size: u32,
    /// The MTU the periodic NAK is sized against (`IP_UDP_HEADER_LEN` and the
    /// SRT header come off it, see [`Self::with_mtu`]).
    mtu: u32,
    /// Pending-skip comparison work, counted so a test can prove a new-highest
    /// packet does not rescan the loss list against every skip (#2821).
    #[cfg(test)]
    skip_scan_steps: u64,
    bounds: ReceiverBounds,
}

impl Receiver {
    /// A fresh receiver expecting `initial_seq` first (the peer's ISN),
    /// addressing `dest_socket_id` (the peer's SRT Socket ID, §3), advertising
    /// `max_flow_window` (§3.2.1) as its Full ACK's Available Buffer Size, sizing periodic NAKs
    /// against `mtu` (the handshake's Maximum Transmission Unit Size, §3.2.1) and held to the
    /// caller's `bounds`.
    pub fn new(
        dest_socket_id: u32,
        initial_seq: u32,
        max_flow_window: u32,
        mtu: u32,
        bounds: ReceiverBounds,
    ) -> Self {
        Receiver {
            dest_socket_id,
            next_expected: initial_seq,
            out_of_order: BTreeSet::new(),
            loss_list: BTreeSet::new(),
            pending_skips: BTreeMap::new(),
            highest_received: None,
            packets_since_ack: 0,
            last_full_ack_at: Instant::ZERO,
            last_nak_at: Instant::ZERO,
            next_ack_number: 1,
            outstanding_acks: BTreeMap::new(),
            rtt: RttEstimator::new(),
            avail_buf_size: max_flow_window,
            mtu,
            #[cfg(test)]
            skip_scan_steps: 0,
            bounds,
        }
    }

    /// Size periodic NAK datagrams against `mtu` (the handshake's negotiated
    /// Maximum Transmission Unit Size, §3.2.1) instead of the 1500-byte
    /// default: a loss list too long for one datagram is split across several
    /// NAK packets rather than emitted as one the socket cannot send.
    pub fn with_mtu(mut self, mtu: u32) -> Self {
        self.mtu = mtu;
        self
    }

    /// How far ahead of the ack point a packet may be and still be tracked.
    fn window(&self) -> u32 {
        self.avail_buf_size.min(self.bounds.max_tracked_window)
    }

    /// Most NAK Control Information Field bytes one datagram may carry:
    /// the MTU less the IP/UDP and SRT headers, never less than one range
    /// entry (so a pathological MTU still makes progress).
    fn max_nak_cif_len(&self) -> usize {
        usize::try_from(self.mtu)
            .unwrap_or(usize::MAX)
            .saturating_sub(IP_UDP_HEADER_LEN + crate::packet::SRT_HEADER_LEN)
            .max(LOSS_ENTRY_RANGE_LEN)
    }

    /// The cumulative ack point — every seq strictly before this has been
    /// delivered in order (rule 8's ACK `n + 1` semantics).
    pub fn ack_point(&self) -> u32 {
        self.next_expected
    }

    /// The current RTT estimate (rules 26-31).
    pub fn rtt(&self) -> Duration {
        self.rtt.rtt()
    }

    /// The current RTTVar estimate.
    pub fn rtt_var(&self) -> Duration {
        self.rtt.rtt_var()
    }

    /// Number of sequence numbers currently believed lost.
    pub fn loss_list_len(&self) -> usize {
        self.loss_list.len()
    }

    /// Process one arriving data packet's sequence number.
    ///
    /// A packet more than the flow window ahead of the ack point is ignored
    /// ([`FeedOutcome::out_of_window`]): a crafted sequence jump therefore
    /// never grows the loss list or the out-of-order set past the window.
    pub fn feed_data(&mut self, seq_number: u32, now: Instant) -> FeedOutcome {
        // Not a 31-bit sequence number at all (§3.1): never a real packet.
        if seq_number > crate::packet::SEQ_NUMBER_MASK {
            return FeedOutcome {
                out_of_window: true,
                ..FeedOutcome::default()
            };
        }
        if seq::seq_gt(seq_number, self.next_expected)
            && !u32::try_from(seq::seq_diff(seq_number, self.next_expected))
                .is_ok_and(|ahead| ahead <= self.window())
        {
            return FeedOutcome {
                out_of_window: true,
                ..FeedOutcome::default()
            };
        }

        self.packets_since_ack = self.packets_since_ack.saturating_add(1);

        let mut nak_entries = Vec::new();
        // Before any packet has arrived the "highest received" is the one
        // just below the peer's ISN (the ack point), so a first packet
        // ahead of the ISN reveals a gap like any other.
        let highest = self
            .highest_received
            .unwrap_or_else(|| seq::seq_add(self.next_expected, crate::packet::SEQ_NUMBER_MASK));
        if seq::seq_gt(seq_number, highest) {
            // The newly opened gap, `highest + 1 ..= seq_number - 1` —
            // clipped to the ack point (a DROPREQ may have moved it past
            // a `highest` that never saw those packets).
            let mut first_lost = seq::seq_next(highest);
            if seq::seq_lt(first_lost, self.next_expected) {
                first_lost = self.next_expected;
            }
            if first_lost != seq_number && seq::seq_lt(first_lost, seq_number) {
                // Every number in this gap would be held in `loss_list`, whose
                // bound is the caller's window. The signed distance above
                // cannot enforce it: half a space ahead casts to `i32::MIN`,
                // and a packet behind the ack point can still move
                // `highest_received` forward in circular order (#4944).
                let span = seq::seq_forward(first_lost, seq_number);
                if span > self.window() {
                    return FeedOutcome {
                        out_of_window: true,
                        ..FeedOutcome::default()
                    };
                }
                // `+ (2^31 - 1)` is `- 1` in the 31-bit sequence space.
                let last_lost = seq::seq_add(seq_number, crate::packet::SEQ_NUMBER_MASK);
                // Only this newly opened gap is filtered against the pending
                // DROPREQ skips: every sequence number already in the loss
                // list was filtered when *it* was inserted (and `skip_range`
                // clears what a later DROPREQ names), so an in-order packet
                // that merely advances `highest_received` does no skip work
                // at all (#2821).
                for (run_first, run_last) in self.uncovered_runs(first_lost, last_lost) {
                    let mut s = run_first;
                    loop {
                        self.loss_list.insert(s);
                        if s == run_last {
                            break;
                        }
                        s = seq::seq_next(s);
                    }
                    let (run_first, run_last) = (
                        SeqNo::from_wire_masked(run_first),
                        SeqNo::from_wire_masked(run_last),
                    );
                    nak_entries.push(if run_first == run_last {
                        LossListEntry::Single(run_first)
                    } else {
                        LossListEntry::Range(run_first, run_last)
                    });
                }
            }
            self.highest_received = Some(seq_number);
        }

        self.loss_list.remove(&seq_number);

        let mut delivered = Vec::new();
        if seq_number == self.next_expected {
            delivered.push(seq_number);
            self.next_expected = seq::seq_next(seq_number);
            while self.out_of_order.remove(&self.next_expected) {
                delivered.push(self.next_expected);
                self.next_expected = seq::seq_next(self.next_expected);
            }
            self.cross_pending_skips(&mut delivered);
        } else if seq::seq_gt(seq_number, self.next_expected) {
            self.out_of_order.insert(seq_number);
        }
        // seq_number before next_expected: a duplicate of an
        // already-delivered packet (e.g. a redundant retransmission) —
        // nothing to do.

        let nak = if nak_entries.is_empty() {
            None
        } else {
            self.build_naks(&nak_entries, now).into_iter().next()
        };

        FeedOutcome {
            delivered,
            nak,
            out_of_window: false,
        }
    }

    /// Serialize `entries` into one or more NAK datagrams, none larger than
    /// the MTU allows (a periodic NAK of a bursty-loss list otherwise grows
    /// past one datagram, which the socket refuses with `EMSGSIZE`).
    fn build_naks(&self, entries: &[LossListEntry], now: Instant) -> Vec<Vec<u8>> {
        let budget = self.max_nak_cif_len();
        let mut out = Vec::new();
        let mut chunk: Vec<LossListEntry> = Vec::new();
        let mut used = 0usize;
        for &entry in entries {
            let len = match entry {
                LossListEntry::Range(..) => LOSS_ENTRY_RANGE_LEN,
                _ => LOSS_ENTRY_SINGLE_LEN,
            };
            if used + len > budget && !chunk.is_empty() {
                out.extend(self.nak_datagram(&chunk, now));
                chunk.clear();
                used = 0;
            }
            chunk.push(entry);
            used += len;
        }
        if !chunk.is_empty() {
            out.extend(self.nak_datagram(&chunk, now));
        }
        out
    }

    /// One NAK datagram for `entries`, or `None` if it cannot be serialized.
    fn nak_datagram(&self, entries: &[LossListEntry], now: Instant) -> Option<Vec<u8>> {
        let pkt = ControlPacket::Nak(NakPacket {
            timestamp: timestamp_to_wire_us(now),
            dest_socket_id: SocketId::from_wire(self.dest_socket_id),
            entries: entries.to_vec(),
        });
        let mut buf = alloc::vec![0u8; pkt.serialized_len()];
        pkt.serialize_into(&mut buf).ok()?;
        Some(buf)
    }

    /// Advance to absolute time `now` and emit any periodic control packets
    /// now due: a Full ACK every [`super::FULL_ACK_PERIOD`] (rule 11), a
    /// Light ACK once [`super::LIGHT_ACK_THRESHOLD`] packets have arrived
    /// since the last ACK (rule 12), and a periodic NAK once `NAKInterval`
    /// has elapsed *and* the loss list is non-empty (rules 21, 22) — never a
    /// NAK when nothing is believed lost.
    pub fn tick(&mut self, now: Instant) -> Vec<Vec<u8>> {
        let mut out = Vec::new();

        if elapsed(now, self.last_full_ack_at) >= FULL_ACK_PERIOD {
            out.extend(self.build_full_ack(now));
            self.last_full_ack_at = now;
            self.packets_since_ack = 0;
        } else if self.packets_since_ack >= LIGHT_ACK_THRESHOLD {
            out.extend(self.build_light_ack());
            self.packets_since_ack = 0;
        }

        let interval = nak_interval(self.rtt.rtt(), self.rtt.rtt_var());
        if !self.loss_list.is_empty() && elapsed(now, self.last_nak_at) >= interval {
            // Circular order from the ack point, so a run that straddles the
            // 31-bit wrap coalesces into one range.
            let base = self.next_expected;
            let mut seqs: Vec<u32> = self.loss_list.iter().copied().collect();
            seqs.sort_unstable_by_key(|&s| seq::seq_diff(s, base));
            out.extend(self.build_naks(&coalesce(&seqs), now));
            self.last_nak_at = now;
        }

        self.expire_outstanding_acks(now);

        out
    }

    /// Absolute (since the connection epoch) time of the next periodic Full
    /// ACK or, while the loss list is non-empty, the next periodic NAK —
    /// whichever is earlier and still representable. The 10 ms Full ACK is
    /// unconditional (rule 11), so an idle connection still has a deadline;
    /// `None` means a deadline past the end of the clock, which never fires
    /// (a deadline is [`Instant::checked_add`], never a saturated instant
    /// that reads as "due now" forever).
    pub fn next_deadline(&self) -> Option<Instant> {
        let ack = self.last_full_ack_at.checked_add(FULL_ACK_PERIOD);
        if self.loss_list.is_empty() {
            return ack;
        }
        let nak = self
            .last_nak_at
            .checked_add(nak_interval(self.rtt.rtt(), self.rtt.rtt_var()));
        match (ack, nak) {
            (Some(a), Some(n)) => Some(a.min(n)),
            (a, n) => a.or(n),
        }
    }

    /// Forget Full ACKs whose ACKACK never came (W3): a lost ACKACK, or a
    /// peer that never sends one, would otherwise leave one entry per Full
    /// ACK (100/s) forever.
    fn expire_outstanding_acks(&mut self, now: Instant) {
        let retention = (self.rtt.rtt() * ACK_RETENTION_RTTS).max(ACK_RETENTION_FLOOR);
        self.outstanding_acks
            .retain(|_, sent_at| elapsed(now, *sent_at) <= retention);
    }

    fn build_full_ack(&mut self, now: Instant) -> Option<Vec<u8>> {
        let ack_number = self.next_ack_number;
        self.next_ack_number = self.next_ack_number.wrapping_add(1);
        if self.outstanding_acks.len() >= self.bounds.max_outstanding_acks {
            // Oldest first: Acknowledgement Numbers only ever increase (the
            // 32-bit `AckNumber` counter wraps only after ~2^32 Full ACKs at
            // 100/s).
            self.outstanding_acks.pop_first();
        }
        self.outstanding_acks.insert(ack_number, now);
        let pkt = ControlPacket::Ack(AckPacket {
            ack_number: AckNumber::from_wire(ack_number),
            timestamp: timestamp_to_wire_us(now),
            dest_socket_id: SocketId::from_wire(self.dest_socket_id),
            cif: AckCif::Full {
                last_ack_seq: SeqNo::from_wire_masked(self.next_expected),
                rtt_us: self.rtt.rtt_us(),
                rtt_var_us: self.rtt.rtt_var_us(),
                avail_buf_size: self.avail_buf_size,
                // Bandwidth/rate estimation (§4.7) is out of ARQ scope — not
                // curated in srt-arq.md, so left at 0 rather than fabricated.
                pkt_recv_rate: 0,
                est_link_capacity: 0,
                recv_rate_bps: 0,
            },
        });
        let mut buf = alloc::vec![0u8; pkt.serialized_len()];
        pkt.serialize_into(&mut buf).ok()?;
        Some(buf)
    }

    fn build_light_ack(&self) -> Option<Vec<u8>> {
        // §3.2.4: a Light ACK's Acknowledgement Number "should be set to
        // 0"; it carries no RTT/CIF payload beyond the sequence number
        // (rule 24).
        let pkt = ControlPacket::Ack(AckPacket {
            ack_number: AckNumber::ZERO,
            timestamp: SrtTimestamp::ZERO,
            dest_socket_id: SocketId::from_wire(self.dest_socket_id),
            cif: AckCif::Light {
                last_ack_seq: SeqNo::from_wire_masked(self.next_expected),
            },
        });
        let mut buf = alloc::vec![0u8; pkt.serialized_len()];
        pkt.serialize_into(&mut buf).ok()?;
        Some(buf)
    }

    /// Process an incoming ACKACK: match it against the outstanding Full ACK
    /// it acknowledges and update RTT/RTTVar from the round-trip sample
    /// (rules 26-30). An ACKACK for an unknown/already-matched
    /// Acknowledgement Number is ignored.
    pub fn on_ackack(&mut self, ackack: &AckAckPacket, now: Instant) {
        if let Some(sent_at) = self.outstanding_acks.remove(&ackack.ack_number.value()) {
            self.rtt.update(elapsed(now, sent_at));
        }
    }

    /// Handle a peer's DROPREQ (`draft-sharabayko-srt-01` §3.2.9): the sender
    /// has given up on delivering the inclusive sequence range
    /// `first..=last`, so they will never arrive.
    ///
    /// Without this, loss detection would NAK those numbers forever and the
    /// cumulative ack point (`next_expected`) would stall below the gap for
    /// the life of the connection. The range is removed from the loss list
    /// (stop asking) and the out-of-order set (the sender has given up on
    /// them, so anything they unblocked can no longer be delivered in order),
    /// and when the range covers `next_expected` the ack point jumps to the
    /// sequence after `last`. A `last` preceding `first` is a malformed
    /// (empty) range and ignored.
    //
    // Public so a sans-IO driver other than the tokio adapter (`crate::io`) can apply a DROPREQ
    // and the Too-Late Packet Drop fake ACK.
    pub fn skip_range(&mut self, first: u32, last: u32) {
        if seq::seq_diff(last, first) < 0 {
            return;
        }
        let reach = seq::seq_diff(last, self.next_expected);
        if reach < 0 || !u32::try_from(reach).is_ok_and(|ahead| ahead <= self.window()) {
            return;
        }
        // A repeat of a range already recorded is a no-op beyond crossing the
        // cursor: it has already been removed from the tracking sets, so the
        // two O(n) retains below are skipped (a peer flooding the same
        // DROPREQ repeatedly costs O(MAX_PENDING_SKIPS) per datagram, #2821).
        let covered = self
            .pending_skips
            .iter()
            .any(|(&f, &l)| seq::seq_leq(f, first) && seq::seq_leq(last, l));
        if covered {
            self.cross_pending_skips(&mut Vec::new());
            return;
        }
        // Both sets only ever hold sequence numbers at or below the highest
        // received, so a range that starts beyond it cannot overlap either
        // one — the DROPREQ-ahead-of-data shape does no scanning at all.
        if self
            .highest_received
            .is_none_or(|highest| seq::seq_leq(first, highest))
        {
            self.loss_list
                .retain(|s| !seq::seq_in_closed_range(*s, first, last));
            self.out_of_order
                .retain(|s| !seq::seq_in_closed_range(*s, first, last));
        }
        if seq::seq_lt(self.next_expected, first) {
            self.remember_skip(first, last);
        } else {
            self.next_expected = seq::seq_next(last);
        }
        self.cross_pending_skips(&mut Vec::new());
    }

    /// Record one not-yet-reached DROPREQ range, coalescing it with every
    /// overlapping or adjacent range already held so the map stays a set of
    /// disjoint runs (`MAX_PENDING_SKIPS` bounds the scan).
    fn remember_skip(&mut self, mut first: u32, mut last: u32) {
        let overlapping: Vec<u32> = self
            .pending_skips
            .iter()
            .filter(|&(&f, &l)| {
                seq::seq_in_closed_range(f, first, last)
                    || seq::seq_in_closed_range(l, first, last)
                    || seq::seq_in_closed_range(first, f, l)
                    || seq::seq_next(l) == first
                    || seq::seq_next(last) == f
            })
            .map(|(&f, _)| f)
            .collect();
        for key in overlapping {
            let Some(entry_last) = self.pending_skips.remove(&key) else {
                continue;
            };
            if seq::seq_lt(key, first) {
                first = key;
            }
            if seq::seq_gt(entry_last, last) {
                last = entry_last;
            }
        }
        if self.pending_skips.len() < self.bounds.max_pending_skips {
            self.pending_skips.insert(first, last);
        }
    }

    /// The parts of the inclusive circular range `first..=last` not covered
    /// by a pending DROPREQ skip, in circular order. `first..=last` spans at
    /// most the flow window, so treating each endpoint's forward distance
    /// from `first` as a plain offset is exact.
    fn uncovered_runs(&mut self, first: u32, last: u32) -> Vec<(u32, u32)> {
        if self.pending_skips.is_empty() {
            return alloc::vec![(first, last)];
        }
        let span = seq::seq_diff(last, first);
        let mut _steps = 0u64;
        let mut cuts: Vec<(u32, u32)> = self
            .pending_skips
            .iter()
            .filter_map(|(&f, &l)| {
                _steps = _steps.saturating_add(1);
                let start = seq::seq_diff(f, first);
                let end = seq::seq_diff(l, first);
                if end < 0 || start > span {
                    return None;
                }
                let start = u32::try_from(start.max(0)).ok()?;
                let end = u32::try_from(end.min(span)).ok()?;
                (start <= end).then_some((start, end))
            })
            .collect();
        #[cfg(test)]
        {
            self.skip_scan_steps = self.skip_scan_steps.saturating_add(_steps);
        }
        if cuts.is_empty() {
            return alloc::vec![(first, last)];
        }
        cuts.sort_unstable_by_key(|&(start, _)| start);
        let mut out = Vec::new();
        let mut next = 0u32;
        for (start, end) in cuts {
            if start > next {
                out.push((seq::seq_add(first, next), seq::seq_add(first, start - 1)));
            }
            next = next.max(end.saturating_add(1));
        }
        if next <= u32::try_from(span).unwrap_or(0) {
            out.push((seq::seq_add(first, next), last));
        }
        out
    }

    /// Advance the ack point over every packet already received and every
    /// DROPREQ range it has reached, pushing the received ones onto
    /// `delivered`.
    fn cross_pending_skips(&mut self, delivered: &mut Vec<u32>) {
        loop {
            while self.out_of_order.remove(&self.next_expected) {
                delivered.push(self.next_expected);
                self.next_expected = seq::seq_next(self.next_expected);
            }
            let next = self.next_expected;
            self.pending_skips.retain(|_, l| !seq::seq_lt(*l, next));
            let covering = self
                .pending_skips
                .iter()
                .find(|(f, l)| seq::seq_in_closed_range(next, **f, **l))
                .map(|(&f, &l)| (f, l));
            let Some((first, last)) = covering else {
                return;
            };
            self.pending_skips.remove(&first);
            self.next_expected = seq::seq_next(last);
        }
    }
}

/// `now - since`, clamped to zero rather than panicking on a non-monotonic
/// `now` (a caller bug, not a protocol condition this module needs to
/// reject).
fn elapsed(now: Instant, since: Instant) -> Duration {
    now.saturating_duration_since(since)
}

/// Coalesce a run of sequence numbers (already circularly increasing) into
/// [`LossListEntry`] Single/Range entries (Appendix A) — a compact NAK
/// encoding; the coalescing itself is not a spec rule.
fn coalesce(seqs: &[u32]) -> Vec<LossListEntry> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < seqs.len() {
        let start = seqs[i];
        let mut end = start;
        let mut j = i + 1;
        while j < seqs.len() && seqs[j] == seq::seq_next(end) {
            end = seqs[j];
            j += 1;
        }
        let (start, end) = (SeqNo::from_wire_masked(start), SeqNo::from_wire_masked(end));
        if start == end {
            out.push(LossListEntry::Single(start));
        } else {
            out.push(LossListEntry::Range(start, end));
        }
        i = j;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAX_TRACKED_WINDOW: u32 = 1 << 18;
    const MAX_PENDING_SKIPS: usize = 1024;
    const MAX_OUTSTANDING_ACKS: usize = 1024;
    const TEST_MTU: u32 = 1500;
    const TEST_BOUNDS: ReceiverBounds = ReceiverBounds {
        max_tracked_window: MAX_TRACKED_WINDOW,
        max_pending_skips: MAX_PENDING_SKIPS,
        max_outstanding_acks: MAX_OUTSTANDING_ACKS,
    };

    const PEER: u32 = 0xBBBB;
    const MAX_FLOW_WINDOW: u32 = 8192;

    /// A `Instant` at `d` microseconds since the test epoch.
    fn ts(d: Duration) -> Instant {
        Instant::from_micros(u64::try_from(d.as_micros()).expect("in range"))
    }

    #[test]
    fn next_timeout_is_the_full_ack_period_then_tracks_the_nak_interval() {
        let mut r = Receiver::new(PEER, 0, MAX_FLOW_WINDOW, TEST_MTU, TEST_BOUNDS);
        assert_eq!(
            r.next_deadline(),
            Some(ts(FULL_ACK_PERIOD)),
            "fresh receiver: first Full ACK at 10 ms"
        );
        let _ = r.tick(ts(FULL_ACK_PERIOD));
        assert_eq!(r.next_deadline(), Some(ts(FULL_ACK_PERIOD * 2)));
        // a gap puts a NAK deadline on the table; it can only make the deadline earlier or equal
        let _ = r.feed_data(5, Instant::from_millis(11)); // 1..=4 now lost
        assert!(
            r.next_deadline()
                .is_some_and(|t| t <= ts(FULL_ACK_PERIOD * 2))
        );
    }

    /// A deadline past the end of the clock never fires: at the last
    /// representable `Instant` the next Full ACK (and, with a loss, the next
    /// NAK) cannot be scheduled, so `next_deadline` reports `None` — not a
    /// saturated instant equal to "now" that would re-fire forever.
    #[test]
    fn next_timeout_at_the_end_of_the_clock_is_none() {
        let mut r = Receiver::new(PEER, 0, MAX_FLOW_WINDOW, TEST_MTU, TEST_BOUNDS);
        r.last_full_ack_at = Instant::from_micros(u64::MAX);
        assert_eq!(r.next_deadline(), None, "Full ACK deadline past the clock");

        // A loss adds a NAK deadline too; it is equally unrepresentable.
        r.last_nak_at = Instant::from_micros(u64::MAX);
        r.loss_list.insert(0);
        assert_eq!(r.next_deadline(), None, "NAK deadline past the clock");
    }

    #[test]
    fn in_order_arrivals_deliver_immediately_without_nak() {
        let mut r = Receiver::new(PEER, 0, MAX_FLOW_WINDOW, TEST_MTU, TEST_BOUNDS);
        for seq_number in 0..5u32 {
            let outcome = r.feed_data(seq_number, Instant::ZERO);
            assert_eq!(outcome.delivered, alloc::vec![seq_number]);
            assert!(outcome.nak.is_none());
        }
        assert_eq!(r.ack_point(), 5);
        assert_eq!(r.loss_list_len(), 0);
    }

    #[test]
    fn a_gap_triggers_an_immediate_nak_and_stalls_delivery() {
        let mut r = Receiver::new(PEER, 0, MAX_FLOW_WINDOW, TEST_MTU, TEST_BOUNDS);
        r.feed_data(0, Instant::ZERO);
        r.feed_data(1, Instant::ZERO);
        let outcome = r.feed_data(3, Instant::ZERO); // seq 2 missing
        assert!(outcome.delivered.is_empty());
        let nak = outcome.nak.expect("gap must trigger an immediate NAK");
        let ControlPacket::Nak(n) = ControlPacket::parse(&nak).unwrap() else {
            panic!("expected NAK");
        };
        assert_eq!(n.entries, alloc::vec![LossListEntry::Single(sn(2))]);
        assert_eq!(r.ack_point(), 2); // stalled at the gap
        assert_eq!(r.loss_list_len(), 1);

        // Filling the gap unblocks the buffered seq 3 too.
        let fill = r.feed_data(2, Instant::ZERO);
        assert_eq!(fill.delivered, alloc::vec![2, 3]);
        assert!(fill.nak.is_none());
        assert_eq!(r.ack_point(), 4);
        assert_eq!(r.loss_list_len(), 0);
    }

    #[test]
    fn zero_loss_tick_never_emits_a_nak() {
        let mut r = Receiver::new(PEER, 0, MAX_FLOW_WINDOW, TEST_MTU, TEST_BOUNDS);
        for seq_number in 0..5u32 {
            r.feed_data(seq_number, Instant::ZERO);
        }
        for ms in 1..200u64 {
            let out = r.tick(Instant::from_millis(ms));
            for bytes in &out {
                assert!(!matches!(
                    ControlPacket::parse(bytes).unwrap(),
                    ControlPacket::Nak(_)
                ));
            }
        }
    }

    #[test]
    fn full_ack_fires_on_the_10ms_timer_and_light_ack_on_the_64_packet_threshold() {
        let mut r = Receiver::new(PEER, 0, MAX_FLOW_WINDOW, TEST_MTU, TEST_BOUNDS);
        let out = r.tick(ts(FULL_ACK_PERIOD));
        assert_eq!(out.len(), 1);
        let ControlPacket::Ack(ack) = ControlPacket::parse(&out[0]).unwrap() else {
            panic!("expected ACK");
        };
        assert!(matches!(ack.cif, AckCif::Full { .. }));
        assert_eq!(ack.ack_number.value(), 1);

        // Under the Full ACK period, but past the light-ack packet count.
        for seq_number in 0..LIGHT_ACK_THRESHOLD {
            r.feed_data(seq_number, Instant::ZERO);
        }
        let out = r.tick(ts(FULL_ACK_PERIOD + Duration::from_millis(1)));
        // Immediately after a Full ACK, the next tick 1ms later is still
        // under the 10ms period, so a Light ACK fires instead.
        let out2 = r.tick(ts(FULL_ACK_PERIOD + Duration::from_millis(2)));
        let light =
            out.into_iter()
                .chain(out2)
                .find_map(|b| match ControlPacket::parse(&b).unwrap() {
                    ControlPacket::Ack(a) if matches!(a.cif, AckCif::Light { .. }) => Some(a),
                    _ => None,
                });
        assert!(
            light.is_some(),
            "expected a Light ACK from the 64-packet threshold"
        );
    }

    #[test]
    fn ackack_updates_rtt_from_the_measured_round_trip() {
        let mut r = Receiver::new(PEER, 0, MAX_FLOW_WINDOW, TEST_MTU, TEST_BOUNDS);
        let out = r.tick(ts(FULL_ACK_PERIOD));
        let ControlPacket::Ack(ack) = ControlPacket::parse(&out[0]).unwrap() else {
            panic!("expected ACK");
        };
        let ackack = AckAckPacket {
            ack_number: ack.ack_number,
            timestamp: SrtTimestamp::ZERO,
            dest_socket_id: SocketId::from_wire(PEER),
            libsrt_pad: false,
        };
        let sample = Duration::from_millis(20);
        r.on_ackack(&ackack, ts(FULL_ACK_PERIOD + sample));
        // moved from the 100ms initial value toward the 20ms sample.
        assert!(r.rtt() < Duration::from_millis(100));
        assert!(r.rtt() > sample);
    }

    fn nak_entries(bytes: &[u8]) -> Vec<LossListEntry> {
        let ControlPacket::Nak(n) = ControlPacket::parse(bytes).unwrap() else {
            panic!("expected NAK");
        };
        n.entries
    }

    fn sn(v: u32) -> SeqNo {
        SeqNo::try_new(v).expect("fits 31 bits")
    }

    /// r08-SRT-W2: a sequence number past the flow window is ignored, so one
    /// crafted datagram cannot inflate the loss list. 2^30 - 1 is the farthest
    /// "ahead" the 31-bit circular order allows (the old code enumerated
    /// 65 536 losses for it and then jumped `highest_received`, so the next
    /// spoofed packet added another 65 536).
    #[test]
    fn a_sequence_number_wider_than_31_bits_is_refused() {
        let mut r = Receiver::new(PEER, 0, MAX_FLOW_WINDOW, TEST_MTU, TEST_BOUNDS);
        for seq in [0x8000_0000u32, 0x8000_0001, u32::MAX] {
            let out = r.feed_data(seq, Instant::ZERO);
            assert!(out.out_of_window, "{seq:#x}");
            assert!(out.delivered.is_empty() && out.nak.is_none());
        }
        assert_eq!(r.loss_list_len(), 0);
        assert_eq!(r.highest_received, None);
        assert_eq!(r.ack_point(), 0);
    }

    /// #4944: a sequence exactly half the space ahead of the ack point
    /// underflows the signed distance cast, so the first window check lets it
    /// through. Once a small packet has moved `highest_received`, it used to
    /// enumerate almost the whole 31-bit space into the loss list.
    #[test]
    fn a_half_space_sequence_gap_is_ignored_not_enumerated() {
        let mut r = Receiver::new(PEER, 0, MAX_FLOW_WINDOW, TEST_MTU, TEST_BOUNDS);
        let _ = r.feed_data(4, Instant::ZERO);
        assert_eq!(r.loss_list_len(), 4);
        let out = r.feed_data(1 << 30, Instant::ZERO);
        assert!(out.out_of_window);
        assert!(out.delivered.is_empty() && out.nak.is_none());
        assert_eq!(r.loss_list_len(), 4);
        assert_eq!(r.highest_received, Some(4));
        assert_eq!(r.ack_point(), 0);
    }

    #[test]
    fn a_hostile_sequence_jump_is_ignored_not_enumerated() {
        let mut r = Receiver::new(PEER, 0, MAX_FLOW_WINDOW, TEST_MTU, TEST_BOUNDS);
        r.feed_data(0, Instant::ZERO);
        for jump in [(1u32 << 30) - 1, 1 << 20, 1 << 18, 5 << 16] {
            let out = r.feed_data(jump, Instant::ZERO);
            assert!(out.out_of_window, "jump to {jump} must be refused");
            assert!(out.nak.is_none());
            assert!(out.delivered.is_empty());
        }
        assert_eq!(r.loss_list_len(), 0);
        assert_eq!(r.out_of_order.len(), 0);
        assert_eq!(r.ack_point(), 1);
        // The ack point is where the window is measured from: repeating the
        // attack does not move `highest_received` either.
        assert_eq!(r.highest_received, Some(0));
    }

    /// The window boundary is exact: `next_expected + window` is accepted
    /// (and its whole gap NAKed as one range), one more is refused.
    #[test]
    fn the_flow_window_boundary_is_exact() {
        const WINDOW: u32 = 1000;
        let mut r = Receiver::new(PEER, 0, WINDOW, TEST_MTU, TEST_BOUNDS);
        let beyond = r.feed_data(WINDOW + 1, Instant::ZERO);
        assert!(beyond.out_of_window);
        assert_eq!(r.loss_list_len(), 0);

        let edge = r.feed_data(WINDOW, Instant::ZERO);
        assert!(!edge.out_of_window);
        assert_eq!(r.loss_list_len(), (WINDOW - 1) as usize + 1); // 0..WINDOW-1
        let nak = edge.nak.expect("the gap is NAKed immediately");
        // One Range entry, not 1000 singles.
        assert_eq!(
            nak_entries(&nak),
            alloc::vec![LossListEntry::Range(sn(0), sn(WINDOW - 1))]
        );
        assert!(r.out_of_order.len() <= WINDOW as usize);
    }

    /// A window larger than the receiver is willing to track is clamped, so
    /// a hostile `max_flow_window_size` cannot re-open the flood.
    #[test]
    fn an_oversized_negotiated_window_is_clamped() {
        let mut r = Receiver::new(PEER, 0, u32::MAX, TEST_MTU, TEST_BOUNDS);
        let out = r.feed_data((1 << 30) - 1, Instant::ZERO);
        assert!(out.out_of_window);
        assert_eq!(r.loss_list_len(), 0);
    }

    /// r08-SRT-W3: Full ACKs whose ACKACK never arrives are forgotten. 5 000
    /// ticks (50 s) with no ACKACK at all used to leave 5 000 entries.
    #[test]
    fn unanswered_full_acks_age_out() {
        let mut r = Receiver::new(PEER, 0, MAX_FLOW_WINDOW, TEST_MTU, TEST_BOUNDS);
        for tick in 1..=5_000u64 {
            r.tick(Instant::from_millis(10 * tick));
        }
        // Retention is max(4 x RTT, 1 s) = 1 s of 10 ms ACKs.
        let retention_acks =
            (ACK_RETENTION_FLOOR.as_millis() / FULL_ACK_PERIOD.as_millis()) as usize;
        assert!(
            r.outstanding_acks.len() <= retention_acks + 1,
            "{} outstanding ACKs retained",
            r.outstanding_acks.len()
        );
        assert!(!r.outstanding_acks.is_empty(), "recent ACKs are kept");
    }

    /// An ACKACK arriving inside the retention window still measures RTT; one
    /// that arrives after its entry aged out is ignored.
    #[test]
    fn ackack_after_expiry_is_ignored() {
        let mut r = Receiver::new(PEER, 0, MAX_FLOW_WINDOW, TEST_MTU, TEST_BOUNDS);
        let out = r.tick(ts(FULL_ACK_PERIOD));
        let ControlPacket::Ack(ack) = ControlPacket::parse(&out[0]).unwrap() else {
            panic!("expected ACK");
        };
        let ackack = AckAckPacket {
            ack_number: ack.ack_number,
            timestamp: SrtTimestamp::ZERO,
            dest_socket_id: SocketId::from_wire(PEER),
            libsrt_pad: false,
        };
        let rtt_before = r.rtt();
        // Age the entry out (no ACKACK for 10 s), then deliver the ACKACK.
        for tick in 2..=1_000u64 {
            r.tick(Instant::from_millis(10 * tick));
        }
        r.on_ackack(&ackack, ts(Duration::from_secs(10)));
        assert_eq!(r.rtt(), rtt_before, "an expired ACK must not move the RTT");
    }

    /// The hard cap: more Full ACKs than `MAX_OUTSTANDING_ACKS` inside one
    /// retention window evict the oldest rather than growing.
    #[test]
    fn outstanding_acks_are_capped() {
        let mut r = Receiver::new(PEER, 0, MAX_FLOW_WINDOW, TEST_MTU, TEST_BOUNDS);
        for _ in 0..(MAX_OUTSTANDING_ACKS * 5) {
            r.build_full_ack(Instant::ZERO);
        }
        assert_eq!(r.outstanding_acks.len(), MAX_OUTSTANDING_ACKS);
        // The survivors are the newest.
        let oldest = *r.outstanding_acks.keys().next().unwrap();
        assert_eq!(oldest as usize, MAX_OUTSTANDING_ACKS * 4 + 1);
    }

    /// r08-SRT-W4: a bursty (non-contiguous) loss list no longer becomes one
    /// datagram larger than the MTU — it is split, every datagram fits, and
    /// together they name every lost packet exactly once.
    #[test]
    fn periodic_nak_is_split_to_fit_the_mtu() {
        let mut r = Receiver::new(PEER, 0, MAX_FLOW_WINDOW, TEST_MTU, TEST_BOUNDS);
        r.feed_data(0, Instant::ZERO);
        // Receive every other packet: 2, 4, ..., 2000 → 1000 isolated losses.
        let mut lost = Vec::new();
        for q in (2..=2000u32).step_by(2) {
            r.feed_data(q, Instant::ZERO);
            lost.push(q - 1);
        }
        assert_eq!(r.loss_list_len(), 1000);

        let naks: Vec<Vec<u8>> = r
            .tick(ts(Duration::from_secs(1)))
            .into_iter()
            .filter(|b| matches!(ControlPacket::parse(b), Ok(ControlPacket::Nak(_))))
            .collect();
        assert!(naks.len() > 1, "1000 singles cannot fit one datagram");
        let mut named = Vec::new();
        for nak in &naks {
            assert!(
                nak.len() + IP_UDP_HEADER_LEN <= TEST_MTU as usize,
                "NAK of {} B exceeds the {} B MTU",
                nak.len() + IP_UDP_HEADER_LEN,
                TEST_MTU
            );
            for e in nak_entries(nak) {
                match e {
                    LossListEntry::Single(s) => named.push(s.value()),
                    other => panic!("unexpected entry {other:?}"),
                }
            }
        }
        named.sort_unstable();
        assert_eq!(named, lost);
    }

    /// The MTU is configurable: 576 gives smaller datagrams.
    #[test]
    fn nak_chunking_follows_the_configured_mtu() {
        let mut r = Receiver::new(PEER, 0, MAX_FLOW_WINDOW, TEST_MTU, TEST_BOUNDS).with_mtu(576);
        r.feed_data(0, Instant::ZERO);
        for q in (2..=400u32).step_by(2) {
            r.feed_data(q, Instant::ZERO);
        }
        let naks: Vec<Vec<u8>> = r
            .tick(ts(Duration::from_secs(1)))
            .into_iter()
            .filter(|b| matches!(ControlPacket::parse(b), Ok(ControlPacket::Nak(_))))
            .collect();
        assert!(naks.len() >= 2);
        for nak in &naks {
            assert!(nak.len() + IP_UDP_HEADER_LEN <= 576);
        }
    }

    /// A loss run that straddles the 31-bit wrap is one range in the periodic
    /// NAK (the loss list is ordered by raw value, which would split it at
    /// the wrap).
    #[test]
    fn periodic_nak_coalesces_a_loss_run_across_the_wrap() {
        const MAX: u32 = crate::packet::SEQ_NUMBER_MASK;
        let mut r = Receiver::new(PEER, MAX - 2, MAX_FLOW_WINDOW, TEST_MTU, TEST_BOUNDS);
        r.feed_data(MAX - 2, Instant::ZERO);
        let imm = r.feed_data(2, Instant::ZERO); // MAX-1, MAX, 0, 1 lost
        assert_eq!(
            nak_entries(&imm.nak.expect("gap NAK")),
            alloc::vec![LossListEntry::Range(sn(MAX - 1), sn(1))]
        );
        let naks: Vec<Vec<u8>> = r
            .tick(ts(Duration::from_secs(1)))
            .into_iter()
            .filter(|b| matches!(ControlPacket::parse(b), Ok(ControlPacket::Nak(_))))
            .collect();
        assert_eq!(naks.len(), 1);
        assert_eq!(
            nak_entries(&naks[0]),
            alloc::vec![LossListEntry::Range(sn(MAX - 1), sn(1))]
        );
    }

    /// After a DROPREQ moves the ack point past packets this receiver never
    /// saw, the next gap is measured from the ack point, not from a stale
    /// `highest_received` (which would NAK sequence numbers the sender gave
    /// up on).
    #[cfg(feature = "tokio")]
    #[test]
    fn gap_after_a_dropreq_starts_at_the_ack_point() {
        let mut r = Receiver::new(PEER, 0, MAX_FLOW_WINDOW, TEST_MTU, TEST_BOUNDS);
        r.feed_data(0, Instant::ZERO);
        r.skip_range(1, 99); // sender gave up on 1..=99
        assert_eq!(r.ack_point(), 100);
        let out = r.feed_data(105, Instant::ZERO);
        assert_eq!(
            nak_entries(&out.nak.expect("gap NAK")),
            alloc::vec![LossListEntry::Range(sn(100), sn(104))]
        );
        assert_eq!(r.loss_list_len(), 5);
    }

    /// #2860: the tracked window is clamped to `MAX_TRACKED_WINDOW` no matter
    /// how large a flow window was negotiated, and a packet beyond the clamp
    /// is rejected even though the advertised window would allow it.
    #[test]
    fn tracked_window_is_clamped_and_a_packet_beyond_it_is_out_of_window() {
        let mut r = Receiver::new(PEER, 0, u32::MAX, TEST_MTU, TEST_BOUNDS);
        assert_eq!(r.window(), MAX_TRACKED_WINDOW);
        r.feed_data(0, Instant::ZERO);
        let beyond = r.feed_data(MAX_TRACKED_WINDOW + 2, Instant::ZERO);
        assert!(beyond.out_of_window);
        assert_eq!(r.loss_list_len(), 0);
        let at_limit = r.feed_data(MAX_TRACKED_WINDOW + 1, Instant::ZERO);
        assert!(!at_limit.out_of_window);
        assert_eq!(
            r.loss_list_len(),
            usize::try_from(MAX_TRACKED_WINDOW).unwrap()
        );
    }

    /// #2860: a DROPREQ flood cannot grow the pending-skip set past
    /// `MAX_PENDING_SKIPS`.
    #[test]
    fn a_dropreq_flood_stops_at_the_pending_skip_cap() {
        let mut r = Receiver::new(PEER, 0, MAX_FLOW_WINDOW, TEST_MTU, TEST_BOUNDS);
        let flood = u32::try_from(MAX_PENDING_SKIPS).unwrap() + 48;
        for i in 0..flood {
            let s = 1000 + 2 * i;
            r.skip_range(s, s);
        }
        assert_eq!(r.pending_skips.len(), MAX_PENDING_SKIPS);
    }

    /// #2821: an in-order arrival that only advances `highest_received` must
    /// not rescan the loss list against every pending DROPREQ skip. The old
    /// `retain(.. any ..)` ran on every new-highest packet — including a
    /// fully in-order one — at `loss_list × skips` comparisons per packet.
    #[test]
    fn in_order_arrivals_do_no_skip_scan_work() {
        let mut r = Receiver::new(PEER, 0, MAX_FLOW_WINDOW, TEST_MTU, TEST_BOUNDS);
        r.feed_data(0, Instant::ZERO);
        r.feed_data(4000, Instant::ZERO); // 1..=3999 lost
        for s in 1..3000 {
            r.feed_data(s, Instant::ZERO); // ack point advances to 3000
        }
        assert_eq!(r.ack_point(), 3000);
        assert_eq!(r.loss_list_len(), 1000); // 3000..=3999 still lost
        for i in 0..64u32 {
            r.skip_range(5000 + 2 * i, 5000 + 2 * i);
        }
        assert_eq!(r.pending_skips.len(), 64);
        assert_eq!(r.loss_list_len(), 1000);

        let before = r.skip_scan_steps;
        for i in 1..=100u32 {
            let out = r.feed_data(4000 + i, Instant::ZERO);
            assert!(!out.out_of_window);
        }
        assert_eq!(r.loss_list_len(), 1000);
        assert_eq!(
            r.skip_scan_steps, before,
            "100 in-order arrivals must do no skip-map work"
        );
    }

    /// The Full ACK's ACKACK round trip pins both EWMAs to their hand-computed
    /// rule 29/30 values (10 ms then 50 ms samples).
    #[test]
    fn ackack_round_trips_pin_rtt_and_rtt_var() {
        let mut r = Receiver::new(PEER, 0, MAX_FLOW_WINDOW, TEST_MTU, TEST_BOUNDS);
        let out = r.tick(ts(FULL_ACK_PERIOD));
        let ControlPacket::Ack(ack) = ControlPacket::parse(&out[0]).unwrap() else {
            panic!("expected ACK");
        };
        let ackack = AckAckPacket {
            ack_number: ack.ack_number,
            timestamp: SrtTimestamp::ZERO,
            dest_socket_id: SocketId::from_wire(PEER),
            libsrt_pad: false,
        };
        r.on_ackack(&ackack, ts(FULL_ACK_PERIOD + Duration::from_millis(10)));
        // RTT = (7*100 000 + 10 000) / 8 = 88 750 us.
        assert_eq!(r.rtt(), Duration::from_micros(88_750));
        // RTTVar = (3*50 000 + |100 000 - 10 000|) / 4 = 60 000 us.
        assert_eq!(r.rtt_var(), Duration::from_micros(60_000));

        let out = r.tick(ts(FULL_ACK_PERIOD * 2));
        let ControlPacket::Ack(ack) = ControlPacket::parse(&out[0]).unwrap() else {
            panic!("expected ACK");
        };
        let ackack = AckAckPacket {
            ack_number: ack.ack_number,
            timestamp: SrtTimestamp::ZERO,
            dest_socket_id: SocketId::from_wire(PEER),
            libsrt_pad: false,
        };
        r.on_ackack(&ackack, ts(Duration::from_millis(70))); // 50 ms after the second ACK
        // RTT = (7*88 750 + 50 000) / 8 = 83 906 us.
        assert_eq!(r.rtt(), Duration::from_micros(83_906));
        // RTTVar = (3*60 000 + |88 750 - 50 000|) / 4 = 54 687 us.
        assert_eq!(r.rtt_var(), Duration::from_micros(54_687));
    }

    /// A Full ACK awaiting its ACKACK is retained for
    /// `ACK_RETENTION_RTTS * RTT` (5.35 s at a 1.3375 s estimate, well above
    /// the 1 s floor) and forgotten one tick past it.
    #[test]
    fn ack_retention_scales_with_the_rtt_estimate() {
        let mut r = Receiver::new(PEER, 0, MAX_FLOW_WINDOW, TEST_MTU, TEST_BOUNDS);
        r.rtt.update(Duration::from_secs(10));
        assert_eq!(r.rtt(), Duration::from_micros(1_337_500));
        let retention = Duration::from_micros(5_350_000);
        assert_eq!(retention, Duration::from_micros(1_337_500 * 4));

        let _ = r.build_full_ack(ts(Duration::from_secs(1)));
        assert_eq!(r.outstanding_acks.len(), 1);
        r.expire_outstanding_acks(ts(
            Duration::from_secs(1) + retention - Duration::from_millis(1)
        ));
        assert_eq!(r.outstanding_acks.len(), 1, "still inside the window");
        r.expire_outstanding_acks(ts(Duration::from_secs(1)
            + retention
            + Duration::from_millis(1)));
        assert_eq!(r.outstanding_acks.len(), 0, "one tick past the window");
    }

    fn periodic_nak_bytes(r: &mut Receiver, now: Instant) -> Vec<Vec<u8>> {
        r.tick(now)
            .into_iter()
            .filter(|b| matches!(ControlPacket::parse(b), Ok(ControlPacket::Nak(_))))
            .collect()
    }

    /// 400 isolated losses (4-byte Single entries) fill a 1500-byte MTU
    /// exactly 364 entries per NAK datagram, so exactly two datagrams carry
    /// them, neither past the MTU.
    #[test]
    fn periodic_nak_splits_singles_at_the_exact_mtu_fill() {
        let mut r = Receiver::new(PEER, 0, MAX_FLOW_WINDOW, TEST_MTU, TEST_BOUNDS);
        for q in (0..800u32).step_by(2) {
            r.loss_list.insert(q);
        }
        let naks = periodic_nak_bytes(&mut r, ts(Duration::from_secs(1)));
        assert_eq!(naks.len(), 2);
        assert_eq!(naks[0].len() + IP_UDP_HEADER_LEN, TEST_MTU as usize);
        assert_eq!(naks[1].len(), crate::packet::SRT_HEADER_LEN + 36 * 4);
        assert_eq!(nak_entries(&naks[0]).len(), 364);
        assert_eq!(nak_entries(&naks[1]).len(), 36);
    }

    /// A Range entry is 8 wire bytes: 300 two-packet ranges split 182/118
    /// across two MTU-sized NAK datagrams.
    #[test]
    fn periodic_nak_splits_ranges_at_the_exact_mtu_fill() {
        let mut r = Receiver::new(PEER, 0, MAX_FLOW_WINDOW, TEST_MTU, TEST_BOUNDS);
        for i in 0..300u32 {
            r.loss_list.insert(4 * i);
            r.loss_list.insert(4 * i + 1);
        }
        let naks = periodic_nak_bytes(&mut r, ts(Duration::from_secs(1)));
        assert_eq!(naks.len(), 2);
        for nak in &naks {
            assert!(nak.len() + IP_UDP_HEADER_LEN <= TEST_MTU as usize);
        }
        let first = nak_entries(&naks[0]);
        assert_eq!(first.len(), 182);
        assert!(first.iter().all(|e| matches!(e, LossListEntry::Range(..))));
        assert_eq!(nak_entries(&naks[1]).len(), 118);
    }

    /// The largest valid 31-bit sequence number is a real packet; one past it
    /// is not.
    #[test]
    fn the_largest_31_bit_sequence_number_is_in_window() {
        const MAX: u32 = crate::packet::SEQ_NUMBER_MASK;
        let mut r = Receiver::new(PEER, MAX - 2, MAX_FLOW_WINDOW, TEST_MTU, TEST_BOUNDS);
        assert_eq!(
            r.feed_data(MAX - 2, Instant::ZERO).delivered,
            alloc::vec![MAX - 2]
        );
        assert_eq!(
            r.feed_data(MAX - 1, Instant::ZERO).delivered,
            alloc::vec![MAX - 1]
        );
        let out = r.feed_data(MAX, Instant::ZERO);
        assert!(!out.out_of_window);
        assert_eq!(out.delivered, alloc::vec![MAX]);
        assert_eq!(r.ack_point(), 0);
        assert!(r.feed_data(MAX + 1, Instant::ZERO).out_of_window);
    }

    /// A DROPREQ removes its inclusive range from the loss list, and
    /// overlapping plus adjacent DROPREQs coalesce into one skip run: the next
    /// periodic NAK never re-asks for data the sender already dropped.
    #[test]
    fn dropreq_ranges_merge_and_are_subtracted_from_the_loss_list() {
        let mut r = Receiver::new(PEER, 10, MAX_FLOW_WINDOW, TEST_MTU, TEST_BOUNDS);
        r.feed_data(10, Instant::ZERO);
        let gap = r.feed_data(20, Instant::ZERO); // 11..=19 lost
        assert_eq!(
            nak_entries(&gap.nak.expect("gap NAK")),
            alloc::vec![LossListEntry::Range(sn(11), sn(19))]
        );
        assert_eq!(r.loss_list_len(), 9);

        r.skip_range(12, 14);
        let naks = periodic_nak_bytes(&mut r, ts(Duration::from_secs(1)));
        assert_eq!(naks.len(), 1);
        assert_eq!(
            nak_entries(&naks[0]),
            alloc::vec![
                LossListEntry::Single(sn(11)),
                LossListEntry::Range(sn(15), sn(19))
            ]
        );
        assert_eq!(r.loss_list_len(), 6);
        assert_eq!(r.pending_skips.get(&12), Some(&14));

        // Overlapping (13..=16) then adjacent-after (17..=17) merge into one
        // 12..=17 skip.
        r.skip_range(13, 16);
        r.skip_range(17, 17);
        assert_eq!(r.pending_skips.len(), 1);
        assert_eq!(r.pending_skips.get(&12), Some(&17));
        let naks = periodic_nak_bytes(&mut r, ts(Duration::from_secs(2)));
        assert_eq!(naks.len(), 1);
        assert_eq!(
            nak_entries(&naks[0]),
            alloc::vec![
                LossListEntry::Single(sn(11)),
                LossListEntry::Range(sn(18), sn(19))
            ]
        );
        assert_eq!(r.loss_list_len(), 3);
    }

    /// Overlapping skips inserted in either order coalesce into one disjoint
    /// run (the four overlap/adjacency predicates each contribute).
    #[test]
    fn remember_skip_coalesces_every_overlap_and_adjacency_shape() {
        let mut r = Receiver::new(PEER, 100, MAX_FLOW_WINDOW, TEST_MTU, TEST_BOUNDS);
        r.skip_range(112, 120);
        // Overlaps the existing run at its front and contains its start.
        r.skip_range(111, 114);
        assert_eq!(r.pending_skips.len(), 1);
        assert_eq!(r.pending_skips.get(&111), Some(&120));

        // Adjacent-before: 108..=111 abuts 112 from below.
        let mut r = Receiver::new(PEER, 100, MAX_FLOW_WINDOW, TEST_MTU, TEST_BOUNDS);
        r.skip_range(112, 120);
        r.skip_range(108, 111);
        assert_eq!(r.pending_skips.len(), 1);
        assert_eq!(r.pending_skips.get(&108), Some(&120));

        // Adjacent-after: 121..=125 abuts 120 from above.
        let mut r = Receiver::new(PEER, 100, MAX_FLOW_WINDOW, TEST_MTU, TEST_BOUNDS);
        r.skip_range(112, 120);
        r.skip_range(121, 125);
        assert_eq!(r.pending_skips.len(), 1);
        assert_eq!(r.pending_skips.get(&112), Some(&125));
    }

    /// A DROPREQ outside the loss list records only a skip: the loss list and
    /// ack point are untouched, and a DROPREQ wholly behind the ack point is
    /// ignored.
    #[test]
    fn a_dropreq_outside_the_loss_list_changes_nothing() {
        let mut r = Receiver::new(PEER, 10, MAX_FLOW_WINDOW, TEST_MTU, TEST_BOUNDS);
        r.feed_data(10, Instant::ZERO);
        r.feed_data(20, Instant::ZERO); // 11..=19 lost
        r.skip_range(30, 35); // ahead of the highest received
        assert_eq!(r.loss_list_len(), 9);
        assert_eq!(r.ack_point(), 11);
        assert_eq!(r.pending_skips.get(&30), Some(&35));

        r.skip_range(5, 8); // wholly behind the ack point
        assert_eq!(r.loss_list_len(), 9);
        assert_eq!(r.ack_point(), 11);

        let naks = periodic_nak_bytes(&mut r, ts(Duration::from_secs(1)));
        assert_eq!(naks.len(), 1);
        assert_eq!(
            nak_entries(&naks[0]),
            alloc::vec![LossListEntry::Range(sn(11), sn(19))]
        );
    }

    /// A skip covering the whole loss list suppresses every NAK for it.
    #[test]
    fn a_skip_over_the_whole_loss_list_suppresses_the_nak() {
        let mut r = Receiver::new(PEER, 10, MAX_FLOW_WINDOW, TEST_MTU, TEST_BOUNDS);
        r.feed_data(10, Instant::ZERO);
        r.feed_data(20, Instant::ZERO); // 11..=19 lost
        r.skip_range(11, 19);
        assert_eq!(r.loss_list_len(), 0);
        assert_eq!(r.ack_point(), 21);
        assert!(periodic_nak_bytes(&mut r, ts(Duration::from_secs(1))).is_empty());
    }

    /// A gap opened while a DROPREQ skip is pending omits the skipped run
    /// (the skip's interior is cut out, the tail after it kept).
    #[test]
    fn a_gap_opened_after_a_pending_skip_omits_the_skipped_run() {
        let mut r = Receiver::new(PEER, 0, MAX_FLOW_WINDOW, TEST_MTU, TEST_BOUNDS);
        for q in 0..6u32 {
            r.feed_data(q, Instant::ZERO);
        }
        r.skip_range(10, 12);
        let out = r.feed_data(16, Instant::ZERO); // gap 6..=15
        assert_eq!(
            nak_entries(&out.nak.expect("gap NAK")),
            alloc::vec![
                LossListEntry::Range(sn(6), sn(9)),
                LossListEntry::Range(sn(13), sn(15))
            ]
        );
    }

    /// A skip ending one before the gap's last packet keeps that last packet
    /// (the uncovered tail is still a loss).
    #[test]
    fn a_skip_ending_before_the_last_lost_packet_keeps_the_tail() {
        let mut r = Receiver::new(PEER, 0, MAX_FLOW_WINDOW, TEST_MTU, TEST_BOUNDS);
        for q in 0..6u32 {
            r.feed_data(q, Instant::ZERO);
        }
        r.skip_range(10, 14);
        let out = r.feed_data(16, Instant::ZERO); // gap 6..=15
        assert_eq!(
            nak_entries(&out.nak.expect("gap NAK")),
            alloc::vec![
                LossListEntry::Range(sn(6), sn(9)),
                LossListEntry::Single(sn(15))
            ]
        );
    }

    /// A skip whose last packet is exactly the gap's first packet hides it
    /// (a cut at offset 0 is still a cut).
    #[test]
    fn a_skip_ending_at_the_gap_start_hides_it() {
        let mut r = Receiver::new(PEER, 0, MAX_FLOW_WINDOW, TEST_MTU, TEST_BOUNDS);
        for q in 0..5u32 {
            r.feed_data(q, Instant::ZERO);
        }
        r.skip_range(12, 15);
        r.feed_data(14, Instant::ZERO); // gap 5..=13, 12..=13 skipped
        assert_eq!(r.loss_list_len(), 7); // 5..=11
        let out = r.feed_data(16, Instant::ZERO); // gap is exactly 15, skipped
        assert!(out.nak.is_none());
        assert_eq!(r.loss_list_len(), 7);
    }

    /// A skip starting exactly at the gap's last packet leaves the rest of the
    /// gap uncovered.
    #[test]
    fn a_skip_starting_at_the_last_lost_packet_is_still_a_cut() {
        let mut r = Receiver::new(PEER, 0, MAX_FLOW_WINDOW, TEST_MTU, TEST_BOUNDS);
        for q in 0..6u32 {
            r.feed_data(q, Instant::ZERO);
        }
        r.skip_range(15, 20);
        let out = r.feed_data(16, Instant::ZERO); // gap 6..=15
        assert_eq!(
            nak_entries(&out.nak.expect("gap NAK")),
            alloc::vec![LossListEntry::Range(sn(6), sn(14))]
        );
    }

    /// A packet the ack point has already passed (a DROPREQ jumped
    /// `next_expected` past `highest_received`) is a duplicate: it opens no
    /// gap, NAKs nothing and grows no loss list.
    #[test]
    fn a_packet_behind_the_ack_point_after_a_skip_opens_no_gap() {
        let mut r = Receiver::new(PEER, 0, MAX_FLOW_WINDOW, TEST_MTU, TEST_BOUNDS);
        for q in 0..6u32 {
            r.feed_data(q, Instant::ZERO);
        }
        r.skip_range(6, 20);
        assert_eq!(r.ack_point(), 21);
        let out = r.feed_data(10, Instant::ZERO);
        assert!(!out.out_of_window);
        assert!(out.delivered.is_empty());
        assert!(out.nak.is_none());
        assert_eq!(r.loss_list_len(), 0);
    }

    /// A DROPREQ whose `last` is exactly the ack point still advances it, and
    /// one reaching past the flow window is ignored entirely.
    #[test]
    fn dropreq_reach_boundaries_are_exact() {
        let mut r = Receiver::new(PEER, 0, MAX_FLOW_WINDOW, TEST_MTU, TEST_BOUNDS);
        for q in 0..6u32 {
            r.feed_data(q, Instant::ZERO);
        }
        assert_eq!(r.ack_point(), 6);
        r.skip_range(4, 6);
        assert_eq!(r.ack_point(), 7);

        let mut r = Receiver::new(PEER, 0, 1000, TEST_MTU, TEST_BOUNDS);
        r.skip_range(5000, 7000);
        assert_eq!(r.ack_point(), 0);
        assert!(r.pending_skips.is_empty());
        assert_eq!(r.loss_list_len(), 0);
    }
}
