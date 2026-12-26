use super::*;

/// Created by [`SrtSocket::connect`] (caller role) or
/// [`SrtListener::accept`] (listener role). The protocol itself runs on a
/// background [`tokio`] task the handle owns; [`send`](Self::send) enqueues an
/// application payload and [`recv`](Self::recv) awaits a delivered one.
/// Dropping the handle sends the peer a SHUTDOWN (§3.2.7) and aborts the
/// driver task.
#[derive(Debug)]
pub struct SrtSocket {
    peer_addr: std::net::SocketAddr,
    /// Application payloads flowing to the driver task for transmission.
    to_driver: mpsc::Sender<Outgoing>,
    /// TSBPD/ARQ-delivered payloads and damage reports flowing back from the
    /// driver task, in delivery order.
    from_driver: mpsc::Receiver<Delivered>,
    /// Damage reports received ahead of a payload the caller asked for with
    /// [`SrtSocket::recv`], held for [`SrtSocket::next_damage`].
    pending_damage: VecDeque<Damage>,
    /// The driver task; joined by [`Self::close`] and detached on drop after a close request.
    driver: Option<tokio::task::JoinHandle<()>>,
    stats: Arc<Counters>,
    /// The connection's socket, for the receive-buffer query.
    udp: Arc<UdpSocket>,
    /// Signals the graceful close, independent of the data channel's backpressure.
    close_tx: mpsc::Sender<()>,
    /// Set by the driver when a close linger expires with packets still unacknowledged.
    close_damage: Arc<std::sync::Mutex<Option<Damage>>>,
    /// Keeps a listener's background tasks alive while this accepted
    /// connection is; `None` for a [`connect`](Self::connect)ed caller.
    _life: Option<Arc<ListenerLife>>,
}

