//! A serializer refuses a field wider than its bit-field instead of masking it
//! to a different, valid-looking value.

use broadcast_core::Serialize;
use dvb_ci::Error;
use dvb_ci::ci_ext::status_query::ActivationState;
use dvb_ci::ci_ext::status_query::ActivationStatus;
use dvb_ci::ci_plus::cicam_player::{ComponentType, PlayerCapabilitiesReply};
use dvb_ci::length::LengthForm;
use dvb_ci::objects::mmi_display::{SceneControl, SceneDoneMessage, SceneEndMark};

fn refused<T: Serialize<Error = Error>>(object: &T) {
    assert!(
        matches!(object.try_to_bytes(), Err(Error::InvalidObject { .. })),
        "an over-range field must be refused"
    );
}

#[test]
fn an_over_range_scene_tag_is_refused() {
    refused(&SceneEndMark {
        length_form: LengthForm::Minimal,
        decoder_continue_flag: false,
        scene_reveal_flag: false,
        send_scene_done: false,
        scene_tag: 0x10,
        reserved: Default::default(),
    });
    refused(&SceneDoneMessage {
        length_form: LengthForm::Minimal,
        decoder_continue_flag: false,
        scene_reveal_flag: false,
        scene_tag: 0x10,
        reserved: Default::default(),
    });
    refused(&SceneControl {
        length_form: LengthForm::Minimal,
        decoder_continue_flag: false,
        scene_reveal_flag: false,
        scene_tag: 0x10,
        reserved: Default::default(),
    });
}

#[test]
fn an_over_range_stream_content_is_refused() {
    refused(&PlayerCapabilitiesReply {
        length_form: LengthForm::Minimal,
        component_types: vec![ComponentType {
            stream_content: 0x10,
            component_type: 0,
            reserved: Default::default(),
        }],
    });
}

#[test]
fn an_over_range_activation_status_reserved_is_refused() {
    refused(&ActivationStatus {
        event_activated: false,
        activation_state: ActivationState::On,
        reserved: 0x10,
    });
}
