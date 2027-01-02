# broadcast-cpix: CPIX 2.3 coverage

[broadcast-cpix README][crate-readme] · [docs.rs](https://docs.rs/broadcast-cpix) · Other pages: [decryption][decryption] · [reader writer][reader_writer] · [testing][testing]

| CPIX 2.3 structure | Spec | Modelled |
|---|---|---|
| `CPIX` root attributes and six lists | §5.2.1 | yes |
| `DeliveryDataList`/`DeliveryData`, X509 cert, document key, MACMethod | §5.2.2–5.2.3, §6.1 | yes |
| `ContentKeyList`/`ContentKey` (kid, IV, hierarchy, CENC scheme, Plain/Encrypted + MAC) | §5.2.4–5.2.5 | yes |
| `DRMSystemList`/`DRMSystem` (PSSH, ContentProtection, URIExtXKey, HLS, Smooth, HDS) | §5.2.6–5.2.8 | yes |
| `ContentKeyPeriodList` (index or start/end `xs:dateTime`) | §5.2.9–5.2.10 | yes |
| Usage rules, all five filter types and recorded unknown `xs:any` filters | §5.2.11–5.2.13.1 | yes (unknown filters make a rule unusable) |
| `UpdateHistoryItemList` | §5.2.14–5.2.15 | yes |
| `ds:Signature` | §6.1.3 | recorded (`id`, `Reference@URI`), never verified or emitted |
| AES-256-CBC content keys, HMAC-SHA512 | §6.1.2, §6.1.4 | yes |

Sources: `private/specs-verified/dash/cpix/cpix-2.3-dashif.md`,
`private/specs-verified/dash/cpix/cpix-2.3-key-data-structure.md` and the XSDs in
`private/specs-verified/dash/cpix/xsd/`. All clause numbers above refer to those
transcriptions of the published DASH-IF CPIX 2.3 edition (also ETSI TS 103799
V1.1.1).

[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-cpix/README.md
[decryption]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-cpix/docs/DECRYPTION.md
[reader_writer]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-cpix/docs/READER-WRITER.md
[testing]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-cpix/docs/TESTING.md
