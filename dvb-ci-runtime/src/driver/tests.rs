use super::*;
use crate::device::{DeviceOp, MockCaDevice};
use crate::event::{HostControlEvent, HotPlug, Notification};
use crate::test_support::*;
use broadcast_core::Serialize;
use dvb_ci::tpdu::tags;

pub(crate) fn ser<S: Serialize>(s: &S) -> Vec<u8> {
    let mut b = vec![0u8; s.serialized_len()];
    match s.serialize_into(&mut b) {
        Ok(n) => b.truncate(n),
        Err(_) => b.clear(),
    }
    b
}

/// A manually-advanced fake clock for [`Driver::with_clock`] (r10-W-21):
/// `pump`'s elapsed-time measurement is now real wall-clock time, so a
/// test that wants to simulate "N of simulated time passed" in one
/// `pump` call (rather than actually sleeping) advances this by that
/// same `N` immediately before the call.
#[derive(Clone)]
pub(crate) struct TestClock(std::sync::Arc<std::sync::Mutex<Instant>>);

impl TestClock {
    pub(crate) fn new() -> Self {
        Self(std::sync::Arc::new(std::sync::Mutex::new(Instant::now())))
    }

    /// The current simulated instant.
    pub(crate) fn get(&self) -> Instant {
        *self.0.lock().expect("test clock")
    }

    /// Advance the simulated clock by `d`.
    pub(crate) fn advance(&self, d: Duration) {
        let mut now = self.0.lock().expect("test clock");
        *now += d;
    }

    /// The `Fn() -> Instant` closure to pass to [`Driver::with_clock`].
    pub(crate) fn as_fn(&self) -> impl Fn() -> Instant + Send + 'static {
        let cell = self.0.clone();
        move || *cell.lock().expect("test clock")
    }
}

/// Wrap an SPDU as a module→host `T_Data_Last` R_TPDU (+ trailing T_SB,
/// data_available clear) on transport connection `tcid`.
fn r_data(tcid: u8, spdu: &[u8]) -> Vec<u8> {
    use dvb_ci::tpdu::{SbValue, tags as tpdu_tags};
    let mut v = vec![tpdu_tags::DATA_LAST, (1 + spdu.len()) as u8, tcid];
    v.extend_from_slice(spdu);
    v.extend_from_slice(&[tpdu_tags::SB, 0x02, tcid, SbValue::new(false).get()]);
    v
}

/// Wrap an APDU for delivery on `session_nb` (session_number prefix), then as
/// a module→host R_TPDU on tcid 1.
pub(crate) fn r_apdu(session_nb: u16, apdu: &[u8]) -> Vec<u8> {
    use dvb_ci::spdu::SessionNumber;
    let mut spdu = ser(&SessionNumber {
        length_form: dvb_ci::length::LengthForm::Minimal,
        session_nb,
    });
    spdu.extend_from_slice(apdu);
    r_data(1, &spdu)
}

/// A standalone module→host `T_SB` (data_available clear) ack — flushes one
/// queued host write per turn (#337).
pub(crate) fn sb() -> Vec<u8> {
    use dvb_ci::tpdu::{SbValue, tags as tpdu_tags};
    vec![tpdu_tags::SB, 0x02, 0x01, SbValue::new(false).get()]
}

/// Feed one scripted module frame into the mock and pump it, then pump a
/// handful of SB acks so any queued host writes flush.
pub(crate) fn feed(d: &mut Driver<MockCaDevice>, frame: Vec<u8>) {
    d.device_mut().inbound.push_back(frame);
    d.pump(Duration::from_millis(10)).unwrap();
    for _ in 0..8 {
        d.device_mut().inbound.push_back(sb());
        d.pump(Duration::from_millis(10)).unwrap();
    }
}