impl SrtSocket {
    /// Connect to a remote SRT peer as a Caller.
    ///
    /// # Encryption
    /// With `crypto` set in the [`HandshakeConfig`], the adapter negotiates
    /// keys in the handshake and encrypts outgoing / decrypts incoming data
    /// packets (AES-CTR, draft section 6) on this connection.
    ///
    /// # Errors
    /// [`Error::Rejected`] carries the peer's [`RejectionReason`];
    /// [`Error::HandshakeTimedOut`] means the peer never answered within the
    /// handshake budget; [`Error::Handshake`] wraps an engine failure with the
    /// stage it happened in.
    pub async fn connect<A: tokio::net::ToSocketAddrs>(
        remote_addr: A,
        config: SrtSocketConfig,
    ) -> Result<Self> {
        let peer = bounded(
            config.io.timeouts.connect,
            "resolve",
            resolve_one(remote_addr, None),
        )
        .await?;
        let unspecified = if peer.is_ipv4() {
            std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED)
        } else {
            std::net::IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED)
        };
        let local = std::net::SocketAddr::new(unspecified, 0);
        Self::connect_from(local, peer, config).await
    }

    /// Connect from a specific local address.
    ///
    /// # Encryption
    /// Like [`Self::connect`], negotiates and applies payload encryption when
    /// `crypto` is set in the [`HandshakeConfig`].
    pub async fn connect_from<A: tokio::net::ToSocketAddrs>(
        local_addr: std::net::SocketAddr,
        remote_addr: A,
        config: SrtSocketConfig,
    ) -> Result<Self> {
        let socket = bounded(config.io.timeouts.connect, "bind", async {
            bind_socket(local_addr, &config.udp)
        })
        .await?;
        Self::connect_from_socket(socket, remote_addr, config).await
    }

    /// Like [`Self::connect_from`], but takes an already-bound UDP socket
    /// instead of binding one. The socket's own local address is used as the
    /// connection's local endpoint, which lets a caller hold the port from
    /// bind to use and avoid a bind/read/drop/rebind race.
    ///
    /// # Errors
    /// Same as [`Self::connect_from`].
    pub async fn connect_from_socket<A: tokio::net::ToSocketAddrs>(
        socket: tokio::net::UdpSocket,
        remote_addr: A,
        config: SrtSocketConfig,
    ) -> Result<Self> {
        let SrtSocketConfig {
            handshake: config,
            io,
            damage_policy,
            ..
        } = config;
        io.validate()?;
        let max_datagram = io.max_datagram;
        let local_addr = socket.local_addr().map_err(|e| io_err("local_addr", e))?;
        let peer = bounded(
            io.timeouts.connect,
            "resolve",
            resolve_one(remote_addr, Some(local_addr)),
        )
        .await?;
        let socket = Arc::new(socket);

        // Both this Caller's own Socket ID and its ISN must be freshly
        // generated per connection, not carried over from `config` (whose
        // `initial_seq_number` a caller may leave at its `0` default) —
        // `draft-sharabayko-srt-01` §3/§4.3.1.1 expects both random, and a
        // fixed or predictable pair lets an off-path party that knows the
        // 4-tuple guess a live connection's wire identifiers outright.
        let own_socket_id = random_socket_id()?;
        let mut config = config;
        config.initial_seq_number = random_isn()?;
        let mut hs =
            CallerHandshake::new(own_socket_id, config.clone(), random_connection_nonce()?);

        let epoch = Instant::now();
        hs.set_elapsed(epoch.elapsed());
        let induction = hs.start().map_err(|e| handshake_err("caller start", e))?;
        send_bounded(
            &socket,
            &induction,
            peer,
            io.timeouts.write,
            "send induction",
        )
        .await?;

        // Re-send an unanswered request every `IoConfig::cadence`
        // (each tick hands the engine its own elapsed time), and give up at
        // `IoConfig::handshake` whatever the retry budget says.
        let tick_period = io.cadence.handshake_retransmit;
        let mut ticker = tokio::time::interval_at(Instant::now() + tick_period, tick_period);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let deadline = Instant::now() + io.timeouts.handshake;
        let mut scratch = vec![0u8; max_datagram + 1];
        // The handshake loop has no `SocketStats` yet; oversize datagrams are
        // simply ignored (the real peer retransmits).
        let hs_oversize = AtomicU64::new(0);

        loop {
            enum Event {
                Datagram(Bytes, std::net::SocketAddr),
                Oversize,
                Tick,
                Deadline,
            }
            let event = tokio::select! {
                r = recv_datagram(&socket, &mut scratch, max_datagram, &hs_oversize) => {
                    match r.map_err(|e| io_err("recv hs", e))? {
                        Some((bytes, src)) => Event::Datagram(bytes, src),
                        None => Event::Oversize,
                    }
                }
                _ = ticker.tick() => Event::Tick,
                _ = tokio::time::sleep_until(deadline) => Event::Deadline,
            };

            let (outputs, received) = match event {
                Event::Deadline => {
                    return Err(Error::HandshakeTimedOut {
                        stage: "caller connect",
                    });
                }
                Event::Oversize => continue,
                Event::Tick => {
                    hs.set_elapsed(epoch.elapsed());
                    (hs.tick(tick_period), None)
                }
                Event::Datagram(bytes, src) => {
                    // A packet from anyone but the peer we're connecting to
                    // (some unrelated traffic that happened to land on this
                    // freshly bound port) must not fail the connect — ignore
                    // it and keep waiting for the real peer.
                    if src != peer {
                        continue;
                    }
                    // Likewise, a packet that isn't a well-formed Handshake
                    // control packet right now (a stray Keep-Alive, a
                    // resent/duplicate reply, garbage) must not fail the
                    // connect either — only a genuine handshake rejection or
                    // timeout does that.
                    hs.set_elapsed(epoch.elapsed());
                    let Ok(outputs) = hs.feed_bytes(&bytes) else {
                        continue;
                    };
                    (outputs, Some(bytes))
                }
            };

            for outcome in outputs {
                match outcome {
                    HandshakeOutput::Send(bytes) => {
                        send_bounded(&socket, &bytes, peer, io.timeouts.write, "send hs").await?;
                    }
                    HandshakeOutput::Connected(params) => {
                        // `Connected` only ever comes out of `feed_bytes`, so
                        // the datagram that completed the handshake is still
                        // in `buf`. The peer's ISN (seeds ARQ/TSBPD sequence
                        // tracking) and handshake timestamp (seeds the TSBPD
                        // time base, rule 12) are carried in those bytes; the
                        // peer's SRT Socket ID (the wire `dest_socket_id`
                        // for every outgoing packet) is the negotiated
                        // `params.peer_socket_id` — the two ids are unrelated
                        // values (§3).
                        //
                        // `peer_handshake` errors (rather than defaulting to
                        // 0) if the very bytes that just drove the handshake
                        // state machine to `Connected` fail to re-parse as a
                        // Handshake control packet — an internal
                        // inconsistency. A silent `0` fallback would be
                        // indistinguishable from a genuine ISN of 0 and would
                        // seed ARQ/TSBPD sequence tracking wrong for the life
                        // of the connection.
                        let received = received.ok_or(Error::InvalidField(InvalidField::new(
                            "handshake",
                            "Connected without a received datagram",
                        )))?;
                        let peer_hs = peer_handshake(&received)?;
                        return Self::established(
                            socket,
                            peer,
                            config.initial_seq_number,
                            &params,
                            peer_hs,
                            epoch,
                            max_datagram,
                            &io,
                            damage_policy,
                        );
                    }
                    HandshakeOutput::Rejected(reason) => return Err(Error::Rejected(reason)),
                    HandshakeOutput::TimedOut => {
                        return Err(Error::HandshakeTimedOut {
                            stage: "caller retransmit budget",
                        });
                    }
                }
            }
        }
    }

    /// Wire up a connected socket from a completed handshake (Caller or
    /// Rendezvous): a dedicated-socket forwarder feeding the same
    /// `Driver::rx` path a listener-accepted connection uses (issue #1029),
    /// seeded from the peer's ISN and handshake timestamp (TSBPD rule 12).
    pub(super) fn established(
        socket: Arc<UdpSocket>,
        peer: std::net::SocketAddr,
        our_initial_seq: u32,
        params: &handshake_sm::NegotiatedParams,
        peer_hs: PeerHandshake,
        epoch: Instant,
        max_datagram: usize,
        io: &IoConfig,
        damage_policy: DamagePolicy,
    ) -> Result<SrtSocket> {
        // This socket is exclusively this connection's own (bound fresh by
        // the connect/rendezvous call, never shared) - no demux table needed.
        let stats = Arc::new(Counters::default());
        let (rx, forwarder) = spawn_dedicated_socket_forwarder(
            Arc::clone(&socket),
            peer,
            Arc::clone(&stats),
            max_datagram,
            io.channels.rx,
        );
        Ok(SrtSocket::spawn(ConnParams {
            udp: socket,
            peer_addr: peer,
            rx,
            stats,
            route_cleanup: RouteCleanup(None),
            forwarder_guard: TaskGuard(Some(forwarder)),
            life: None,
            read_idle: io.timeouts.read_idle,
            write: io.timeouts.write,
            our_initial_seq,
            peer_initial_seq: peer_hs.initial_seq_number,
            peer_socket_id: params.peer_socket_id,
            epoch,
            tsbpd_time_base: tsbpd_time_base_at(epoch, Instant::now(), peer_hs.timestamp_us),
            negotiated: params.clone(),
            damage_policy,
            crypto_thresholds: io.km_refresh_thresholds,
            cadence: io.cadence,
            close: io.close,
            arq: io.arq,
            drift_window: NonZeroU32::new(io.drift_sample_count)
                .ok_or_else(|| Error::invalid_config("drift_sample_count", "must be at least 1"))?,
            send_channel_capacity: io.channels.send,
            deliver_channel_capacity: io.channels.deliver,
            max_bw: io.max_bw,
            refuse_cleartext: io.refuse_cleartext,
            handshake: io.timeouts.handshake,
            key_refresh_seed: random_seed()?,
        }))
    }

    /// Establish a connection with a peer in **Rendezvous** mode
    /// (`draft-sharabayko-srt-01` §4.3.2): both sides bind a known local port
    /// and send to each other's address at the same time, so neither is
    /// Caller or Listener; the cookie contest picks Initiator / Responder.
    /// Runs the sans-IO [`crate::rendezvous::RendezvousHandshake`] over a UDP
    /// socket bound to `local_addr` (its port must be the one the peer targets).
    ///
    /// # Errors
    /// [`Error::Rejected`] carries the peer's [`RejectionReason`];
    /// [`Error::HandshakeTimedOut`] means the peer never completed the
    /// exchange within the handshake budget.
    pub async fn rendezvous<A: tokio::net::ToSocketAddrs>(
        local_addr: std::net::SocketAddr,
        remote_addr: A,
        config: SrtSocketConfig,
    ) -> Result<Self> {
        let socket = bounded(config.io.timeouts.connect, "bind", async {
            bind_socket(local_addr, &config.udp)
        })
        .await?;
        Self::rendezvous_from_socket(socket, remote_addr, config).await
    }

    /// Like [`Self::rendezvous`], but takes an already-bound UDP socket
    /// instead of binding one. The socket's own local address is used as the
    /// connection's local endpoint, which lets a caller hold the port from
    /// bind to use and avoid a bind/read/drop/rebind race.
    ///
    /// # Errors
    /// Same as [`Self::rendezvous`].
    pub async fn rendezvous_from_socket<A: tokio::net::ToSocketAddrs>(
        socket: tokio::net::UdpSocket,
        remote_addr: A,
        config: SrtSocketConfig,
    ) -> Result<Self> {
        let SrtSocketConfig {
            handshake: config,
            io,
            damage_policy,
            ..
        } = config;
        io.validate()?;
        let max_datagram = io.max_datagram;
        let local_addr = socket.local_addr().map_err(|e| io_err("local_addr", e))?;
        let peer = bounded(
            io.timeouts.connect,
            "resolve",
            resolve_one(remote_addr, Some(local_addr)),
        )
        .await?;
        let socket = Arc::new(socket);

        // Fresh per-connection Socket ID, ISN and cookie (a zero cookie is
        // never drawn: it is the "no cookie yet" value on the wire).
        let own_socket_id = random_socket_id()?;
        let mut config = config;
        config.initial_seq_number = random_isn()?;
        let mut own_cookie = random_u32()?;
        while own_cookie == 0 {
            own_cookie = random_u32()?;
        }
        let mut hs = crate::rendezvous::RendezvousHandshake::new(
            own_socket_id,
            own_cookie,
            config.clone(),
            random_connection_nonce()?,
        );
        let epoch = Instant::now();
        hs.set_elapsed(epoch.elapsed());
        let first = hs
            .start()
            .map_err(|e| handshake_err("rendezvous start", e))?;
        send_bounded(&socket, &first, peer, io.timeouts.write, "send waveahand").await?;

        let tick_period = io.cadence.handshake_retransmit;
        let mut ticker = tokio::time::interval_at(Instant::now() + tick_period, tick_period);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let deadline = Instant::now() + io.timeouts.handshake;
        let mut scratch = vec![0u8; max_datagram + 1];
        let hs_oversize = AtomicU64::new(0);
        // The newest Handshake packet the peer sent: every one carries the
        // peer's ISN, and the freshest timestamp seeds the TSBPD time base.
        // (A Responder promoted to Connected by a data packet, recovery
        // rule 3, completes on a non-handshake datagram.)
        let mut last_peer_hs: Option<PeerHandshake> = None;

        loop {
            enum Event {
                Datagram(Bytes, std::net::SocketAddr),
                Oversize,
                Tick,
                Deadline,
            }
            let event = tokio::select! {
                r = recv_datagram(&socket, &mut scratch, max_datagram, &hs_oversize) => {
                    match r.map_err(|e| io_err("recv hs", e))? {
                        Some((bytes, src)) => Event::Datagram(bytes, src),
                        None => Event::Oversize,
                    }
                }
                _ = ticker.tick() => Event::Tick,
                _ = tokio::time::sleep_until(deadline) => Event::Deadline,
            };

            let outputs = match event {
                Event::Deadline => {
                    return Err(Error::HandshakeTimedOut {
                        stage: "rendezvous connect",
                    });
                }
                Event::Oversize => continue,
                Event::Tick => {
                    hs.set_elapsed(epoch.elapsed());
                    hs.tick(tick_period)
                }
                Event::Datagram(bytes, src) => {
                    if src != peer {
                        continue;
                    }
                    hs.set_elapsed(epoch.elapsed());
                    match SrtPacket::parse(&bytes) {
                        Ok(SrtPacket::Control(ControlPacket::Handshake(hp))) => {
                            let fed = hs.feed_bytes(&bytes);
                            if hs.peer_socket_id() == Some(hp.srt_socket_id) {
                                last_peer_hs = Some(PeerHandshake {
                                    initial_seq_number: hp.initial_seq_number,
                                    timestamp_us: hp.timestamp.value(),
                                });
                            }
                            match fed {
                                Ok(o) => o,
                                Err(_) => continue,
                            }
                        }
                        // A data packet before we are Connected: missing-
                        // packet recovery rule 3 (a Responder stuck in
                        // Initiated is promoted; anything else is a no-op).
                        Ok(SrtPacket::Data(_)) => match hs.on_recovery_trigger() {
                            Ok(o) => o,
                            Err(_) => continue,
                        },
                        // Any other control packet is fed straight to the
                        // engine, which applies the same recovery rule.
                        Ok(SrtPacket::Control(c)) => match hs.feed(&c) {
                            Ok(o) => o,
                            Err(_) => continue,
                        },
                        Err(_) => continue,
                    }
                }
            };

            for outcome in outputs {
                match outcome {
                    HandshakeOutput::Send(bytes) => {
                        send_bounded(&socket, &bytes, peer, io.timeouts.write, "send hs").await?;
                    }
                    HandshakeOutput::Connected(params) => {
                        let peer_hs =
                            last_peer_hs.ok_or(Error::InvalidField(InvalidField::new(
                                "handshake",
                                "Connected without having received a peer Handshake packet",
                            )))?;
                        return Self::established(
                            socket,
                            peer,
                            config.initial_seq_number,
                            &params,
                            peer_hs,
                            epoch,
                            max_datagram,
                            &io,
                            damage_policy,
                        );
                    }
                    HandshakeOutput::Rejected(reason) => return Err(Error::Rejected(reason)),
                    HandshakeOutput::TimedOut => {
                        return Err(Error::HandshakeTimedOut {
                            stage: "rendezvous retransmit budget",
                        });
                    }
                }
            }
        }
    }

    /// Build the engine state, spawn its background driver task, and return
    /// the [`SrtSocket`] handle wired to it.
    pub(super) fn spawn(p: ConnParams) -> Self {
        let (to_driver, app_out) = mpsc::channel::<Outgoing>(p.send_channel_capacity.get());
        let (deliver, from_driver) = mpsc::channel::<Delivered>(p.deliver_channel_capacity.get());
        let (close_tx, close_rx) = mpsc::channel::<()>(1);

        let udp = Arc::clone(&p.udp);
        let peer_addr = p.peer_addr;
        let stats = Arc::clone(&p.stats);
        let life = p.life.clone();
        let close_damage = Arc::new(std::sync::Mutex::new(None));
        let epoch = p.epoch;
        let mut driver = Driver::new(epoch, p, deliver);
        driver.close_rx = close_rx;
        driver.close_keepalive = Some(close_tx.clone());
        driver.close_damage = Arc::clone(&close_damage);
        let handle = tokio::spawn(driver.run(app_out));

        SrtSocket {
            peer_addr,
            to_driver,
            from_driver,
            pending_damage: VecDeque::new(),
            driver: Some(handle),
            stats,
            udp,
            close_tx,
            close_damage,
            _life: life,
        }
    }

    /// Enqueue a payload for transmission to the peer.
    ///
    /// Returns once the payload is handed to the driver task — actual
    /// transmission, ACK/NAK handling, and retransmission all happen on that
    /// task. Waits (applying backpressure) while the sender already holds a
    /// full flow window of unacknowledged packets or the hand-off queue is
    /// full. Fails only if the driver task has stopped (peer shut down, went
    /// silent, or a connection error).
    pub async fn send(&mut self, payload: &[u8]) -> Result<()> {
        self.send_bytes(Bytes::copy_from_slice(payload)).await
    }

    /// Like [`send`](Self::send) but takes ownership of an already-built
    /// [`Bytes`], so the hand-off to the driver task does not copy it.
    pub async fn send_bytes(&mut self, payload: Bytes) -> Result<()> {
        let handed_over_at = Instant::now();
        let outgoing = Outgoing {
            payload,
            handed_over_at,
        };
        self.to_driver.send(outgoing).await.map_err(|_| Error::Io {
            kind: std::io::ErrorKind::BrokenPipe,
            context: "send",
        })
    }

    /// Close this connection after every handed-over packet has been acknowledged, or the
    /// caller's [`CloseTimings`] bound has expired. Returns the damage report when the linger
    /// expired with packets still unacknowledged; the same report travels through
    /// [`Self::recv_event`]. Sending SHUTDOWN and ending the driver are waited for before this
    /// returns.
    ///
    /// # Errors
    /// [`Error::Io`] when the driver task can no longer be reached or it failed.
    pub async fn close(&mut self) -> Result<Option<Damage>> {
        if let Some(handle) = self.driver.take() {
            let _ = self.close_tx.send(()).await;
            handle
                .await
                .map_err(|_| Error::io(std::io::ErrorKind::Other, "srt close"))?;
        }
        let damage = self
            .close_damage
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        Ok(damage)
    }

    /// The peer's socket address.
    pub fn peer_addr(&self) -> std::net::SocketAddr {
        self.peer_addr
    }

    /// Receive the next item in delivery order: a payload or a damage report.
    ///
    /// Returns `None` once the peer has shut down (or the driver task has
    /// stopped) and no further items will arrive. The caller's
    /// [`DamagePolicy`] failing a report (`Fail`) ends the connection here
    /// with [`Error::Damage`] carrying the same report.
    pub async fn recv_event(&mut self) -> Result<Option<SrtEvent>> {
        next_event(&mut self.from_driver, &self.stats.control).await
    }

    /// Receive the next payload, waiting until one is available.
    /// Returns `None` once the peer has shut down (or the driver task has
    /// stopped) and no further payloads will arrive.
    ///
    /// Damage reports that arrive before the next payload are held (they are
    /// not dropped): drain them with [`Self::next_damage`], or use
    /// [`Self::recv_event`] to see both in order.
    pub async fn recv(&mut self) -> Result<Option<Bytes>> {
        loop {
            match self.recv_event().await? {
                Some(SrtEvent::Payload(payload)) => return Ok(Some(payload)),
                Some(SrtEvent::Damage(damage)) => self.pending_damage.push_back(damage),
                None => return Ok(None),
            }
        }
    }

    /// The next damage report already received by a [`Self::recv`] call.
    pub fn next_damage(&mut self) -> Option<Damage> {
        self.pending_damage.pop_front()
    }

    /// The receive buffer the kernel granted this connection's socket
    /// (`SO_RCVBUF`), in bytes; see [`SrtListener::recv_buffer_size`] for why
    /// it can differ from what was requested. For a connection accepted from a
    /// listener this is the listener's socket.
    ///
    /// # Errors
    /// [`Error::Io`] when the socket option cannot be read.
    pub fn recv_buffer_size(&self) -> Result<usize> {
        udp_bind::recv_buffer_size(&*self.udp).map_err(|e| io_err("recv_buffer_size", e))
    }

    /// A snapshot of this connection's internal-backpressure drop counters
    /// (item 4) — datagrams or delivered payloads this adapter's own bounded
    /// channels dropped because they were full, not wire-level loss.
    pub fn stats(&self) -> SocketStats {
        SocketStats {
            rx_dropped: self.stats.rx_dropped.load(Ordering::Relaxed),
            deliver_dropped: self.stats.deliver_dropped.load(Ordering::Relaxed),
            damage_coalesced: self.stats.damage_coalesced.load(Ordering::Relaxed),
            late_dropped: self.stats.late_dropped.load(Ordering::Relaxed),
            too_late_dropped: self.stats.too_late_dropped.load(Ordering::Relaxed),
            send_dropped: self.stats.send_dropped.load(Ordering::Relaxed),
            rx_oversize: self.stats.rx_oversize.load(Ordering::Relaxed),
        }
    }
}

