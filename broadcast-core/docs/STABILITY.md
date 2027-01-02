# broadcast-core stability

[broadcast-core README][crate-readme] · [docs.rs](https://docs.rs/broadcast-core) · Other pages: [modules][modules]

This is `0.1`: the API is **not yet frozen**. It is meant to freeze at
`1.0`, as the stable floor the wire-format crates build on. What `1.0` will
promise:

- every item's name, signature, trait items, derives and `impl` set, and the
  expansion of the three exported macros, `timescale!`, `impl_spec_display!` and `spec_enum!` (the `core_api_pin` workspace guard
  pins all of them and fails on any un-reviewed change);
- the shared error kinds stay `Copy`, carry only `&'static str` labels and
  plain numbers, and grow only by new fields reached through their
  `const fn new` (they are `#[non_exhaustive]`);
- the `Stage` driver contract written on the trait, with `Demand::At`
  binding and every other demand advisory;
- the serialised form of a damage report (`snake_case` tokens, a tagged
  structured cause).

`Display` text is diagnostic and outside the promise. Before `1.0`,
additions are still possible as reviewed edits of the pin.

[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-core/README.md
[modules]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-core/docs/MODULES.md
