use super::*;

/// Handshakes advance in a tracked background task, not inside
/// [`accept`](Self::accept); the routing pump is a second tracked task. Both end
/// on a [`CancellationToken`], fired when the last of {this handle, every
/// accepted [`SrtSocket`]} is dropped — so an idle listener releases its UDP
/// port the moment the handle is dropped, while connections it already
/// accepted keep being routed until they too are gone.
pub struct SrtListener {
    /// Held only so its `Drop` (cancel the tasks) runs with the handle.
    pub(super) _life: Arc<ListenerLife>,
    pub(super) local: std::net::SocketAddr,
    pub(super) udp: Arc<UdpSocket>,
    pub(super) accepted: mpsc::Receiver<Result<SrtSocket>>,
    /// Shared demux table (see [`RouteTable`]); the core and the routing pump
    /// hold the same `Arc`. Read by tests only.
    #[cfg(test)]
    pub(super) routes: RouteTable,
    pub(super) unrouted_dropped: Arc<AtomicU64>,
    pub(super) overflow_dropped: Arc<AtomicU64>,
    pub(super) send_errors: Arc<AtomicU64>,
    pub(super) refusals: watch::Receiver<ListenerRefusals>,
}

/// The handshakes a [`SrtListener`] refused over encryption ([`SrtListener::refusals`]). A caller
/// that repeats its request is counted each time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct ListenerRefusals {
    /// Refused as [`RejectionReason::Unsecure`]: the caller asked for no encryption and this
    /// listener has a passphrase, or it asked for encryption and this listener has none.
    pub unsecure: u64,
    /// Refused as [`RejectionReason::BadSecret`]: the caller's passphrase is another one.
    pub mismatched: u64,
    /// Left without an answer, because the caller's address had used up
    /// [`ListenerLimits::key_failures_per_peer`].
    pub unanswered: u64,
    /// Where the last of them came from. A UDP source address can be forged.
    pub last_peer: Option<std::net::SocketAddr>,
}

/// Owns the listener's background tasks. Dropped when the last of the
/// [`SrtListener`] handle and every accepted [`SrtSocket`] is gone; that
/// cancels the tasks, which closes the UDP socket.
#[derive(Debug)]
pub(super) struct ListenerLife {
    pub(super) cancel: CancellationToken,
    pub(super) tasks: TaskTracker,
}

impl Drop for ListenerLife {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.tasks.close();
    }
}

/// The listener's handshake state, driven by one tracked background task
/// ([`ListenerCore::run`]).
pub(super) struct ListenerCore {
    pub(super) udp: Arc<UdpSocket>,
    pub(super) config: HandshakeConfig,
    pub(super) io: IoConfig,
    /// The caller's decision about each damage report, inherited by every
    /// connection this listener accepts.
    pub(super) damage_policy: DamagePolicy,
    /// Per-listener 128-bit key for [`derive_cookie`] (`draft-sharabayko-srt-01`
    /// §4.3.1.1: "a cookie that is crafted based on host, port and current
    /// time"), drawn from the OS at [`SrtListener::bind`] and rotated every
    /// [`ListenerLimits::cookie_key_rotation`], so a cookie is neither shared across listeners
    /// nor valid for the life of the process.
    pub(super) cookie_keys: CookieKeys,
    pub(super) pending: std::collections::HashMap<std::net::SocketAddr, PendingListener>,
    pub(super) outbound_queue: std::collections::HashMap<std::net::SocketAddr, VecDeque<Vec<u8>>>,
    /// CONCLUSION responses of recently accepted connections, by source
    /// address, so a repeated CONCLUSION can be answered again (see
    /// [`RecentAccept`]).
    pub(super) recent_accepts: std::collections::HashMap<std::net::SocketAddr, RecentAccept>,
    /// Shared demux table the routing pump task consults for every inbound
    /// datagram; `drain_completed` registers a new entry for each freshly
    /// accepted connection.
    pub(super) routes: RouteTable,
    /// Datagrams the routing pump could not match to any entry in `routes`
    /// — candidate new-connection (handshake) traffic. Bounded (item 4): see
    /// [`ChannelCapacities::unrouted`].
    pub(super) unrouted_rx: mpsc::Receiver<(std::net::SocketAddr, Bytes)>,
    /// Weak, so the core never keeps the listener alive: a connection is only
    /// handed over while a handle (or another connection) still holds the
    /// `Arc`.
    pub(super) life: std::sync::Weak<ListenerLife>,
    /// Finished handshakes, for [`SrtListener::accept`].
    pub(super) accepted_tx: mpsc::Sender<Result<SrtSocket>>,
    /// Connections dropped because `accepted_tx` was full.
    pub(super) overflow_dropped: Arc<AtomicU64>,
    /// Send failures met while answering peers (counted, never queued: they
    /// must not compete with finished connections for `accepted_tx` slots).
    pub(super) send_errors: Arc<AtomicU64>,
    /// The KEKs of every handshake of this listener.
    pub(super) kek_cache: crate::crypto::KekCache,
    pub(super) key_failures: KeyFailures,
    /// Handshakes refused over encryption, for [`SrtListener::refusals`].
    pub(super) refusals: watch::Sender<ListenerRefusals>,
    /// `false` once the handle is gone: no new handshakes are served, but the
    /// task keeps draining `unrouted_rx` so the routing pump (which accepted
    /// connections still depend on) is never starved into exiting.
    pub(super) accepting: bool,
    /// When `tick_pending` last ran: the basis of [`ListenerCore::poll_timeout`].
    pub(super) last_pending_tick: Instant,
}