impl Drop for SrtSocket {
    fn drop(&mut self) {
        if self.driver.is_some() {
            let _ = self.close_tx.try_send(());
        }
    }
}

// ===========================================================================
// Driver — the per-connection background task
// ===========================================================================

/// The engine state driven by one connection's background task. The protocol itself is
/// [`crate::link::Link`]: this owns the socket, the inbound channel and the application
/// hand-off, and runs the RX / app-send / next-deadline select loop in [`Driver::run`].
pub(super) struct Driver {
    pub(super) udp: Arc<UdpSocket>,
    pub(super) peer_addr: std::net::SocketAddr,
    pub(super) peer_socket_id: u32,
    /// Shared with the [`SrtSocket`] handle (for [`SrtSocket::stats`]) and
    /// whichever task feeds `rx` (the dedicated forwarder, or the listener's
    /// routing pump via its `RouteEntry`), so a drop on either side of that
    /// channel is counted in the one place the application can read it.
    pub(super) stats: Arc<Counters>,

    // Inbound datagrams for *this* connection only (issue #1029). Fed by
    // exactly one upstream demultiplexer: a per-connection forwarder task
    // reading a dedicated socket ([`SrtSocket::connect_from`]), or the
    // [`SrtListener`]'s single shared-socket routing pump. Never
    // `udp.recv_from` directly — that would race every other task reading
    // the same socket for whichever datagram arrives next, handing some of
    // this connection's own traffic to a different connection (or the
    // listener's own accept loop) at random. Bounded (item 4): a peer that
    // floods faster than this task's tick loop drains gets its excess
    // datagrams dropped, not buffered without bound.
    pub(super) rx: mpsc::Receiver<Bytes>,
    // For a listener-accepted connection: removes this connection's entry
    // from the shared route table on drop — including on `SrtSocket::Drop`'s
    // task abort, not only a normal `run()` return (see [`RouteCleanup`]).
    // Holds `None` for a `SrtSocket::connect`ed connection (no shared table).
    pub(super) _route_cleanup: RouteCleanup,
    // For a `SrtSocket::connect`ed connection: aborts the dedicated-socket
    // forwarder task on drop, so it stops holding the local UDP port open
    // (see [`TaskGuard`]). `None` for a listener-accepted connection (no
    // per-connection forwarder — the listener's routing pump outlives it).
    pub(super) _forwarder_guard: TaskGuard,