/// Drive the EN 50221 handshake through the `Driver` until host_control and
/// the other module-provided sessions are open (mirrors the stack-level
/// `stack_with_ca_session`, but exercises the real driver I/O path).
pub(crate) fn driver_with_sessions() -> Driver<MockCaDevice> {
    use dvb_ci::objects::resource_manager::Profile;
    use dvb_ci::resource::{
        APPLICATION_INFORMATION, CONDITIONAL_ACCESS_SUPPORT, HOST_CONTROL, MMI, RESOURCE_MANAGER,
    };
    use dvb_ci::spdu::{CreateSessionResponse, OpenSessionRequest, SessionStatus};

    let mut d = Driver::new(MockCaDevice::new([]), DRIVER, Arc::new(|| None));
    d.init().unwrap();
    // module accepts the transport connection
    feed(&mut d, vec![tags::C_T_C_REPLY, 0x01, 0x01]);
    // module opens the host's resource_manager → RM session 1
    feed(
        &mut d,
        r_data(
            1,
            &ser(&OpenSessionRequest {
                length_form: dvb_ci::length::LengthForm::Minimal,
                resource: RESOURCE_MANAGER,
            }),
        ),
    );
    // module's profile → host: CamReady + profile_change + create_session for
    // each module-provided resource.
    feed(
        &mut d,
        r_apdu(
            1,
            &ser(&Profile {
                length_form: dvb_ci::length::LengthForm::Minimal,
                resources: vec![
                    APPLICATION_INFORMATION,
                    CONDITIONAL_ACCESS_SUPPORT,
                    MMI,
                    HOST_CONTROL,
                ],
            }),
        ),
    );
    // module accepts each create_session (session nbs 2..=5 in registration order)
    for (nb, res) in [
        (2u16, APPLICATION_INFORMATION),
        (3, CONDITIONAL_ACCESS_SUPPORT),
        (4, MMI),
        (5, HOST_CONTROL),
    ] {
        feed(
            &mut d,
            r_data(
                1,
                &ser(&CreateSessionResponse {
                    length_form: dvb_ci::length::LengthForm::Minimal,
                    status: SessionStatus::Ok,
                    resource: res,
                    session_nb: nb,
                }),
            ),
        );
    }
    d
}

// Session numbers the module allocates in `driver_with_sessions`, in
// registration order: RM=1, app_info=2, conditional_access=3, mmi=4,
// host_control=5. (Asserted by `handshake_opens_expected_sessions`.)
const RM_SESSION: u16 = 1;
pub(crate) const CA_SESSION: u16 = 3;
const MMI_SESSION: u16 = 4;
const HOST_CONTROL_SESSION: u16 = 5;

// A padded `tune` from the CAM is refused by dvb-ci's strict parser; the
// runtime must surface that as `Notification::Error`, not drop it.

// A malformed APDU on other resources is reported too (MMI `enq` with a
// truncated body here), not silently ignored.

/// Assert some host write carries `session_number(session_nb)` immediately
/// followed by the exact `apdu` bytes (byte-exact APDU on the right session).
fn assert_apdu_on_session(d: &Driver<MockCaDevice>, session_nb: u16, apdu: &[u8]) {
    use dvb_ci::spdu::SessionNumber;
    let mut want = ser(&SessionNumber {
        length_form: dvb_ci::length::LengthForm::Minimal,
        session_nb,
    });
    want.extend_from_slice(apdu);
    let hit = d.device().ops.iter().any(|op| match op {
        DeviceOp::Write(w) => w.windows(want.len()).any(|x| x == want.as_slice()),
        _ => false,
    });
    assert!(
        hit,
        "expected APDU {apdu:02X?} on session {session_nb} (session-prefixed {want:02X?}) in writes"
    );
}

/// How many host writes carry `session_number(session_nb)` immediately
/// followed by the exact `apdu` bytes — used to distinguish an initial
/// send from a later re-send (#763 Task 5's re-query timer).
fn count_apdu_on_session(d: &Driver<MockCaDevice>, session_nb: u16, apdu: &[u8]) -> usize {
    use dvb_ci::spdu::SessionNumber;
    let mut want = ser(&SessionNumber {
        length_form: dvb_ci::length::LengthForm::Minimal,
        session_nb,
    });
    want.extend_from_slice(apdu);
    d.device()
        .ops
        .iter()
        .filter(|op| match op {
            DeviceOp::Write(w) => w.windows(want.len()).any(|x| x == want.as_slice()),
            _ => false,
        })
        .count()
}

/// A [`MockCaDevice`] that reports a non-zero [`CaDevice::reset_settle`],
/// like the Linux device (r10-O-10).
struct SettleDevice {
    inner: MockCaDevice,
    settle: Duration,
}

