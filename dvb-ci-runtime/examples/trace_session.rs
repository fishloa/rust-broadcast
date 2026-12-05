//! Record the link to a mock CAM and print the annotated trace.
//!
//! Run: `cargo run -p dvb-ci-runtime --example trace_session`

use std::time::Duration;

use dvb_ci::tpdu::tags;
use dvb_ci_runtime::device::RecordingCaDevice;
use dvb_ci_runtime::{Driver, DriverBounds, MockCaDevice, trace};

fn driver_bounds() -> DriverBounds {
    DriverBounds::en50221_host()
}

fn main() -> std::io::Result<()> {
    let dev = RecordingCaDevice::new(MockCaDevice::new([vec![tags::C_T_C_REPLY, 0x01, 0x01]]));
    let mut driver = Driver::new(dev, driver_bounds(), std::sync::Arc::new(|| None));
    driver.init()?;
    for _ in 0..3 {
        driver.pump(Duration::from_millis(100))?;
    }
    print!("{}", trace::decode_log(driver.device().log()));
    Ok(())
}