    /// The connection's protocol state: handshake-settled engines, ARQ, TSBPD, pacing and the
    /// payload cipher, all driven by datagrams and `now_us`.
    pub(super) link: Link,
    // Absolute time the last datagram (of any kind, valid or not) was
    // received from the peer — the basis for the peer-idle timeout below.
    pub(super) last_rx_at: Instant,
    // The instant the link's own epoch names, so `now_us` derives from the wall clock it started
    // from rather than from each call.
    pub(super) epoch: Instant,

    // Delivered payloads (and damage reports) flowing back to the
    // application handle. Bounded (item 4): see [`DELIVER_CHANNEL_CAPACITY`].
    pub(super) deliver: mpsc::Sender<Delivered>,

    /// The caller's decision about each damage report: [`crate::link::Link`] applies it, and
    /// says here whether it ended the connection.
    pub(super) stopped: bool,

    /// Longest silence from the peer before the connection ends
    /// ([`IoConfig::read_idle`]).
    pub(super) read_idle: Duration,
    /// Longest a single `send_to` may take ([`IoConfig::write`]).
    pub(super) write_timeout: Duration,
    /// How long a close drains unacknowledged packets before reporting damage.
    pub(super) close_linger: CloseTimings,
    /// A close request from the handle, independent of payload backpressure.
    pub(super) close_rx: mpsc::Receiver<()>,
    /// Keeps the request channel open: a closed channel would masquerade as a close request.
    pub(super) close_keepalive: Option<mpsc::Sender<()>>,
    /// Set when the linger expires with packets still unacknowledged.
    pub(super) close_damage: Arc<std::sync::Mutex<Option<Damage>>>,
    /// [`LinkCadence::keepalive`]: how long the run loop may sleep when the link names no deadline.
    pub(super) keepalive: Duration,