impl CaDevice for SettleDevice {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buf)
    }
    fn write(&mut self, buf: &[u8]) -> io::Result<()> {
        self.inner.write(buf)
    }
    fn reset(&mut self) -> io::Result<()> {
        self.inner.reset()
    }
    fn reset_settle(&self) -> Duration {
        self.settle
    }
    fn slot_info(&mut self) -> io::Result<SlotInfo> {
        self.inner.slot_info()
    }
    fn poll(&mut self, timeout: Duration) -> io::Result<bool> {
        self.inner.poll(timeout)
    }
}

const SETTLE: Duration = Duration::from_secs(3);

fn settling_driver(clock: &TestClock) -> Driver<SettleDevice> {
    Driver::new(
        SettleDevice {
            inner: MockCaDevice::new([]),
            settle: SETTLE,
        },
        DRIVER,
        Arc::new(|| None),
    )
    .with_clock(clock.as_fn())
}

fn create_tc_writes(d: &Driver<SettleDevice>) -> usize {
    d.device()
        .inner
        .ops
        .iter()
        .filter(|o| matches!(o, DeviceOp::Write(w) if w[0] == tags::CREATE_T_C))
        .count()
}

/// A [`SettleDevice`] whose `write` is refused with `EINVAL`
/// (`InvalidInput`) a set number of times, like the kernel's
/// `dvb_ca_en50221_io_write` while the slot is not yet RUNNING.
struct NotRunningDevice {
    inner: SettleDevice,
    refusals_left: u32,
    refused: u32,
}

impl CaDevice for NotRunningDevice {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buf)
    }
    fn write(&mut self, buf: &[u8]) -> io::Result<()> {
        if self.refusals_left > 0 {
            self.refusals_left -= 1;
            self.refused += 1;
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }
        self.inner.write(buf)
    }
    fn reset(&mut self) -> io::Result<()> {
        self.inner.reset()
    }
    fn reset_settle(&self) -> Duration {
        self.inner.reset_settle()
    }
    fn slot_info(&mut self) -> io::Result<SlotInfo> {
        self.inner.slot_info()
    }
    fn poll(&mut self, timeout: Duration) -> io::Result<bool> {
        self.inner.poll(timeout)
    }
}

fn not_running_driver(clock: &TestClock, refusals: u32) -> Driver<NotRunningDevice> {
    Driver::new(
        NotRunningDevice {
            inner: SettleDevice {
                inner: MockCaDevice::new([]),
                settle: SETTLE,
            },
            refusals_left: refusals,
            refused: 0,
        },
        DRIVER,
        Arc::new(|| None),
    )
    .with_clock(clock.as_fn())
}

fn create_tc_count(d: &Driver<NotRunningDevice>) -> usize {
    d.device()
        .inner
        .inner
        .ops
        .iter()
        .filter(|o| matches!(o, DeviceOp::Write(w) if w[0] == tags::CREATE_T_C))
        .count()
}

// Real hardware (DD CXD2099 + AlphaCrypt, 4th re-open in ~12 min): the
// first post-settle write came back `EINVAL` because the CAM had not
// reached the kernel's RUNNING state yet, and `pump` returned it. It must
// be retried until the slot accepts it.

// The retry window is bounded: a slot that never comes up is reported
// (with the original `InvalidInput`), not retried forever.

// The re-query timer armed before the handshake completes must not put
// anything on the wire: with no service added there is nothing to
// re-query, and no `ca_pmt` APDU (tag `9F 80 32`) is ever written however
// long the pumping goes before the CAM answers.

// r10-O-10 (a): a reset no longer blocks — `init` and `pump` return
// at once while the slot settles (the pre-fix `reset` slept 3 s).

// r10-O-10 (b): no transport traffic before the deadline; the normal
// sequence (exactly one Create_T_C, same bytes as a zero-settle
// device) after it.

// r10-O-10 (c): a second reset during settling restarts the deadline
// and drops the stale queued Create_T_C (still exactly one afterwards).

fn slot_queries(d: &Driver<SettleDevice>) -> usize {
    d.device()
        .inner
        .ops
        .iter()
        .filter(|o| matches!(o, DeviceOp::SlotInfo))
        .count()
}

// #4767: a slot read of "absent" inside the window after the driver's own
// reset is the reset settling, not a removal: no hot-plug, no re-`Init`,
// no settle restart, and `Create_T_C` goes out only after the window.

// #4767: a module pulled during the settle window is reported at expiry
// and the queued `Create_T_C` is not written to the empty slot.

// #4767: once the window has ended an absent read is a real removal.

// #4767: absent after the module first read present inside the window is
// a removal as well.

