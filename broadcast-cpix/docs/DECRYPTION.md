# broadcast-cpix: content-key decryption and the key-to-KID binding

[broadcast-cpix README][crate-readme] · [docs.rs](https://docs.rs/broadcast-cpix) · Other pages: [coverage][coverage] · [reader writer][reader_writer] · [testing][testing]

The caller unwraps the 256-bit document key and the MAC key from
`DeliveryData/DocumentKey` and `MACMethod/Key` with its RSA private key and
passes both in `DeliveryKeys::new(document_key, mac_key)`; this crate has no
RSA dependency and never prints key material in `Debug`.
`crypto::decrypt_content_key(doc, index, Some(&keys), transport)` requires
`MACMethod@Algorithm` to be HMAC-SHA512 and checks the RSA wrapping algorithm
(RSA-OAEP-MGF1P, or the §9.4 default when absent). It verifies HMAC-SHA512
over each `CipherValue` before AES-256-CBC decryption and returns
`Error::MacMismatch { kid }` when a MAC fails.

**Key-to-KID binding.** `ValueMAC` covers `CipherValue` only, never the KID,
so two keys can be swapped between KIDs undetected. This crate records
`ds:Signature` but does not verify XML signatures (#4972), so every document's
binding is only as trustworthy as the transport or storage the caller attests
to. `decrypt_content_key` therefore requires a `TrustedTransport` value for
every document, signed or not; a recorded signature changes nothing. A
`PlainValue` key in a document that also carries `DeliveryData` is refused with
`Error::PlainValueWithDeliveryData`. There is no AES-MAC-key-under-document-key
fallback.

[coverage]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-cpix/docs/COVERAGE.md
[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-cpix/README.md
[reader_writer]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-cpix/docs/READER-WRITER.md
[testing]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-cpix/docs/TESTING.md