/// The listener's SYN-cookie key and when it was drawn. A stateless INDUCTION
/// answer stores no per-peer cookie, so the CONCLUSION is validated against
/// the current key and the one it replaced: a handshake that began just
/// before a rotation still completes.
pub(super) struct CookieKeys {
    pub(super) current: u128,
    pub(super) previous: Option<u128>,
    pub(super) drawn_at: Instant,
    pub(super) rotation: Duration,
}

impl CookieKeys {
    pub(super) fn new(now: Instant, rotation: Duration) -> Result<Self> {
        Ok(CookieKeys {
            current: random_u128()?,
            previous: None,
            drawn_at: now,
            rotation,
        })
    }

    pub(super) fn current(&self) -> u128 {
        self.current
    }

    /// Every key a CONCLUSION-phase cookie may have been issued under: the
    /// current one and the one it replaced on the last rotation.
    pub(super) fn acceptable(&self) -> impl Iterator<Item = u128> + Clone + '_ {
        core::iter::once(self.current).chain(self.previous)
    }

    /// Replace the key once it is [`ListenerLimits::cookie_key_rotation`] old. Returns whether
    /// it did. A failing OS random source keeps the old key (and is retried on
    /// the next call) rather than ending the listener.
    pub(super) fn rotate_if_due(&mut self, now: Instant) -> bool {
        if now.saturating_duration_since(self.drawn_at) < self.rotation {
            return false;
        }
        match random_u128() {
            Ok(key) => {
                self.previous = Some(self.current);
                self.current = key;
                self.drawn_at = now;
                true
            }
            Err(_) => false,
        }
    }
}

impl core::fmt::Debug for CookieKeys {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("CookieKeys")
            .field("current", &format_args!("<redacted>"))
            .field("drawn_at", &self.drawn_at)
            .finish()
    }
}

impl core::fmt::Debug for ListenerCore {
    // Manual: the cookie key must never reach a log via `{:?}` (#1142).
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ListenerCore")
            .field("local_addr", &self.udp.local_addr().ok())
            .field("cookie_keys", &self.cookie_keys)
            .field("pending", &self.pending.len())
            .field("recent_accepts", &self.recent_accepts.len())
            .finish_non_exhaustive()
    }
}