// r10-W-21: `pump`'s stack-clock advance must reflect real (here,
// simulated) elapsed time, not the `timeout` argument on its own —
// pre-fix, calling `pump(1s)` twice back-to-back with almost no real
// time between them still advanced the stack's clock by a full second
// each time, exactly as if a full second really had passed.

// --- #726: CAM + card hot-plug notifications ---

// A module remove/insert rebuilds the stack through
// `reset_module_state`: the caller's stateful UTC clock must survive, so
// the next `date_time_enq` carries the new instant, not `None`.

// r10-O-13: the MMI keyword heuristic reports a card *transition*, not
// every menu that repeats the same text.

// --- #763 Task 3: ManagedCa + add_service ---

/// A `CA_descriptor` TLV (ISO/IEC 13818-1 §2.6.16): tag `0x09`, len `4`,
/// `CA_system_id`(2), `reserved(3)`/`CA_PID`(13).
pub(crate) fn ca_descriptor(ca_system_id: u16, pid: Pid) -> [u8; 6] {
    [
        0x09,
        0x04,
        (ca_system_id >> 8) as u8,
        ca_system_id as u8,
        0xE0 | ((pid.value() >> 8) as u8 & 0x1F),
        pid.value() as u8,
    ]
}

/// A synthetic scrambled-service PMT: programme-level `CA_descriptor`
/// (`CA_system_id` `0x0500` = Viaccess, a real assigned value per the
/// TSDuck CA-system registry consumed by `dvb_si::descriptors::ca::ca_system_name`),
/// one scrambled H.264 video ES (own `CA_descriptor`), and one clear AAC
/// audio ES.
///
/// **Provenance:** no committed capture in this repo's fixture corpus
/// carries a scrambled PMT — `fixtures/ts/tnt-5w-12732v-isi6-10s.ts`'s
/// five PMTs (verified via `cargo run -p dvb-tools -- dump ... --json`)
/// are all clear/FTA services, and no CA-descriptor-bearing capture exists
/// under `private/fixtures/` either. This hand-rolls the wire bytes per
/// ISO/IEC 13818-1 §2.4.4.9's PMT syntax instead, mirroring the exact
/// precedent already established by `dvb-ci/src/builder.rs`'s
/// `build_test_pmt()` (a hand-rolled buffer "that mirrors a real
/// CA-protected service") — real `CA_system_id`/`stream_type` values, real
/// CRC, just not sourced from an off-air capture.
pub(crate) fn build_ca_pmt_fixture(program_number: u16) -> Vec<u8> {
    const VIACCESS: u16 = 0x0500;
    let prog_ca = ca_descriptor(VIACCESS, Pid::from_const(0x0064));
    let es0_ca = ca_descriptor(VIACCESS, Pid::from_const(0x0065));

    let mut body = Vec::new();
    body.push(0x02); // table_id (PMT)
    body.push(0); // section_length placeholder (fixed up below)
    body.push(0);
    body.extend_from_slice(&program_number.to_be_bytes());
    body.push(0xC3); // reserved(2)='11' | version(5)=1 | current_next=1
    body.push(0x00); // section_number
    body.push(0x00); // last_section_number
    body.push(0xE0 | 0x01); // reserved(3) | PCR_PID(13) = 0x0100
    body.push(0x00);
    body.push(0xF0 | ((prog_ca.len() >> 8) as u8 & 0x0F));
    body.push(prog_ca.len() as u8);
    body.extend_from_slice(&prog_ca);
    // ES0: H.264 video, pid 0x0100, scrambled (own CA_descriptor).
    body.push(0x1B);
    body.push(0xE0 | 0x01);
    body.push(0x00);
    body.push(0xF0 | ((es0_ca.len() >> 8) as u8 & 0x0F));
    body.push(es0_ca.len() as u8);
    body.extend_from_slice(&es0_ca);
    // ES1: AAC ADTS audio, pid 0x0101, clear.
    body.push(0x0F);
    body.push(0xE0 | 0x01);
    body.push(0x01);
    body.push(0xF0);
    body.push(0x00);

    let section_length = body.len() - 3 + 4;
    body[1] = 0xB0 | ((section_length >> 8) as u8 & 0x0F);
    body[2] = section_length as u8;
    let crc = broadcast_common::crc32_mpeg2::compute(&body);
    body.extend_from_slice(&crc.to_be_bytes());
    body
}

