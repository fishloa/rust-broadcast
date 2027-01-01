# webrtc-runtime 0.12.2

_Released 2027-01-01._

For WHIP and WHEP servers built on this crate (`multimux`): grants use bounds that stop a peer from exhausting memory or CPU with DTLS fragments, SSRC floods or a flood of STUN checks; WHEP sends media to the ICE-selected pair and follows a network change; WHIP can send keyframe requests; a POST stating a non-SDP content type gets 415.

## Behaviour changes

- **A POST that states a content type other than `application/sdp` gets 415** (`Error::UnsupportedMediaType`) (#5286): parameters such as `charset`, letter case, a missing header and `text/plain` are accepted. `Session::on_post` is as before; the new `Session::on_post_with_headers` and `whip::check_offer_content_type` / `whep::check_offer_content_type` do it.
- **DTLS handshake messages are bounded** (#5226): `MediaTransportBounds::max_dtls_handshake_message` (8 KiB Embedded, 16 KiB otherwise) and `max_dtls_handshake_datagrams` (128 to 512 by profile); what is over is discarded and reported. The `media` feature needs `rtc-*` 0.21.5 or later and `x509-parser` 0.18.
- **SSRC state is bounded** (#5226): `MediaTransportBounds::max_ssrcs` (16 to 64 by profile); a new SSRC past it is refused with `MediaEvent::SsrcRefused`, and `encrypt_rtp` / `encrypt_rtcp` return `Error::Media` for one past it. `MediaTransport::announce_ssrcs` and `ParsedOffer::announced_ssrcs` give the SSRCs an SDP names a place.
- **STUN checks and candidates are bounded** (#5184): `max_remote_candidates_per_ip` (8 to 20 by profile), `max_remote_candidates` counted over the whole session, and an `ice-ufrag`/`ice-pwd` over `ice_fragment::MAX_ICE_CREDENTIAL_CHARS` (256) is refused.
- **WHEP sends media to the candidate pair ICE selected** and follows a peer that nominates another pair without an ICE restart (`MediaTransport::selected_remote_addr`) (#5184).
- `max_remote_candidates`, `max_dtls_handshake_message` and `max_dtls_handshake_datagrams` have profile values; code that builds `MediaTransportBounds` by hand should start from `for_profile`.

## What is new

- `MediaTransport::queue_rtcp`: encrypts a compound RTCP packet and queues it for `poll_transmit` ahead of ICE and DTLS traffic; the WHIP ingest sends keyframe requests through it.
- `sdp::offer_allows_pli`: whether an offer's `a=rtcp-fb` lines offer `nack pli` for the chosen payload type or `*`.
- `MediaTransport::selected_remote_addr`, `MediaTransport::announce_ssrcs`, `offer::ParsedOffer::announced_ssrcs`, `MediaTransportBounds::{max_remote_candidates_per_ip, max_ssrcs, max_dtls_handshake_message, max_dtls_handshake_datagrams}` with setters, `MediaEvent::SsrcRefused`, `ice_fragment::MAX_ICE_CREDENTIAL_CHARS`.
- **`session_driver`** (feature `tokio`): one tokio driver for a `MediaTransport` session over a UDP socket. It runs resource control (`PATCH` trickle and ICE restart, `DELETE`), the transport's own next deadline and its floor, inbound and outbound datagrams, the establish and read-idle bounds, and the ways a session ends (DTLS close from the peer, a refused certificate curve, a fatal timer, a stray datagram skipped before and after the handshake, cancellation by one future). The protocol is a `SessionHandler` (one trait, default no-op methods); `DatagramIo` is the socket seam. WHIP ingest and WHEP egress both run it. `session_driver::EndReason::UnsupportedCertificateCurve` names the curve; `plan_restart` is new.
- `offer::ParsedOffer` now carries `ssrcs`, `clock_rate` and `pli_negotiated` (read from `a=ssrc`, `a=rtpmap` and `a=rtcp-fb`).
- `whip::content_type_is` and `whep::content_type_is`: the runtime's `Content-Type` check, public for hosts that gate `PATCH`.

## Fixed

- A peer could abort the process with 30 000 one-byte DTLS fragments (780 KB); with `rtc-dtls` 0.21.5 the fragment rescan, empty fragments escaping the 2 MB limit, SRTP state for unauthenticated packets and a forged first packet moving the replay window are gone (#5226).
- A peer that held its DTLS handshake back cost 1.1 ms per 25-byte datagram; now at most 0.13 ms for at most 512 datagrams a session (#5226).
- A peer using a new SSRC per packet no longer adds about 310 bytes for each; `encrypt_rtp` / `encrypt_rtcp` keep no more SSRCs than `max_ssrcs` (#5226).
- `media::SocketDemux` keeps only the current and previous ufrag, not every one an ICE restart introduced (#5184).
- `offer::ParsedOffer::parse` reads the `a=rtpmap` lines once (334 ms down on a 64 KiB offer) (#5184).

## Upgrading

No deliberate API break for existing users. A peer that sends more SSRCs, longer DTLS messages or more candidate addresses than the profile allows now gets them refused; raise the matching `with_*` bound for such a peer.

---

Published from tag `webrtc-runtime-v0.12.2`.
