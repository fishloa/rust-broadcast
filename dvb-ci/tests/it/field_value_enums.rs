//! Every spec enum whose catch-all arm carries a field value encodes exactly
//! the value it carries: a value the field cannot hold is refused when the arm
//! is built, never rewritten by the encoder.

use broadcast_core::error::FieldOverflow;
use broadcast_core::reserved::FieldValue;
use dvb_ci::ci_ext::power_manager::ActivationState as PowerState;
use dvb_ci::ci_ext::status_query::ActivationState as StatusState;
use dvb_ci::ci_plus::low_speed_comms_v4::ConnectionState;
use dvb_ci::objects::ca_pmt_reply::CaEnable;

fn assert_exhaustive(width: u32, decode: fn(u8) -> u8) {
    let max = u8::MAX >> (u8::BITS - width);
    for byte in 0..=u8::MAX {
        assert_eq!(decode(byte), byte & max, "width {width}, byte {byte:#04x}");
    }
    assert_eq!(
        FieldValue::<2>::try_new(0b100, "f"),
        Err(FieldOverflow::new("f", 0b100, 0b11))
    );
}

#[test]
fn connection_state_round_trips_every_byte() {
    assert_exhaustive(2, |b| ConnectionState::from_u8(b).to_u8());
}

#[test]
fn ca_enable_round_trips_every_byte() {
    assert_exhaustive(7, |b| CaEnable::from_u8(b).to_u8());
}

#[test]
fn status_query_activation_state_round_trips_every_byte() {
    assert_exhaustive(3, |b| StatusState::from_u8(b).to_u8());
}

#[test]
fn power_manager_activation_state_round_trips_every_byte() {
    assert_exhaustive(4, |b| PowerState::from_u8(b).to_u8());
}