/// Same layout as [`build_ca_pmt_fixture`] but with the PCR carried on its
/// own **dedicated** `PCR_PID` (`0x00FF`) — distinct from every ES PID
/// (`0x0100`/`0x0101`) and CA PID (`0x0064`/`0x0065`) — a legitimate DVB
/// config (ISO/IEC 13818-1 §2.4.4.9) that `build_ca_pmt_fixture`'s
/// `PCR_PID == video ES PID` masks: the #763 final-review regression
/// fixture for `required_pids`/`feed_ts` PCR routing.
pub(crate) fn build_ca_pmt_fixture_dedicated_pcr(program_number: u16) -> Vec<u8> {
    const VIACCESS: u16 = 0x0500;
    let prog_ca = ca_descriptor(VIACCESS, Pid::from_const(0x0064));
    let es0_ca = ca_descriptor(VIACCESS, Pid::from_const(0x0065));

    let mut body = Vec::new();
    body.push(0x02); // table_id (PMT)
    body.push(0); // section_length placeholder (fixed up below)
    body.push(0);
    body.extend_from_slice(&program_number.to_be_bytes());
    body.push(0xC3); // reserved(2)='11' | version(5)=1 | current_next=1
    body.push(0x00); // section_number
    body.push(0x00); // last_section_number
    body.push(0xE0); // reserved(3) | PCR_PID(13) high byte = 0x00FF >> 8
    body.push(0xFF); // PCR_PID low byte — dedicated, outside the ES/CA set
    body.push(0xF0 | ((prog_ca.len() >> 8) as u8 & 0x0F));
    body.push(prog_ca.len() as u8);
    body.extend_from_slice(&prog_ca);
    // ES0: H.264 video, pid 0x0100, scrambled (own CA_descriptor).
    body.push(0x1B);
    body.push(0xE0 | 0x01);
    body.push(0x00);
    body.push(0xF0 | ((es0_ca.len() >> 8) as u8 & 0x0F));
    body.push(es0_ca.len() as u8);
    body.extend_from_slice(&es0_ca);
    // ES1: AAC ADTS audio, pid 0x0101, clear.
    body.push(0x0F);
    body.push(0xE0 | 0x01);
    body.push(0x01);
    body.push(0xF0);
    body.push(0x00);

    let section_length = body.len() - 3 + 4;
    body[1] = 0xB0 | ((section_length >> 8) as u8 & 0x0F);
    body[2] = section_length as u8;
    let crc = broadcast_common::crc32_mpeg2::compute(&body);
    body.extend_from_slice(&crc.to_be_bytes());
    body
}

/// Same layout as [`build_ca_pmt_fixture`] but with no `CA_descriptor`
/// anywhere (an ordinary clear/FTA service) — the negative-control PMT for
/// [`CaError::NoCaDescriptor`].
pub(crate) fn build_clear_pmt_fixture(program_number: u16) -> Vec<u8> {
    let mut body = Vec::new();
    body.push(0x02);
    body.push(0);
    body.push(0);
    body.extend_from_slice(&program_number.to_be_bytes());
    body.push(0xC3);
    body.push(0x00);
    body.push(0x00);
    body.push(0xE0 | 0x01);
    body.push(0x00);
    body.push(0xF0); // program_info_length = 0
    body.push(0x00);
    // ES0: H.264 video, pid 0x0100, clear.
    body.push(0x1B);
    body.push(0xE0 | 0x01);
    body.push(0x00);
    body.push(0xF0);
    body.push(0x00);

    let section_length = body.len() - 3 + 4;
    body[1] = 0xB0 | ((section_length >> 8) as u8 & 0x0F);
    body[2] = section_length as u8;
    let crc = broadcast_common::crc32_mpeg2::compute(&body);
    body.extend_from_slice(&crc.to_be_bytes());
    body
}

// r10-W-20: the re-query timer must surface a corrupt stored PMT as an
// `Err` from the public `pump` entry point — never a panic — and the
// failure must be sticky: a corrupt (or CAM-supplied) service must not
// silently swallow the healthy services' resend, and must keep
// reporting on every later tick. A service with truncated stored
// `pmt_raw` (corruption of the caller's own state after a successful
// add — the only corrupt shape the stored bytes can hold, since
// `add_service` re-serializes them) joins a healthy service added
// through the public `add_service`; when the 5s timer fires, the
// healthy pair still goes out, the corrupt one's re-parse failure is
// recorded, and `pump` returns it as `Err` — twice in a row.

