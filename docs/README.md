# Documentation

For people who use the crates and programs. To change them, see
[CONTRIBUTING.md](CONTRIBUTING.md); records of the past are in
[history/](history/README.md).

## Guides

Each ends with something that works; no knowledge of this repository is needed.

| Guide | You end up with |
|---|---|
| [Camera to browser](guides/camera-to-browser.md) | A camera's live picture in a web page, with a recording to go back in. |
| [Read a DVB stream](guides/read-a-dvb-stream.md) | A program that prints channels, programme guide and sound languages, from a file or from multicast. |
| [Repackage a file](guides/repackage-a-file.md) | A film as MP4, HLS and DASH, checked, and encrypted with a key. |
| [Build a player](guides/build-a-player.md) | The network half of a player: tracks and samples from a URL, buffered and reconnecting. |

## Finding your way

| Page | What it answers |
|---|---|
| [GETTING-STARTED.md](GETTING-STARTED.md) | How do I write a first program with the libraries? |
| [WHAT-TO-USE.md](WHAT-TO-USE.md) | Which crate or program do I use for my task? |
| [PROTOCOLS.md](PROTOCOLS.md) | Which network protocols are there: client, server, encryption, what `multimux` takes and offers, what it was tested against? |
| [multimux pages](../multimux/README.md) | The server that runs it all: [getting started](../multimux/docs/GETTING-STARTED.md), [configuration](../multimux/docs/CONFIGURATION.md), [inputs](../multimux/docs/INPUTS.md), [outputs](../multimux/docs/OUTPUTS.md), [security](../multimux/docs/SECURITY.md), [admin API](../multimux/docs/ADMIN-API.md), [recording](../multimux/docs/RECORDING.md), [production](../multimux/docs/PRODUCTION.md), [standards](../multimux/docs/STANDARDS.md). |
| [ARCHITECTURE.md](ARCHITECTURE.md) | How do the crates fit together, and why do the engines open no sockets? |

## Looking things up

| Page | What is in it |
|---|---|
| [CRATES.md](CRATES.md) | Every crate: what it does, standards, `no_std`, versions, dependencies. |
| [STANDARDS.md](STANDARDS.md) | Every standard: which crate implements it, which edition, how completely. |
| [HLS-SUPPORT.md](HLS-SUPPORT.md) | What is implemented of HTTP Live Streaming, across the crates. |
| [BOXES.md](../isobmff/docs/BOXES.md) | Every typed MP4 box with its fields. |
| [TABLES.md](../dvb-si/docs/TABLES.md) | Every typed DVB table with its fields. |
| [DESCRIPTORS.md](../dvb-si/docs/DESCRIPTORS.md) | Every typed DVB descriptor with its fields. |

Each crate has its own README, `CHANGELOG.md` and page on
[docs.rs](https://docs.rs).

## Upgrading

- [release-notes/](release-notes/): one note for each release of a crate.
- [Migrating to the releases of December 2026](history/MIGRATION-2026-12.md): before
  and after, for crates of 2026-11-23 or earlier.
