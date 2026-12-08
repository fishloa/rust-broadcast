//! Feed a scrambled TS through `CaDescrambler` over in-memory devices.
//!
//! The wrapper keeps only the PIDs the CAM needs (here just the CAT PID, as no
//! service has been added) and returns whatever the data device descrambled.
//!
//! Run: `cargo run -p dvb-ci-runtime --example descrambler_feed`

use std::time::Duration;

use dvb_ci_runtime::{
    CaDescrambler, Driver, DriverBounds, MockCaDevice, MockCiDataDevice, StackBounds,
    TransportBounds,
};
use mpeg_ts::ts::{TS_PACKET_SIZE, TS_SYNC_BYTE};

const CAT_PID: u16 = 0x0001;
const VIDEO_PID: u16 = 0x0100;
const MAX_STALLED_WRITES: u32 = 4;

fn driver_bounds() -> DriverBounds {
    DriverBounds::en50221_host()
        .with_stack(
            StackBounds::en50221_host()
                .with_transport(
                    TransportBounds::en50221_host()
                        .with_poll_interval(Duration::from_millis(100))
                        .with_reply_timeout(Duration::from_secs(1))
                        .with_max_setup_attempts(5)
                        .with_max_reassembly_len(2 * 1024 * 1024)
                        .with_max_outbound_queue(64),
                )
                .with_max_sessions(32),
        )
        .with_max_pending_notifications(1024)
        .with_slot_ready_grace(Duration::from_secs(12))
        .with_slot_retry(Duration::from_millis(250))
}

fn packet(pid: u16) -> [u8; TS_PACKET_SIZE] {
    let mut p = [0xFF; TS_PACKET_SIZE];
    p[0] = TS_SYNC_BYTE;
    p[1..3].copy_from_slice(&pid.to_be_bytes());
    p
}

fn main() -> std::io::Result<()> {
    let driver = Driver::new(
        MockCaDevice::new([]),
        driver_bounds(),
        std::sync::Arc::new(|| None),
    );
    let module_output = packet(CAT_PID).to_vec();
    let data = MockCiDataDevice::new([module_output]);
    let mut descrambler = CaDescrambler::new(driver, data, MAX_STALLED_WRITES);

    println!("required PIDs: {:?}", descrambler.required_pids());

    let mut input = Vec::new();
    input.extend_from_slice(&packet(CAT_PID));
    input.extend_from_slice(&packet(VIDEO_PID));
    let out = descrambler.feed_ts(&input)?;

    println!("fed {} packets", input.len() / TS_PACKET_SIZE);
    println!(
        "written to the CAM: {} packet(s)",
        descrambler.ci().written_ts().len() / TS_PACKET_SIZE
    );
    println!("descrambled back: {} packet(s)", out.len() / TS_PACKET_SIZE);
    Ok(())
}