/// The constructor-level corrupt PMT: a 5004-byte programme CA loop
/// (CAID `0x0B00`), past dvb-ci's 4095-byte `program_info_length` cap.
/// dvb-si's parse only 12-bit-checks lengths against the physical
/// buffer, so this shape exists only via `PmtSection::new` — standing
/// in for a corrupt reassembly reaching `add_service` as a value.
fn corrupt_ca_section_ctor() -> PmtSection<'static> {
    const LOOP: usize = 5004;
    let mut prog_info: Vec<u8> = Vec::with_capacity(LOOP);
    for _ in 0..LOOP / 6 {
        // CA_descriptor: CAID 0x0B00, CA_PID 0x0100 (4-byte body).
        prog_info.extend_from_slice(&[0x09u8, 0x04, 0x0B, 0x00, 0xE1, 0x00]);
    }
    assert_eq!(prog_info.len(), LOOP);
    PmtSection::new(
        1,
        dvb_si::tables::SectionVersion::new(1, true, 0, 0),
        Pid::from_const(0x0200),
        dvb_si::descriptors::DescriptorLoop::new(Box::leak(prog_info.into_boxed_slice())),
        Vec::new(),
    )
}

// r10-W-20: `add_service` must reject a PMT whose CA loop cannot be
// encoded into a `ca_pmt` (over-range `program_info_length`) as
// `CaError::Serialize` from the public entry point — pre-fix this
// reached `.to_bytes().unwrap()` and panicked inside the dvb-ci serializer.

// --- #1067: managed add_service/requery must CAID-filter like the raw
// `descramble` path already does ---

/// Same layout as [`build_ca_pmt_fixture`] but with TWO programme-level
/// `CA_descriptor`s (Viaccess `0x0500` and Nagravision `0x1800` — both
/// real assigned values per the TSDuck CA-system registry, mirroring
/// `dvb_ci::builder`'s own two-CAID `build_test_pmt` fixture) and no
/// ES-level CA — the #1067 regression fixture: a CAM that advertises
/// only one of the two CAIDs must have the other filtered out of the
/// sent `ca_pmt`.
fn build_ca_pmt_fixture_two_caids(program_number: u16) -> Vec<u8> {
    const VIACCESS: u16 = 0x0500;
    const NAGRA: u16 = 0x1800;
    let prog_ca_a = ca_descriptor(VIACCESS, Pid::from_const(0x0064));
    let prog_ca_b = ca_descriptor(NAGRA, Pid::from_const(0x0066));
    let mut prog_ca = Vec::new();
    prog_ca.extend_from_slice(&prog_ca_a);
    prog_ca.extend_from_slice(&prog_ca_b);

    let mut body = Vec::new();
    body.push(0x02); // table_id (PMT)
    body.push(0);
    body.push(0);
    body.extend_from_slice(&program_number.to_be_bytes());
    body.push(0xC3);
    body.push(0x00);
    body.push(0x00);
    body.push(0xE0 | 0x01); // PCR_PID = 0x0100
    body.push(0x00);
    body.push(0xF0 | ((prog_ca.len() >> 8) as u8 & 0x0F));
    body.push(prog_ca.len() as u8);
    body.extend_from_slice(&prog_ca);
    // ES0: clear AAC audio, pid 0x0100 — no ES-level CA, so this
    // fixture isolates the programme-level filter.
    body.push(0x0F);
    body.push(0xE0 | 0x01);
    body.push(0x00);
    body.push(0xF0);
    body.push(0x00);

    let section_length = body.len() - 3 + 4;
    body[1] = 0xB0 | ((section_length >> 8) as u8 & 0x0F);
    body[2] = section_length as u8;
    let crc = broadcast_common::crc32_mpeg2::compute(&body);
    body.extend_from_slice(&crc.to_be_bytes());
    body
}

// --- #763 Task 4: set_cat + emm_pids/descramble_pids ---

