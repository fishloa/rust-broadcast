# broadcast-codec: the driving contract and configuration records

[broadcast-codec README][crate-readme] · [docs.rs](https://docs.rs/broadcast-codec) · Other pages: [gapless trim][gapless_trim] · [registry][registry] · [vocabulary][vocabulary]

## The driving contract

The caller drives both traits the same way:

1. `send` one input unit.
2. Call `receive` until it returns `Ok(None)`; that means "send more".
3. Call `finish` at end of input.
4. Keep calling `receive` until it returns `Ok(None)` again; that means
   "drained".

`receive` returning `Ok(None)` is never an error, and a decoder or encoder may
hold input for as long as it needs before producing output. `reset` drops all
held state so the next input starts a new stream. `reconfigure` swaps a
decoder's parameters mid-stream: the caller drains first, a decoder that still
holds a frame refuses with `CodecError::Full`, and one that cannot adopt new
parameters refuses with `CodecError::CannotReconfigure`.

## Configuration records

Every bijective codec needs a record before its first access unit: an `avcC`
body for H.264, an `AudioSpecificConfig` for AAC, a `dOps` for Opus, an `esds`
body for MPEG-2 video and MPEG audio, and so on. `CodecParameters::extradata`
carries it in the form the codec's own container record uses, and
`CodecParameters::configuration_record` says whether it is out of band, in
band (the encoder wrote it into its first access unit), or absent.

Every public struct has private fields, a constructor or builder, and
accessor methods. Every public struct and enum is `#[non_exhaustive]`.

[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-codec/README.md
[gapless_trim]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-codec/docs/GAPLESS-TRIM.md
[registry]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-codec/docs/REGISTRY.md
[vocabulary]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-codec/docs/VOCABULARY.md
