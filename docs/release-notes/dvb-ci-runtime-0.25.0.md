# dvb-ci-runtime 0.25.0

_Released 2026-12-19._

A CI-slot multiplexer: selected services from several transport streams descrambled through one CAM slot (#5080, #5081, #5082), and `Send` driver types so a slot can run on its own thread.

## Highlights

- **`CiSlotMux` / `SlotMuxIo`** (#5080): injective `(source, PID)` to slot-PID and `(source, programme number)` maps (identity when free, stable while selected, quarantined after release until `release_drained`), one `ca_pmt` per selected programme with every PID rewritten (dedicated PCR included), one synthesised CAT on 0x0001 that unions every source's `CA_descriptor`s with its own continuous continuity counter, and a read-back path that restores the original PID and delivers each packet once to every selected service of its source (never CAT or EMM). `CiSlotMux` is `Send + Sync` with `&self` data paths.
- **Multi-section slot CAT** (#5081): the union is split across as many CAT sections as it needs.
- **Allocation-free data paths** (#5082): `write_packet_into`, `write_source_cat` and `read_back_with`; an identity-path write allocates nothing and a read-back one shared `Arc<[u8]>`.

## Upgrading

Breaking: `Driver`, `CiStack` and `SlotMuxIo` are `Send`. `CiStack::register` takes `Box<dyn Resource + Send>` and `Driver::with_clock` an `impl Fn() -> Instant + Send + 'static`. A resource or clock closure that is not `Send` no longer compiles: hold shared state in `Arc<Mutex<_>>` instead of `Rc<RefCell<_>>`. Nothing else changes for single-stream use (`CaDescrambler` behaves as before).