impl core::fmt::Debug for SrtListener {
    // Manual: only the address — the cookie key lives in `ListenerCore`,
    // which is never printed from here (#1142).
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SrtListener")
            .field("local_addr", &self.local)
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
pub(super) struct PendingListener {
    pub(super) handshake: ListenerHandshake,
    pub(super) params: Option<HandshakeOutput>,
    /// The peer's ISN, extracted from the INDUCTION handshake packet.
    pub(super) peer_initial_seq: u32,
    /// The `Timestamp` of the peer's CONCLUSION, which seeds the TSBPD time
    /// base (§4.5.1.1: `TsbpdTimeBase = T_NOW - HSREQ_TIMESTAMP`).
    pub(super) peer_timestamp_us: u32,
    /// When that CONCLUSION arrived: `T_NOW` of the same formula, hence the
    /// connection epoch (not the later moment `accept` happens to hand the
    /// connection over).
    pub(super) concluded_at: Option<Instant>,
    /// When this entry was created: the instant the connection started, the
    /// epoch every handshake and data timestamp counts from.
    pub(super) created_at: Instant,
    /// The last handshake datagram this entry produced — on completion, the
    /// CONCLUSION response a lost-response retransmit must be answered with.
    pub(super) last_response: Option<Vec<u8>>,
    /// This listener's own ISN for this connection, generated once when the
    /// entry was created and echoed back here (rather than re-read from
    /// `self.config` at completion) so it is guaranteed to be the exact
    /// value the [`ListenerHandshake`] was constructed with — see
    /// [`SrtListener::handle_datagram`].
    pub(super) our_initial_seq: u32,
}

/// The CONCLUSION response of an accepted connection, kept for
/// [`ListenerLimits::recent_accept_ttl`] so that when the Caller repeats its CONCLUSION (our
/// response was lost, so it never saw the handshake finish) the identical
/// response is sent again — libsrt re-answers a repeated CONCLUSION the same
/// way. Without it the repeat reaches a listener that has already forgotten
/// the handshake, nothing is sent, and the Caller times out against a
/// connection the application is already using.
#[derive(Debug)]
pub(super) struct RecentAccept {
    /// The Caller's SRT Socket ID — a repeat must carry the same one.
    pub(super) peer_socket_id: u32,
    pub(super) response: Vec<u8>,
    pub(super) accepted_at: Instant,
}

impl SrtListener {
    /// Bind an SRT listener on `addr`.
    ///
    /// # Encryption
    /// A listener configured without a passphrase rejects any peer that asks
    /// for encryption (a Key Material extension or a non-zero `Encryption
    /// Field`). A listener configured with one negotiates keys and encrypts /
    /// decrypts the data path.
    pub async fn bind<A: tokio::net::ToSocketAddrs>(
        addr: A,
        config: SrtSocketConfig,
    ) -> Result<Self> {
        let SrtSocketConfig {
            handshake: config,
            io,
            udp,
            damage_policy,
        } = config;
        io.validate()?;
        let addrs = bounded(io.timeouts.connect, "resolve", resolve_all(addr)).await?;
        let socket = Arc::new(bind_first(&addrs, &udp)?);
        let local = socket.local_addr().map_err(|e| io_err("local_addr", e))?;
        let routes: RouteTable = Arc::new(Mutex::new(std::collections::HashMap::new()));
        let (unrouted_tx, unrouted_rx) = mpsc::channel(io.channels.unrouted.get());
        let (accepted_tx, accepted) = mpsc::channel(io.channels.accept.get());
        let unrouted_dropped = Arc::new(AtomicU64::new(0));
        let overflow_dropped = Arc::new(AtomicU64::new(0));
        let send_errors = Arc::new(AtomicU64::new(0));
        let (refusals_tx, refusals) = watch::channel(ListenerRefusals::default());
        let life = Arc::new(ListenerLife {
            cancel: CancellationToken::new(),
            tasks: TaskTracker::new(),
        });

        let core = ListenerCore {
            udp: Arc::clone(&socket),
            config,
            io,
            damage_policy,
            cookie_keys: CookieKeys::new(Instant::now(), io.listener.cookie_key_rotation)?,
            pending: std::collections::HashMap::new(),
            outbound_queue: std::collections::HashMap::new(),
            recent_accepts: std::collections::HashMap::new(),
            routes: Arc::clone(&routes),
            unrouted_rx,
            life: Arc::downgrade(&life),
            accepted_tx,
            overflow_dropped: Arc::clone(&overflow_dropped),
            send_errors: Arc::clone(&send_errors),
            kek_cache: crate::crypto::KekCache::with_capacity(io.listener.max_pending),
            key_failures: KeyFailures::new(&io.listener),
            refusals: refusals_tx,
            accepting: true,
            last_pending_tick: Instant::now(),
        };
        life.tasks.spawn(routing_pump(
            Arc::clone(&socket),
            Arc::clone(&routes),
            unrouted_tx,
            Arc::clone(&unrouted_dropped),
            io.max_datagram,
            life.cancel.clone(),
        ));
        life.tasks.spawn(core.run(life.cancel.clone()));
        #[cfg(test)]
        let listener_routes = Arc::clone(&routes);
        #[cfg(test)]
        let _ = &listener_routes;
        Ok(SrtListener {
            _life: life,
            local,
            udp: socket,
            accepted,
            #[cfg(test)]
            routes: listener_routes,
            unrouted_dropped,
            overflow_dropped,
            send_errors,
            refusals,
        })
    }

    /// Datagrams dropped because the candidate-new-connection queue was full
    /// (item 4) — a handshake flood outrunning the listener's handshake task —
    /// or because they exceeded [`IoConfig::max_datagram`].
    pub fn unrouted_dropped(&self) -> u64 {
        self.unrouted_dropped.load(Ordering::Relaxed)
    }

    /// Connections that completed their handshake but were dropped because
    /// [`accept`](Self::accept) was not keeping up (the pending-accept queue
    /// holds 64); each dropped peer is sent a SHUTDOWN.
    pub fn accept_overflow_dropped(&self) -> u64 {
        self.overflow_dropped.load(Ordering::Relaxed)
    }

    /// Send failures the background task met while answering peers (for
    /// example an unreachable spoofed source). They are counted here and never
    /// surface from [`accept`](Self::accept), so a flood of them cannot displace
    /// finished connections or end an `accept` loop.
    pub fn send_errors(&self) -> u64 {
        self.send_errors.load(Ordering::Relaxed)
    }

    /// Handshakes left unanswered because their peer had used up its failed key derivations
    /// ([`ListenerLimits::key_failures_per_peer`]): a caller with a wrong passphrase, or a flood
    /// of them.
    pub fn key_requests_refused(&self) -> u64 {
        self.refusals.borrow().unanswered
    }

