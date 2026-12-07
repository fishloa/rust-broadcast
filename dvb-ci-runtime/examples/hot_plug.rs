//! React to CAM insertion and removal edges with `Driver::pump_hotplug`.
//!
//! The mock's slot status is flipped by hand; a real `linux` device reports it
//! from the kernel.
//!
//! Run: `cargo run -p dvb-ci-runtime --example hot_plug`

use std::time::Duration;

use dvb_ci_runtime::{Driver, DriverBounds, HotPlug, MockCaDevice, StackBounds, TransportBounds};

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

fn main() -> std::io::Result<()> {
    let mut driver = Driver::new(
        MockCaDevice::new([]),
        driver_bounds(),
        std::sync::Arc::new(|| None),
    );
    driver.init()?;

    let mut seen = Vec::new();
    for present in [true, false, true] {
        driver.device_mut().slot.module_present = present;
        driver.pump_hotplug(Duration::from_millis(10), |event| match event {
            HotPlug::CamPresent => seen.push("CAM inserted: re-send pending ca_pmt"),
            HotPlug::CamRemoved => seen.push("CAM removed: stop descrambling"),
            _ => seen.push("card event"),
        })?;
    }
    for line in &seen {
        println!("{line}");
    }
    println!("{} hot-plug event(s)", seen.len());
    Ok(())
}
