# dvb-simulcrypt

[![Crates.io](https://img.shields.io/crates/v/dvb-simulcrypt.svg)](https://crates.io/crates/dvb-simulcrypt)
[![docs.rs](https://img.shields.io/docsrs/dvb-simulcrypt)](https://docs.rs/dvb-simulcrypt)

DVB SimulCrypt head-end CA message framing (ETSI TS 103 197): a codec for the
messages a head-end's conditional-access components exchange over TCP.

Depends only on `broadcast-core`; pairs with `dvb-csa`, `dvb-ci` and
`dvb-ci-runtime`. `no_std` + `alloc`, signalling only, independently versioned.
The [crate-root guide](https://docs.rs/dvb-simulcrypt) has the quickstart, the
`How do I...` task index, the module map, feature flags and spec citations.

## Install

```toml
[dependencies]
dvb-simulcrypt = "0.12"
```

## What it does / what it does not

**Does.** A DVB SimulCrypt head-end lets several conditional-access systems
share one multiplex. Its components (ECM generator, EMM generator, multiplexer,
CA-specific SI generators) talk over TCP using one generic message layout. This
crate parses and builds that layout and decodes the `message_type` /
`parameter_type` values for three interfaces. Users are head-end software,
test tools and protocol analysers.

**Does not.**
- It does not open sockets or run the protocol state machines (channel and
  stream setup, test/status handshakes, bandwidth negotiation); the caller
  drives TCP.
- It does not do cryptography: control words, ECMs, EMMs and private data are
  carried as opaque borrowed bytes, never decrypted or interpreted.
- It does not type the individual parameter *values* (a parameter value is a
  byte slice; only the type codes and a few value tables are modelled).
- Interfaces EIS-SCS, (P)SIG-MUX, ACG-EIS and SIMCOMP-MUXCONFIG share the same
  framing but their registries are not modelled, and the DVB-H `0x05` protocol
  version (annex N) is not modelled.
- It does not scramble anything; see `dvb-csa` for the cipher.

## Standards supported

| Standard and edition | What you can use | Read / write | Still missing |
|---|---|---|---|
| ETSI TS 103 197 V1.5.1 §4.4.1 Tables 1b and 2 | The generic message: 5-byte header (protocol version, message type, length) and its TLV parameters; lengths are recomputed on write; `SimulcryptMessage::frame_len` finds a message boundary in a stream | both | none known (not compared with the text) |
| ETSI TS 103 197 V1.5.1 clause 5 (ECMG to SCS) | The names of the message types (Table 3), parameter types (Table 5) and error status values (Table 6) | both | The values of the parameters are bytes: control words, ECMs and the other parameter values are not typed |
| ETSI TS 103 197 V1.5.1 clause 6 (EMMG/PDG to MUX) | The names of the message types, parameter types (Table 7), error status values (Table 8), `DataType` (§6.2.3), `SectionTspktFlag` | both | The values of the parameters, including the `datagram`, are bytes |
| ETSI TS 103 197 V1.5.1 clause 8 (C(P)SIG to (P)SIG) | The names of message types `0x0301` to `0x0321` and parameter types (Table 36) | both | The values of the parameters are bytes |

Not there at all: the other interfaces (EIS to SCS, (P)SIG to MUX, ACG to EIS, SIMCOMP to MUXCONFIG), the XML-based protocols (Table 4) and annex N (DVB-H). The generic framing is the same for them. No state machines of the interfaces.

## Interface scoping

The 16-bit `message_type` / `parameter_type` spaces are interface-scoped: the
same value means different things on different interfaces, and the interface is
not on the wire (it is fixed by which TCP connection a message arrived on). So
`SimulcryptMessage::parse_on` takes an `Interface` hint and decodes into the
matching interface-tagged `MessageType` / `ParameterType` enums.
`SimulcryptMessage` deliberately has no `Parse` impl (a documented exception:
`Parse::parse(&[u8])` has nowhere to carry the hint). It implements `Serialize`,
so the round-trip invariant is `parse_on` then `serialize_into`.

## Feature flags

| Feature | Default | Effect |
|---|---|---|
| `std` | yes | Links `std`. Without it the crate is `#![no_std]` + `alloc`. |
| `serde` | no | `serde::Serialize` derives on public types. |

## Quick start

```rust
use dvb_simulcrypt::{
    EcmgScsMessageType, EcmgScsParameterType, Interface, MessageType, Parameter,
    ParameterType, SimulcryptMessage,
};
use broadcast_core::traits::Serialize;

let ecm_channel_id = [0x00, 0x2A]; // 0x002A
let super_cas_id = [0x00, 0x01, 0x00, 0x02]; // CA_system_id | subsystem_id
let msg = SimulcryptMessage::new(
    Interface::EcmgScs.protocol_version(),
    MessageType::EcmgScs(EcmgScsMessageType::ChannelSetup),
    vec![
        Parameter::new(
            ParameterType::EcmgScs(EcmgScsParameterType::EcmChannelId),
            &ecm_channel_id,
        ),
        Parameter::new(
            ParameterType::EcmgScs(EcmgScsParameterType::SuperCasId),
            &super_cas_id,
        ),
    ],
);

let mut buf = vec![0u8; msg.serialized_len()];
msg.serialize_into(&mut buf).unwrap();
assert_eq!(SimulcryptMessage::parse_on(Interface::EcmgScs, &buf).unwrap(), msg);
```

Runnable examples: `cargo run -p dvb-simulcrypt --example build_channel_setup`,
`--example parse_cw_provision` and `--example frame_stream`.

## What is implemented

- **Framing:** `SimulcryptMessage` (`new`, `parse_on`, `frame_len`, `find`),
  `Parameter`, `HEADER_LEN`, `PARAMETER_HEADER_LEN`.
- **Interface dispatch:** `Interface` (`EcmgScs`, `EmmgPdgMux`, `CpSigPSig`),
  `MessageType`, `ParameterType`.
- **ECMG-SCS:** `EcmgScsMessageType`, `EcmgScsParameterType`, `EcmgErrorStatus`.
- **EMMG/PDG-MUX:** `EmmgMuxMessageType`, `EmmgMuxParameterType`,
  `EmmgErrorStatus`, `DataType`, `SectionTspktFlag`.
- **C(P)SIG-(P)SIG:** `CpSigMessageType`, `CpSigParameterType`.
- **Errors:** `Error` / `Result` (`#[non_exhaustive]`).

Field-level transcriptions live in
`private/specs-verified/dvb/dvb-simulcrypt/` (`message-framing.md`, `ecmg-scs.md`,
`emmg-pdg-mux.md`, `cpsig-psig.md`, `parameter-types.md`).

## Design notes

- Zero-copy: parameter values borrow from the input.
- No raw passthrough: lengths are recomputed from the typed fields on serialize.
- Round-trip tested against a committed capture of a `CW_provision` message
  (`tests/it/fixture_cw_provision.rs`) and truncation/length-overflow tests.
- Public enums are `#[non_exhaustive]` with `name()` and `Display`.
- `no_std` + `alloc`.

## Related crates

Depends only on `broadcast-core`. `dvb-csa` is the scrambling cipher the
control words feed; `dvb-ci` / `dvb-ci-runtime` are the receiver-side CAM
counterpart; `dvb-si` carries the CA descriptors and CAT/PMT signalling.

## MSRV and licence

Rust 1.95.0. MIT OR Apache-2.0.
