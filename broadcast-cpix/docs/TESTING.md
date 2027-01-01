# broadcast-cpix: how the crate is tested

[broadcast-cpix README][crate-readme] · [docs.rs](https://docs.rs/broadcast-cpix) · Other pages: [coverage][coverage] · [decryption][decryption] · [reader writer][reader_writer]

Tests parse every DASH-IF published test vector through `test-fixtures::private`
and assert counts, system ids and decrypted key values against the upstream
`test-vectors/Readme.md` and `PROVENANCE.md` — an independent published oracle,
not this crate's own serializer. `Invalid_Bad*Signature` vectors load with
signatures recorded; `Invalid_WrongMac` loads and fails decryption with
`MacMismatch` naming the exact published kid
`5ad2b739-4f46-48df-9a44-aab8c35abf71`, using the untouched vector with the
real Cert1 document and MAC keys unwrapped by openssl. The API is all-or-nothing:
the first bad MAC stops the call; the isolation test appends a cloned key with a
corrected MAC (computed with openssl as an independent oracle) and shows the
remaining key decrypts after removing the bad one. Clear `PlainValue`-only
documents pass `None` instead of keys and an explicit transport attestation.
Tests run whenever openssl and xmllint
are installed; missing binaries skip loudly, and `REQUIRE_OPENSSL=1`,
`REQUIRE_XMLLINT=1` or `REQUIRE_PRIVATE_FIXTURES=1` make absence a hard failure.
The OpenSSL test obtains document and MAC keys with `openssl pkcs12` and
`openssl pkeyutl -decrypt -pkeyopt rsa_padding_mode:oaep` from `Cert1.pfx` and
proves all four published base64 key values. A second gate validates every
writer output against the workspace XSD with `xmllint`, loaded through
`test_fixtures::spec`.
`Profile::Device` has its own intermediate limits in `src/limits.rs` rather than sharing the server preset.

Secret key material is redacted in `Debug` and zeroized on drop on a best-effort
basis: `KeyBytes::as_bytes` lends a borrow, so bytes copied out by a caller
cannot be wiped by this crate.

[coverage]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-cpix/docs/COVERAGE.md
[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-cpix/README.md
[decryption]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-cpix/docs/DECRYPTION.md
[reader_writer]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-cpix/docs/READER-WRITER.md