/// A hand-built CAT section (ISO/IEC 13818-1 §2.4.4.7): table_id 0x01, a
/// flat descriptor loop of `CA_descriptor`s (ISO/IEC 13818-1 §2.6.16, tag
/// 0x09; the `ca_descriptor` helper above builds the same TLV used for
/// PMTs). No off-air CAT capture exists in this repo's fixture corpus
/// (verified: none of the committed `.ts` captures carry PID 0x0001),
/// mirroring the same hand-rolled-fixture precedent as
/// `build_ca_pmt_fixture` and `dvb_si::tables::cat`'s own unit tests.
pub(crate) fn build_cat_fixture(descriptors: &[u8]) -> Vec<u8> {
    const EXTENSION_HEADER_LEN: u16 = 5;
    const CRC_LEN: u16 = 4;
    let section_length = EXTENSION_HEADER_LEN + descriptors.len() as u16 + CRC_LEN;
    let mut v = Vec::new();
    v.push(0x01); // table_id (CAT)
    v.push(0xB0 | ((section_length >> 8) as u8 & 0x0F));
    v.push((section_length & 0xFF) as u8);
    v.extend_from_slice(&[0xFF, 0xFF]); // table_id_extension (reserved for CAT)
    v.push(0xC1); // reserved(2)='11' | version(5)=0 | current_next=1
    v.push(0x00); // section_number
    v.push(0x00); // last_section_number
    v.extend_from_slice(descriptors);
    let crc = broadcast_common::crc32_mpeg2::compute(&v);
    v.extend_from_slice(&crc.to_be_bytes());
    v
}

// Task 4 review fix (MEDIUM): `recompute_emm_pids` must dedup like its
// sibling `recompute_service_pids` does — two CAT `CA_descriptor`s
// (distinct `CA_system_id`s, both CAM-advertised) that happen to share
// one `EMM_PID` (a real multi-CAS-on-one-EMM-PID broadcast setup) must
// list that PID exactly once, not twice.

/// Same layout as [`build_ca_pmt_fixture`] but with a distinct PCR/ES PID
/// set, so a second added service proves `descramble_pids` is a real
/// union rather than one programme's PIDs happening to repeat.
fn build_ca_pmt_fixture_distinct_pids(program_number: u16) -> Vec<u8> {
    const VIACCESS: u16 = 0x0500;
    let prog_ca = ca_descriptor(VIACCESS, Pid::from_const(0x0074));
    let es0_ca = ca_descriptor(VIACCESS, Pid::from_const(0x0075));

    let mut body = Vec::new();
    body.push(0x02); // table_id (PMT)
    body.push(0);
    body.push(0);
    body.extend_from_slice(&program_number.to_be_bytes());
    body.push(0xC3);
    body.push(0x00);
    body.push(0x00);
    body.push(0xE0 | 0x02); // PCR_PID = 0x0200
    body.push(0x00);
    body.push(0xF0 | ((prog_ca.len() >> 8) as u8 & 0x0F));
    body.push(prog_ca.len() as u8);
    body.extend_from_slice(&prog_ca);
    // ES0: H.264 video, pid 0x0200, scrambled.
    body.push(0x1B);
    body.push(0xE0 | 0x02);
    body.push(0x00);
    body.push(0xF0 | ((es0_ca.len() >> 8) as u8 & 0x0F));
    body.push(es0_ca.len() as u8);
    body.extend_from_slice(&es0_ca);
    // ES1: AAC ADTS audio, pid 0x0201, clear.
    body.push(0x0F);
    body.push(0xE0 | 0x02);
    body.push(0x01);
    body.push(0xF0);
    body.push(0x00);

    let section_length = body.len() - 3 + 4;
    body[1] = 0xB0 | ((section_length >> 8) as u8 & 0x0F);
    body[2] = section_length as u8;
    let crc = broadcast_common::crc32_mpeg2::compute(&body);
    body.extend_from_slice(&crc.to_be_bytes());
    body
}

// --- #763 Task 5: re-query timer + edge-triggered Entitlement ---

/// Build a `ca_pmt_reply` (EN 50221 §8.4.3.5, Table 26) for `program_number`
/// carrying programme-level `ca_enable` (`None` = `CA_enable_flag` clear).
pub(crate) fn ca_pmt_reply_for(
    program_number: u16,
    ca_enable: Option<dvb_ci::objects::ca_pmt_reply::CaEnable>,
) -> dvb_ci::objects::ca_pmt_reply::CaPmtReply {
    dvb_ci::objects::ca_pmt_reply::CaPmtReply {
        length_form: dvb_ci::length::LengthForm::Minimal,
        program_number,
        version_number: 1,
        current_next_indicator: true,
        ca_enable,
        streams: vec![],
        reserved_version: Default::default(),
        reserved_ca_enable: Default::default(),
    }
}