    /// Test hook: counts `tick_engines` calls, so a test can prove the run
    /// loop wakes at deadlines rather than on a fixed tick.
    #[cfg(test)]
    pub(super) tick_counter: Option<Arc<AtomicU64>>,
}

impl Driver {
    pub(super) fn new(epoch: Instant, p: ConnParams, deliver: mpsc::Sender<Delivered>) -> Self {
        #[cfg(test)]
        let link_epoch = LinkInstant::ZERO;
        #[cfg(not(test))]
        let link_epoch = now_epoch();
        let setup = LinkSetup::new(p.negotiated.clone(), p.peer_initial_seq, 0)
            .with_time_base_us(p.tsbpd_time_base);
        let settled_handshake = HandshakeConfig::new(
            p.negotiated.latency,
            p.negotiated.mtu,
            p.negotiated.max_flow_window_size,
            p.cadence.handshake_retransmit,
            0,
        );
        let mut params = CallerParams::new(
            settled_handshake,
            p.negotiated.own_socket_id,
            p.our_initial_seq,
            LinkTimers {
                cadence: p.cadence,
                handshake_timeout: p.handshake,
                read_idle: p.read_idle,
            },
            p.arq,
            p.key_refresh_seed,
            p.drift_window,
        )
        .with_damage_policy(p.damage_policy.clone())
        .with_max_bw(p.max_bw)
        .with_km_refresh_thresholds(p.crypto_thresholds);
        params.refuse_cleartext = p.refuse_cleartext;
        let mut link = Link::new(link_epoch, &setup, &params);
        let concluded_at = Instant::now();
        link.start_idle_clock(LinkInstant::from_micros(
            link_epoch.as_micros().saturating_add(
                u64::try_from(concluded_at.saturating_duration_since(epoch).as_micros())
                    .unwrap_or(u64::MAX),
            ),
        ));
        let (close_tx, close_rx) = mpsc::channel(1);
        Driver {
            udp: p.udp,
            peer_addr: p.peer_addr,
            peer_socket_id: p.peer_socket_id,
            stats: p.stats,
            rx: p.rx,
            _route_cleanup: p.route_cleanup,
            _forwarder_guard: p.forwarder_guard,
            link,
            last_rx_at: concluded_at,
            epoch,
            deliver,
            stopped: false,
            read_idle: p.read_idle,
            write_timeout: p.write,
            close_linger: p.close,
            close_rx,
            close_keepalive: Some(close_tx),
            close_damage: Arc::new(std::sync::Mutex::new(None)),
            keepalive: p.cadence.keepalive,
            #[cfg(test)]
            tick_counter: None,
        }
    }

