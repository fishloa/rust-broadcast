//! Frame an SPDU session header around an APDU, then split and dispatch it.
//!
//! Run with: `cargo run -p dvb-ci --example session_apdu`

use broadcast_core::{Parse, Serialize};
use dvb_ci::AnyApdu;
use dvb_ci::ci_ext;
use dvb_ci::length::LengthForm;
use dvb_ci::objects::ca_info::CaInfo;
use dvb_ci::resource::CONDITIONAL_ACCESS_SUPPORT;
use dvb_ci::spdu::{OpenSessionRequest, SessionNumber};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let open = OpenSessionRequest {
        length_form: LengthForm::Minimal,
        resource: CONDITIONAL_ACCESS_SUPPORT,
    };
    let open_wire = open.try_to_bytes()?;
    println!("open_session_request: {open_wire:02X?}");
    let reparsed = OpenSessionRequest::parse(&open_wire)?;
    println!("  resource: {}", reparsed.resource.name());
    println!(
        "  TS 101 699 resource: {}",
        ci_ext::classify(reparsed.resource).is_some()
    );

    let header = SessionNumber {
        length_form: LengthForm::Minimal,
        session_nb: 1,
    };
    let apdu = CaInfo {
        length_form: LengthForm::Minimal,
        ca_system_ids: vec![0x0500, 0x0B00],
    };
    let mut frame = header.try_to_bytes()?;
    frame.extend_from_slice(&apdu.try_to_bytes()?);
    println!("session_number + ca_info: {frame:02X?}");

    let header = SessionNumber::parse(&frame)?;
    let body = &frame[header.header_len()..];
    let any = AnyApdu::parse(body)?;
    println!(
        "session {} carries {} ({})",
        header.session_nb,
        any.name(),
        any.tag()
    );
    Ok(())
}