// --- #765 (retained under #1032): re-query must reflect the CURRENT
// active set, rebuilt fresh each tick, not a stale/frozen list ---

// --- #763 Task 6: remove_service + clear managed state on CAM hot-plug ---

// #1389 wire-level: A and B are added; A's PMT then changes its ECM PIDs
// (`0x0064`/`0x0065` -> `0x0074`/`0x0075`, same programme number). Exactly
// one new `ca_pmt` goes out: `list_management = update`, `cmd_id =
// ok_descrambling`, carrying the NEW PIDs and none of the old; B's record
// is untouched; A's record is the NEW one (its PIDs, built bytes and raw PMT).

// #1389: after an update, `remove_service` re-drives the removal from the
// NEW raw PMT (distinct PIDs, so the old PMT would produce different bytes).

// #1389: the update `ca_pmt` is CAID-filtered exactly like `add_service`'s
// (#1067): a CAM advertising only Viaccess must not be sent the Nagra descriptor.

// A CAM can deliver a legal link-layer frame far larger than 4094 bytes
// of TPDU (a `Tdata_last` block carries up to 65534 bytes); the driver
// must hand the device a buffer sized for the largest one, not a
// 4096-byte scratch buffer (audit a20-21).
// A host that only ever calls `pump` never drains the queue, so a CAM
// sending one notification per malformed frame must not grow it without
// bound (audit a20-38): the oldest are discarded past the cap, and every
// discard is counted.

// The behavioural half of a20-21: a device that refuses a frame which
// does not fit the caller's buffer (exactly `LinuxCaDevice`'s contract)
// must not fail the pump for a legal `Tdata_last` block larger than the
// old 4096-byte buffer.

// --- #2947: the public control API, timers, CA PIDs and card inference ---

const APP_INFO_SESSION: u16 = 2;

fn ca_pmt_for(
    pmt: &PmtSection<'_>,
    list_management: CaPmtListManagement,
    cmd_id: CaPmtCmdId,
) -> Vec<u8> {
    let bytes = build_ca_pmt(pmt, list_management, cmd_id)
        .to_bytes()
        .unwrap();
    assert_eq!(&bytes[..3], &[0x9F, 0x80, 0x32], "ca_pmt APDU tag");
    let parsed = dvb_ci::objects::ca_pmt::CaPmt::parse(&bytes).unwrap();
    assert_eq!(parsed.list_management, list_management);
    assert_eq!(parsed.cmd_id, Some(cmd_id));
    assert_eq!(parsed.program_number, 1546);
    bytes
}

// #2947: exactly at the settle deadline the deferred writes flush; one
// nanosecond earlier they must not.

// #2947: an `EINVAL` at the exact instant the slot-ready grace window
// ends is reported, not retried.

// #2947: a retry armed after an `EINVAL` waits `SLOT_RETRY`, not zero
// time.

/// A device that reports a readiness edge but hands back no bytes.
struct ReadBreaksDevice(MockCaDevice);

impl CaDevice for ReadBreaksDevice {
    fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
        Ok(0)
    }
    fn write(&mut self, buf: &[u8]) -> io::Result<()> {
        self.0.write(buf)
    }
    fn reset(&mut self) -> io::Result<()> {
        self.0.reset()
    }
    fn reset_settle(&self) -> Duration {
        self.0.reset_settle()
    }
    fn slot_info(&mut self) -> io::Result<SlotInfo> {
        self.0.slot_info()
    }
    fn poll(&mut self, _timeout: Duration) -> io::Result<bool> {
        Ok(true)
    }
}

// #2947: a readiness edge that yields zero bytes is not a processed frame.

// #2947: a refusal produced by an earlier call, still in a full queue,
// is not attributed to a later successful call.

// #2947: the refusal produced by this very call is reported.

fn ca_info(ids: &[u16]) -> Notification {
    Notification::CaInfo {
        ca_system_ids: ids.to_vec(),
    }
}

fn ca_pmt_reply(descrambling_ok: bool) -> Notification {
    Notification::CaPmtReply {
        program_number: 1546,
        ca_enable: None,
        descrambling_ok,
    }
}

#[cfg(test)]
#[path = "tests/hotplug.rs"]
mod hotplug;

#[cfg(test)]
#[path = "tests/service.rs"]
mod service;

#[cfg(test)]
#[path = "tests/requery.rs"]
mod requery;