    /// The next instant at which this connection must act without any inbound
    /// event: the next Full ACK / NAK, the next TSBPD release (or too-late
    /// skip), the Keep-Alive when idle, the peer-idle expiry and the next
    /// pacing slot. Never in the past (floored at [`MIN_WAKE`]).
    pub(super) fn poll_timeout(&self) -> Option<Instant> {
        let now = Instant::now();
        self.link
            .next_deadline(self.link_now(now))
            .map(|at| {
                self.epoch
                    + Duration::from_micros(
                        at.as_micros().saturating_sub(self.link.epoch().as_micros()),
                    )
            })
            .map(|at| at.max(now + MIN_WAKE))
    }

    /// The link's clock reading at `now`: its epoch plus the time since the connection began.
    pub(super) fn link_now(&self, now: Instant) -> LinkInstant {
        LinkInstant::from_micros(
            self.link.epoch().as_micros().saturating_add(
                u64::try_from(now.saturating_duration_since(self.epoch).as_micros())
                    .unwrap_or(u64::MAX),
            ),
        )
    }

    /// Hand every payload the application already queued to the link before a close arms its
    /// deadline. `SrtSocket::send` returns once a payload is in that queue, so dropping any of
    /// them here would lose a tail the caller was told had been sent.
    pub(super) fn drain_app_out(&mut self, app_out: &mut mpsc::Receiver<Outgoing>) {
        while let Ok(outgoing) = app_out.try_recv() {
            let handed_over_at = self.link_now(outgoing.handed_over_at);
            self.link.send(&outgoing.payload, handed_over_at);
        }
    }