    /// The handshakes this listener refused over encryption, now and as they happen: await
    /// [`changed`](watch::Receiver::changed) to be told of the next one, which ends with an error
    /// when the listener does.
    pub fn refusals(&self) -> watch::Receiver<ListenerRefusals> {
        self.refusals.clone()
    }

    /// The receive buffer the kernel granted the listener's socket
    /// (`SO_RCVBUF`), in bytes. The kernel may grant less or more than
    /// [`UdpOptions::recv_buffer_bytes`] asked for (it clamps to a system
    /// maximum, and Linux doubles the request for its own bookkeeping), so a
    /// deployment checks this value rather than trusting the request.
    ///
    /// # Errors
    /// [`Error::Io`] when the socket option cannot be read.
    pub fn recv_buffer_size(&self) -> Result<usize> {
        udp_bind::recv_buffer_size(&*self.udp).map_err(|e| io_err("recv_buffer_size", e))
    }

    /// The local socket address the listener is bound to.
    pub fn local_addr(&self) -> Result<std::net::SocketAddr> {
        Ok(self.local)
    }

    /// Accept the next incoming SRT connection.
    ///
    /// Handshakes progress in the background whether or not this is being
    /// polled; this only waits for a finished one. Send errors met while
    /// answering peers are counted ([`send_errors`](Self::send_errors)), not
    /// returned.
    pub async fn accept(&mut self) -> Result<SrtSocket> {
        self.accepted.recv().await.unwrap_or(Err(Error::Io {
            kind: std::io::ErrorKind::BrokenPipe,
            context: "listener task ended",
        }))
    }
}

impl ListenerCore {
    fn queue(&mut self, src: std::net::SocketAddr, bytes: Vec<u8>) {
        self.outbound_queue.entry(src).or_default().push_back(bytes);
    }

    /// Next instant a pending handshake needs a tick; `None` when nothing is
    /// pending (an idle listener has no timer at all).
    pub(super) fn poll_timeout(&self) -> Option<Instant> {
        (self.accepting && !self.pending.is_empty())
            .then(|| self.last_pending_tick + self.io.listener.pending_tick)
    }

