# Changelog

All notable changes to `workspace-guards` are documented here. This crate is a
private workspace helper and is never published.

## [Unreleased]

### Changed

- The preset test enumerates every `for_profile` type against `git grep`, builds each public preset for `Profile::Embedded`, and asserts media caps equal and at least the 4K ceiling while non-media caps stay equal at their own values (#4809).

### Fixed

- The shared test-code filter drops a whole attributed expression statement instead of leaving the expression tail, treats a double-negated `cfg(not(not(test)))` as test-only, and fixes the lexer fallback for an attributed array element, a file-level `#![cfg(test)]`, a test-only `let` and stray statement tails (#4813).
- The shared test-code filter ends a test-only field at that field instead of swallowing the rest of the enclosing item, so the lexical guards scan the production code after it; the named-limit preset check uses the shared filter again (#4774).
- The shared test-code filter ignores an attribute inside a string, raw string, char literal or comment, removes a test-only match arm, tuple-type or `fn` pointer field, shifted discriminant or path macro item on its own, and never runs a test-only region past the `}` or `)` that closes its enclosing body (#4774).