    /// Arm a close from a request already taken from the channel or one still queued on it, so
    /// an exit chosen by another select arm cannot lose the tail.
    pub(super) fn arm_close(
        &mut self,
        app_out: &mut mpsc::Receiver<Outgoing>,
        app_open: &mut bool,
        close_deadline: &mut Option<Instant>,
        request_seen: bool,
    ) -> bool {
        if !request_seen && self.close_rx.try_recv().is_err() {
            return false;
        }
        *app_open = false;
        self.drain_app_out(app_out);
        close_deadline.get_or_insert(Instant::now() + self.close_linger.linger);
        true
    }

    /// Report packets left unacknowledged when a close ends for any reason.
    pub(super) fn report_close_damage(&mut self) {
        let unacked = self.link.buffered_count();
        if unacked == 0 {
            return;
        }
        let damage = crate::damage::dropped_before_delivery(
            "SRT close left packets unacknowledged",
            u64::try_from(unacked).unwrap_or(u64::MAX),
        );
        if let Ok(mut slot) = self.close_damage.lock() {
            *slot = Some(damage.clone());
        }
        self.deliver(crate::link::Delivered::from_items(vec![
            crate::link::DeliveredItem::Damage(damage),
        ]));
    }

    /// The select loop: socket RX, application-send, and a periodic engine
    /// tick — the tick arm is what keeps retransmit/ACK/NAK progressing when
    /// neither peer is actively sending application data.
    pub(super) async fn run(mut self, mut app_out: mpsc::Receiver<Outgoing>) {
        let mut app_open = true;
        let mut close_deadline: Option<Instant> = None;
        let mut rx_open = true;

        loop {
            let now = Instant::now();
            let engine_at = self.poll_timeout().unwrap_or(now + self.keepalive);
            let wake_at = close_deadline.map_or(engine_at, |deadline| deadline.min(engine_at));
            let accept_app_data =
                app_open && close_deadline.is_none() && self.link.send_window_open();

            tokio::select! {
                biased;
                maybe = self.close_rx.recv() => {
                    if maybe.is_some() {
                        self.arm_close(
                            &mut app_out,
                            &mut app_open,
                            &mut close_deadline,
                            true,
                        );
                    }
                }
                maybe = app_out.recv(), if accept_app_data => {
                    match maybe {
                        Some(outgoing) => {
                            let handed_over_at = self.link_now(outgoing.handed_over_at);
                            self.link.send(&outgoing.payload, handed_over_at);
                        }
                        None => {
                            self.arm_close(
                                &mut app_out,
                                &mut app_open,
                                &mut close_deadline,
                                true,
                            );
                        }
                    }
                }
                maybe = self.rx.recv(), if rx_open => {
                    match maybe {
                        Some(bytes) => self.ingress(bytes),
                        None if self.link.peer_left() => rx_open = false,
                        None => {
                            self.arm_close(
                                &mut app_out,
                                &mut app_open,
                                &mut close_deadline,
                                false,
                            );
                            if close_deadline.is_some() {
                                self.report_close_damage();
                            }
                            break;
                        }
                    }
                }
                _ = tokio::time::sleep_until(wake_at) => {}
            }

            let now = self.link_now(Instant::now());
            let mut sent = Vec::new();
            let delivered = self.link.poll_io(now, &mut sent);
            self.deliver(delivered);
            #[cfg(test)]
            if let Some(counter) = &self.tick_counter {
                counter.fetch_add(1, Ordering::Relaxed);
            }
            if self.flush_outbound(sent).await.is_err() {
                self.arm_close(&mut app_out, &mut app_open, &mut close_deadline, false);
                if close_deadline.is_some() {
                    self.report_close_damage();
                }
                break;
            }
            if self.link.peer_left() {
                app_out.close();
            } else if self.peer_idle(Instant::now()) {
                self.arm_close(&mut app_out, &mut app_open, &mut close_deadline, false);
                if close_deadline.is_some() {
                    self.report_close_damage();
                }
                break;
            }
            if close_deadline.is_some_and(|deadline| {
                self.link.buffered_count() == 0
                    || self.link.peer_left()
                    || Instant::now() >= deadline
            }) {
                self.report_close_damage();
                break;
            }
            if self.link.is_ended() || self.stopped {
                self.arm_close(&mut app_out, &mut app_open, &mut close_deadline, false);
                if close_deadline.is_some() {
                    self.report_close_damage();
                }
                break;
            }
        }
        if close_deadline.is_some()
            && !self.link.is_ended()
            && !self.link.peer_left()
            && let Some(buf) = shutdown_datagram(
                self.peer_socket_id,
                Instant::now().saturating_duration_since(self.epoch),
            )
        {
            let _ = send_bounded(&self.udp, &buf, self.peer_addr, self.write_timeout, "send").await;
        }
    }

