# Changelog

All notable changes to `workspace-guards` are documented here. This crate is a
private workspace helper and is never published.

## [Unreleased]

### Fixed

- The shared test-code filter ends a test-only field at that field instead of swallowing the rest of the enclosing item, so the lexical guards scan the production code after it; the named-limit preset check uses the shared filter again (#4774).