    /// The handshake task: answer unrouted datagrams, tick pending handshakes
    /// on a deadline, hand finished connections to [`SrtListener::accept`].
    pub(super) async fn run(mut self, cancel: CancellationToken) {
        loop {
            while self.accepting
                && let Some(conn) = self.drain_completed()
            {
                match self.accepted_tx.try_send(conn) {
                    Ok(()) => {}
                    Err(mpsc::error::TrySendError::Full(_dropped)) => {
                        // Dropping the SrtSocket sends the peer a SHUTDOWN.
                        self.overflow_dropped.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(mpsc::error::TrySendError::Closed(_)) => {
                        // The handle is gone but accepted connections may
                        // still be alive: stop serving new handshakes, keep
                        // draining so the routing pump keeps running.
                        self.accepting = false;
                        self.pending.clear();
                        self.outbound_queue.clear();
                    }
                }
            }
            let deadline = self.poll_timeout();
            tokio::select! {
                _ = cancel.cancelled() => return,
                r = self.unrouted_rx.recv() => match r {
                    Some((src, bytes)) => {
                        if !self.accepting {
                            continue;
                        }
                        // Cookie rotation no longer rides a tick: do it whenever a
                        // datagram arrives.
                        self.cookie_keys.rotate_if_due(Instant::now());
                        let _ = self.handle_datagram(src, &bytes);
                        // Raced against cancellation: a stuck send must not
                        // delay releasing the port by up to `io.timeouts.write`.
                        tokio::select! {
                            _ = cancel.cancelled() => return,
                            r = self.flush_for_peer(src) => self.count_send_error(r),
                        }
                    }
                    None => return,
                },
                _ = async {
                    match deadline {
                        Some(d) => tokio::time::sleep_until(d).await,
                        None => std::future::pending::<()>().await,
                    }
                } => {
                    self.last_pending_tick = Instant::now();
                    self.tick_pending();
                    tokio::select! {
                        _ = cancel.cancelled() => return,
                        r = self.flush_all() => self.count_send_error(r),
                    }
                }
            }
        }
    }

    /// Count a send failure (one unreachable peer must neither end the
    /// listener nor reach `accept`).
    pub(super) fn count_send_error(&self, r: Result<()>) {
        if r.is_err() {
            self.send_errors.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Whether this listener has its own crypto config (feature-gated: with
    /// the `crypto` feature compiled out there is no such field, and the
    /// adapter can never accept an encrypted connection).
    pub(super) fn local_crypto_enabled(&self) -> bool {
        #[cfg(feature = "crypto")]
        {
            self.config.crypto.is_some()
        }
        #[cfg(not(feature = "crypto"))]
        {
            false
        }
    }

    pub(super) fn handle_datagram(
        &mut self,
        src: std::net::SocketAddr,
        bytes: &[u8],
    ) -> Result<()> {
        let packet = SrtPacket::parse(bytes).map_err(|e| handshake_err("parse", e))?;

        let ctrl = match packet {
            SrtPacket::Control(c) => c,
            _ => return Ok(()),
        };

        // A repeated CONCLUSION from a Caller we already accepted means our
        // response never reached it: send the very same response again. A
        // fresh INDUCTION from the same address starts over instead.
        if let ControlPacket::Handshake(hp) = &ctrl {
            match hp.handshake_type {
                HandshakeType::Conclusion => {
                    if let Some(recent) = self.recent_accepts.get(&src)
                        && recent.peer_socket_id == hp.srt_socket_id
                        && recent.accepted_at.elapsed() < self.io.listener.recent_accept_ttl
                    {
                        let response = recent.response.clone();
                        self.queue(src, response);
                        return Ok(());
                    }
                }
                HandshakeType::Induction => {
                    self.recent_accepts.remove(&src);
                    // §4.3.1.1's SYN Cookie exists so an unverified Caller
                    // allocates nothing: answer, and keep no state (#2820).
                    return self.answer_induction(src, hp);
                }
                _ => {}
            }
        }

        // A listener without its own crypto config refuses a peer that asks
        // for encryption (a non-zero `Encryption Field` or a `KMREQ` bit),
        // since it has no passphrase to recover the SEK with. A listener that
        // does have crypto configured leaves this to the sans-IO engine, which
        // performs the Key Material exchange. (On an INDUCTION the extension
        // field is the legacy UDT socket-type value, not the Table 3 bitmask
        // — see `handshake_sm::INDUCTION_LEGACY_SOCKET_TYPE`.)
        if !self.local_crypto_enabled()
            && let ControlPacket::Handshake(hp) = &ctrl
        {
            let asks_cipher = hp.encryption_field != EncryptionField::NoEncryption;
            let asks_kmreq =
                hp.handshake_type == HandshakeType::Conclusion && hp.extension_field.kmreq();
            if asks_cipher || asks_kmreq {
                // Refuse before allocating handshake state for the
                // source; `own_socket_id` is 0 because no socket was ever
                // assigned to this refused connection.
                let rejection = build_encryption_rejection(hp, 0, &self.config)?;
                self.queue(src, rejection);
                self.pending.remove(&src);
                self.note_refusal(src, |refusals| &mut refusals.unsecure);
                return Ok(());
            }
        }

        let is_new = !self.pending.contains_key(&src);

        if is_new {
            // Only a CONCLUSION that echoes a cookie this listener issued may
            // allocate anything: an INDUCTION was answered statelessly above,
            // so a flood of guessed or spoofed ones holds no slots (#2820).
            let ControlPacket::Handshake(hp) = &ctrl else {
                return Ok(());
            };
            if hp.handshake_type != HandshakeType::Conclusion {
                return Ok(());
            }
            let Some((own_socket_id, our_initial_seq)) =
                self.validated_conclusion_ids(src, hp.srt_socket_id, hp.syn_cookie)
            else {
                return Ok(());
            };
            // The cookie proves the round trip but the table is still bounded
            // against a flood of genuinely answered Callers.
            if self.pending.len() >= self.io.listener.max_pending {
                return Ok(());
            }
            if !self.admits_key_request(src, hp) {
                self.note_refusal(src, |refusals| &mut refusals.unanswered);
                return Ok(());
            }
            let mut per_conn_config = self.config.clone();
            per_conn_config.initial_seq_number = our_initial_seq;
            let created_at = Instant::now();
            self.pending.insert(
                src,
                PendingListener {
                    handshake: ListenerHandshake::awaiting_conclusion(
                        own_socket_id,
                        hp.syn_cookie,
                        per_conn_config,
                    ),
                    params: None,
                    peer_initial_seq: hp.initial_seq_number,
                    peer_timestamp_us: 0,
                    concluded_at: None,
                    created_at,
                    last_response: None,
                    our_initial_seq,
                },
            );
        }

        let entry = self
            .pending
            .get_mut(&src)
            .ok_or(Error::InvalidField(InvalidField::new(
                "pending",
                "no pending entry",
            )))?;

        if let ControlPacket::Handshake(hp) = &ctrl
            && hp.handshake_type == HandshakeType::Conclusion
        {
            // The first CONCLUSION fixes the pair (a repeat must not move it).
            if entry.concluded_at.is_none() {
                entry.peer_timestamp_us = hp.timestamp.value();
                entry.concluded_at = Some(Instant::now());
            }
        }

        entry.handshake.set_elapsed(entry.created_at.elapsed());
        let derivations = self.kek_cache.derivations();
        let outcomes = match entry.handshake.feed_with_keks(&ctrl, &mut self.kek_cache) {
            Ok(outcomes) => outcomes,
            Err(e) => {
                if is_new {
                    self.pending.remove(&src);
                }
                return Err(handshake_err("listener feed", e));
            }
        };

        for outcome in outcomes {
            match outcome {
                HandshakeOutput::Send(bytes) => {
                    entry.last_response = Some(bytes.clone());
                    self.outbound_queue.entry(src).or_default().push_back(bytes);
                }
                HandshakeOutput::Connected(negotiated) => {
                    entry.params = Some(HandshakeOutput::Connected(negotiated));
                }
                HandshakeOutput::Rejected(reason) => {
                    if reason == RejectionReason::BadSecret
                        && self.kek_cache.derivations() != derivations
                    {
                        self.key_failures.note(src, Instant::now());
                    }
                    self.pending.remove(&src);
                    match reason {
                        RejectionReason::BadSecret => {
                            self.note_refusal(src, |refusals| &mut refusals.mismatched);
                        }
                        RejectionReason::Unsecure => {
                            self.note_refusal(src, |refusals| &mut refusals.unsecure);
                        }
                        _ => {}
                    }
                    return Err(Error::Rejected(reason));
                }
                HandshakeOutput::TimedOut => {
                    self.pending.remove(&src);
                    return Err(Error::HandshakeTimedOut { stage: "listener" });
                }
            }
        }

        Ok(())
    }

    fn note_refusal(
        &self,
        src: std::net::SocketAddr,
        count: fn(&mut ListenerRefusals) -> &mut u64,
    ) {
        self.refusals.send_modify(|refusals| {
            let count = count(refusals);
            *count = count.saturating_add(1);
            refusals.last_peer = Some(src);
        });
    }

    /// Whether the Key Material of a CONCLUSION may cost a derivation, when it costs one.
    fn admits_key_request(&self, src: std::net::SocketAddr, hp: &HandshakePacket<'_>) -> bool {
        self.key_failures.admits(src, Instant::now())
            || handshake_sm::parse_peer_extensions(hp).map_or(true, |parsed| {
                parsed
                    .km
                    .is_none_or(|km| self.kek_cache.holds(km.salt, km.x_sek.len()))
            })
    }

    /// Answer an INDUCTION without retaining any per-peer state
    /// (`draft-sharabayko-srt-01` §4.3.1.1). The response is built by the same
    /// sans-IO machine the stateful path used, then dropped: the connection's
    /// Socket ID and ISN are re-derived from the same keyed inputs when a
    /// CONCLUSION proves the Caller received this answer (#2820).
    pub(super) fn answer_induction(
        &mut self,
        src: std::net::SocketAddr,
        hp: &HandshakePacket<'_>,
    ) -> Result<()> {
        let time_bucket = unix_time_bucket();
        let secret = self.cookie_keys.current();
        let syn_cookie = derive_cookie(&src, hp.srt_socket_id, time_bucket, secret);
        let (own_socket_id, our_initial_seq) =
            self.connection_ids(&src, hp.srt_socket_id, time_bucket, secret);
        let mut per_conn_config = self.config.clone();
        per_conn_config.initial_seq_number = our_initial_seq;
        let mut handshake = ListenerHandshake::new(own_socket_id, syn_cookie, per_conn_config);
        for outcome in handshake.feed(&ControlPacket::Handshake(hp.clone()))? {
            if let HandshakeOutput::Send(bytes) = outcome {
                self.queue(src, bytes);
            }
        }
        Ok(())
    }

    /// Validate a CONCLUSION's SYN Cookie against this listener's current and
    /// previous key, across the current and previous one-minute bucket, and
    /// return the `(own socket id, our ISN)` the stateless INDUCTION answer
    /// carried for that `(peer, bucket, key)`. `None` means no state may be
    /// allocated (§4.3.1.1).
    pub(super) fn validated_conclusion_ids(
        &self,
        src: std::net::SocketAddr,
        caller_socket_id: u32,
        syn_cookie: u32,
    ) -> Option<(u32, u32)> {
        if syn_cookie == 0 {
            return None;
        }
        let origin = validate_cookie(
            &src,
            caller_socket_id,
            syn_cookie,
            unix_time_bucket(),
            self.cookie_keys.acceptable(),
        )?;
        Some(self.connection_ids(&src, caller_socket_id, origin.time_bucket, origin.secret))
    }

    /// This listener's per-connection Socket ID and ISN for a cookie issued
    /// over `(peer, caller socket id, time_bucket, secret)`, kept in libsrt's allocation
    /// range for the Socket ID (see [`MAX_SRT_SOCKET_ID`]).
    pub(super) fn connection_ids(
        &self,
        peer: &std::net::SocketAddr,
        caller_socket_id: u32,
        time_bucket: u32,
        secret: u128,
    ) -> (u32, u32) {
        let (socket_id, initial_seq) =
            derive_listener_ids(peer, caller_socket_id, time_bucket, secret);
        (socket_id % MAX_SRT_SOCKET_ID + 1, initial_seq)
    }

    pub(super) fn tick_pending(&mut self) {
        let mut to_remove = Vec::new();
        for (addr, entry) in self.pending.iter_mut() {
            entry.handshake.set_elapsed(entry.created_at.elapsed());
            for outcome in entry.handshake.tick(self.io.listener.pending_tick) {
                match outcome {
                    HandshakeOutput::Send(bytes) => {
                        self.outbound_queue
                            .entry(*addr)
                            .or_default()
                            .push_back(bytes);
                    }
                    HandshakeOutput::TimedOut => {
                        to_remove.push(*addr);
                    }
                    _ => {}
                }
            }
        }
        for addr in to_remove {
            self.pending.remove(&addr);
            // A timed-out peer will never see another packet: drop its queued
            // handshake bytes too, so `outbound_queue` cannot grow per-source
            // without bound under a flood.
            self.outbound_queue.remove(&addr);
        }
        self.recent_accepts
            .retain(|_, r| r.accepted_at.elapsed() < self.io.listener.recent_accept_ttl);
    }

    /// Remember an accepted connection's CONCLUSION response (bounded: expired
    /// entries are reaped first, then the oldest is evicted if still full).
    pub(super) fn remember_accept(&mut self, addr: std::net::SocketAddr, recent: RecentAccept) {
        self.recent_accepts
            .retain(|_, r| r.accepted_at.elapsed() < self.io.listener.recent_accept_ttl);
        if self.recent_accepts.len() >= self.io.listener.max_pending
            && let Some(oldest) = self
                .recent_accepts
                .iter()
                .min_by_key(|(_, r)| r.accepted_at)
                .map(|(a, _)| *a)
        {
            self.recent_accepts.remove(&oldest);
        }
        self.recent_accepts.insert(addr, recent);
    }

    pub(super) fn drain_completed(&mut self) -> Option<Result<SrtSocket>> {
        // Every handle is gone: nothing may be handed over (the cancel token
        // ends this task right after).
        let life = self.life.upgrade()?;
        let addr = self
            .pending
            .iter()
            .find(|(_, p)| {
                p.params.is_some()
                    && matches!(p.handshake.state(), ListenerHandshakeState::Connected)
            })
            .map(|(addr, _)| *addr)?;

        let entry = self.pending.remove(&addr)?;
        // `Connected` entries always carry negotiated parameters, but a
        // missing one must not panic the accept loop.
        let Some(negotiated) = entry.handshake.negotiated() else {
            return Some(Err(Error::InvalidField(InvalidField::new(
                "listener handshake",
                "Connected without negotiated parameters",
            ))));
        };
        let peer_initial_seq = entry.peer_initial_seq;
        // The peer's negotiated SRT Socket ID (distinct from its ISN above).
        let peer_socket_id = negotiated.peer_socket_id;
        // This listener's own Socket ID for this connection — the value a
        // real peer's packets carry as `dest_socket_id` from here on, and so
        // the key the routing pump demultiplexes by (item 2; see
        // [`routing_pump`]).
        let own_socket_id = negotiated.own_socket_id;
        // The exact ISN this listener generated for `entry` at INDUCTION
        // time (`handle_datagram`) — not `self.config.initial_seq_number`,
        // which is the listener-wide template and no longer carries the
        // per-connection value once randomized.
        let our_initial_seq = entry.our_initial_seq;
        let concluded_at = entry.concluded_at.unwrap_or_else(Instant::now);
        let epoch = entry.created_at;
        let tsbpd_time_base = tsbpd_time_base_at(epoch, concluded_at, entry.peer_timestamp_us);
        let drift_window = NonZeroU32::new(self.io.drift_sample_count)?;

        if let Some(response) = entry.last_response.clone() {
            self.remember_accept(
                addr,
                RecentAccept {
                    peer_socket_id,
                    response,
                    accepted_at: concluded_at,
                },
            );
        }

        // Register this connection's own route in the shared demux table
        // (issue #1029) *before* handing off to its driver task — the
        // routing pump must never see a datagram naming this connection's
        // Socket ID land in `unrouted_rx` again once this connection exists.
        let (tx, rx) = mpsc::channel(self.io.channels.rx.get());
        let stats = Arc::new(Counters::default());
        lock(&self.routes).insert(
            own_socket_id,
            RouteEntry {
                addr,
                tx,
                stats: Arc::clone(&stats),
            },
        );

        // Share the listener's Arc<UdpSocket> with the connection's driver.
        let conn = SrtSocket::spawn(ConnParams {
            udp: Arc::clone(&self.udp),
            peer_addr: addr,
            rx,
            stats,
            route_cleanup: RouteCleanup(Some((own_socket_id, Arc::clone(&self.routes)))),
            forwarder_guard: TaskGuard(None),
            life: Some(life),
            read_idle: self.io.timeouts.read_idle,
            write: self.io.timeouts.write,
            our_initial_seq,
            peer_initial_seq,
            peer_socket_id,
            epoch,
            tsbpd_time_base,
            negotiated: negotiated.clone(),
            damage_policy: self.damage_policy.clone(),
            crypto_thresholds: self.io.km_refresh_thresholds,
            cadence: self.io.cadence,
            close: self.io.close,
            arq: self.io.arq,
            drift_window,
            send_channel_capacity: self.io.channels.send,
            deliver_channel_capacity: self.io.channels.deliver,
            max_bw: self.io.max_bw,
            refuse_cleartext: self.io.refuse_cleartext,
            handshake: self.io.timeouts.handshake,
            key_refresh_seed: random_seed().ok()?,
        });
        Some(Ok(conn))
    }

    /// Remove and return what is queued for `addr`: a queue is a staging area, so a source that
    /// is not pending keeps no entry once it is sent (or fails to be).
    pub(super) fn take_queued(&mut self, addr: &std::net::SocketAddr) -> VecDeque<Vec<u8>> {
        self.outbound_queue.remove(addr).unwrap_or_default()
    }

    pub(super) async fn flush_for_peer(&mut self, addr: std::net::SocketAddr) -> Result<()> {
        for bytes in self.take_queued(&addr) {
            send_bounded(&self.udp, &bytes, addr, self.io.timeouts.write, "send_to").await?;
        }
        Ok(())
    }

    pub(super) async fn flush_all(&mut self) -> Result<()> {
        let addrs: Vec<std::net::SocketAddr> = self.outbound_queue.keys().copied().collect();
        for addr in addrs {
            self.flush_for_peer(addr).await?;
        }
        Ok(())
    }
}

/// The single task that ever calls `recv_from` on a [`SrtListener`]'s
/// shared socket, demultiplexing every datagram the way libsrt does (item 2,
/// draft §4.3.1): Destination Socket ID `0` always means "not yet
/// an established connection" and goes to `unrouted_tx` (`accept`'s own
/// input — every handshake packet this crate's Caller sends carries `0`
/// there, see `caller.rs`); any other ID must match a `routes` entry *and*
/// that entry's accepted source address, or the datagram is dropped — an ID
/// nothing accepted, or one accepted from a different address, has no
/// legitimate connection to reach. This is what makes it safe for the
/// listener's `accept` loop and every accepted connection's driver task to
/// run concurrently without racing each other for the same socket's
/// `recv_from`.
pub(super) async fn routing_pump(
    udp: Arc<UdpSocket>,
    routes: RouteTable,
    unrouted_tx: mpsc::Sender<(std::net::SocketAddr, Bytes)>,
    unrouted_dropped: Arc<AtomicU64>,
    max_datagram: usize,
    cancel: CancellationToken,
) {
    let mut scratch = vec![0u8; max_datagram + 1];
    loop {
        let received = tokio::select! {
            _ = cancel.cancelled() => break,
            r = recv_datagram(&udp, &mut scratch, max_datagram, &unrouted_dropped) => r,
        };
        let (bytes, src) = match received {
            Ok(Some(v)) => v,
            Ok(None) => continue, // oversize: dropped and counted.
            Err(_) => break,      // socket error — end the pump.
        };
        match crate::packet::peek_dest_socket_id(&bytes) {
            Some(0) | None => {
                // `0` (candidate new connection) or too short to carry a
                // full header at all — either way, not a routable
                // established-connection packet; hand it to the handshake
                // task, which parses (and rejects malformed bytes) properly.
                if unrouted_tx.try_send((src, bytes)).is_err() {
                    if unrouted_tx.is_closed() {
                        // The handshake task is gone; nothing more this pump can do.
                        break;
                    }
                    unrouted_dropped.fetch_add(1, Ordering::Relaxed);
                }
            }
            Some(id) => {
                let route = lock(&routes).get(&id).cloned();
                // No `route` entry (no connection was ever accepted with
                // this ID), or one exists but from a different source
                // address, is never routed — spoofed-source packets
                // included.
                if let Some(entry) = route
                    && entry.addr == src
                    && entry.tx.try_send(bytes).is_err()
                    && !entry.tx.is_closed()
                {
                    // A closed channel would instead mean the
                    // connection's driver has already exited (it
                    // removes its own entry on the way out — see
                    // `RouteCleanup`), a benign race, not counted; a
                    // still-open-but-full channel is this connection's
                    // own backpressure (item 4).
                    entry.stats.rx_dropped.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }
}