    /// Hand one datagram from the peer to the link at the current instant and deliver what it
    /// released. The datagram's allocation is handed over, so a payload reaches the application
    /// as a view into it.
    pub(super) fn ingress(&mut self, bytes: Bytes) {
        self.last_rx_at = Instant::now();
        let now = self.link_now(self.last_rx_at);
        let delivered = self.link.on_owned_datagram(Vec::from(bytes), now);
        self.deliver(delivered);
    }

    /// Hand what the link delivered to the application handle, in order. A
    /// policy-refused report ends the connection with [`Error::Damage`] carrying
    /// the same report.
    pub(super) fn deliver(&mut self, delivered: crate::link::Delivered) {
        let counts = self.link.counts();
        self.stats
            .late_dropped
            .store(counts.late, Ordering::Relaxed);
        self.stats
            .too_late_dropped
            .store(counts.lost, Ordering::Relaxed);
        self.stats
            .send_dropped
            .store(counts.send_dropped, Ordering::Relaxed);
        self.flush_held();
        for item in delivered.into_items() {
            match item {
                crate::link::DeliveredItem::Payload(payload) => {
                    let (datagram, start) = payload.into_parts();
                    let event = SrtEvent::Payload(Bytes::from(datagram).slice(start..));
                    if self.deliver.try_send(Delivered::Event(event)).is_err() {
                        self.stats.deliver_dropped.fetch_add(1, Ordering::Relaxed);
                        let mut control = lock(&self.stats.control);
                        if control.dropped_run == 0 {
                            control.first_dropped_ordinal = control.delivered_ordinal;
                        }
                        control.dropped_run += 1;
                    }
                    lock(&self.stats.control).delivered_ordinal += 1;
                }
                crate::link::DeliveredItem::Damage(damage) => {
                    if let Err(refused) = self
                        .deliver
                        .try_send(Delivered::Event(SrtEvent::Damage(damage)))
                    {
                        let Delivered::Event(event) = refused.into_inner();
                        if let SrtEvent::Damage(damage) = event {
                            let mut control = lock(&self.stats.control);
                            if control.held_damage.is_some() {
                                self.stats.damage_coalesced.fetch_add(1, Ordering::Relaxed);
                            }
                            control.hold(damage);
                        }
                    }
                }
                crate::link::DeliveredItem::Refused(error) => {
                    self.stopped = true;
                    lock(&self.stats.control).refusal = Some(error);
                }
                crate::link::DeliveredItem::Ended(_) => {}
            }
        }
        self.flush_held();
    }

    pub(super) fn flush_held(&mut self) {
        loop {
            let Some(event) = lock(&self.stats.control).take_event() else {
                return;
            };
            if let Err(refused) = self.deliver.try_send(Delivered::Event(event)) {
                let Delivered::Event(event) = refused.into_inner();
                let mut control = lock(&self.stats.control);
                match event {
                    SrtEvent::Damage(damage) if control.held_damage.is_none() => {
                        control.held_damage = Some(damage);
                    }
                    _ => control.dropped_run += 1,
                }
                return;
            }
        }
    }

    /// No packet at all has arrived from the peer for [`IoConfig::read_idle`].
    pub(super) fn peer_idle(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.last_rx_at) >= self.read_idle
    }

    /// Write every datagram the link handed over, in order.
    pub(super) async fn flush_outbound(&mut self, sent: Vec<Vec<u8>>) -> Result<()> {
        for bytes in sent {
            send_bounded(
                &self.udp,
                &bytes,
                self.peer_addr,
                self.write_timeout,
                "send",
            )
            .await?;
        }
        Ok(())
    }
}
