# broadcast-cpix 0.1.1

_Released 2026-12-22._

`SignatureInfo::reference_uris` now holds the URIs a signature covers (#5128). In 0.1.0 it was empty for every real signed document, because `ds:Reference` was looked up directly under `ds:Signature` instead of under `ds:SignedInfo`.

Signatures are still recorded and never verified: a listed URI says what a signature claims to cover, not that the signature is valid. The trust model is unchanged, and `decrypt_content_key` still requires a `TrustedTransport`.

## Upgrading

No API break. Code that treated an empty `reference_uris` as normal will now see one entry per reference; an empty string is a reference whose `URI` is empty (the whole document) or absent.
