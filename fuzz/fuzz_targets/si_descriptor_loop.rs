#![no_main]

use libfuzzer_sys::fuzz_target;

use broadcast_core::Serialize;
use dvb_si::descriptors::AnyDescriptor;
use dvb_si::descriptors::DescriptorRegistry;
use dvb_si::descriptors::atsc_caption_service::AtscCaptionServiceDescriptor;
use dvb_si::descriptors::data_broadcast::DataBroadcastDescriptor;
use dvb_si::descriptors::data_broadcast_id::DataBroadcastIdDescriptor;
use dvb_si::descriptors::fmx_buffer_size::FmxBufferSizeDescriptor;
use dvb_si::descriptors::mpeg4_audio_extension::{AudioConfig, Mpeg4AudioExtensionDescriptor};
use dvb_si::descriptors::muxcode::{MuxCodeTable, MuxcodeDescriptor};

/// The typed reading of a descriptor's content writes the same bytes.
fn rewrite_typed_content(d: &AnyDescriptor<'_>) {
    let mut storage = Vec::new();
    let (parsed, typed) = match d {
        AnyDescriptor::Linkage(link) => {
            let mut typed = link.clone();
            typed.linkage_data = link.typed_data();
            (link.try_to_bytes(), typed.try_to_bytes())
        }
        AnyDescriptor::DataBroadcast(d) => {
            let typed = DataBroadcastDescriptor::with_selector(
                d.data_broadcast_id,
                d.component_tag,
                &d.typed_selector(),
                d.language_code,
                d.text,
                &mut storage,
            );
            (d.try_to_bytes(), typed.and_then(|t| t.try_to_bytes()))
        }
        AnyDescriptor::DataBroadcastId(d) => {
            let typed = DataBroadcastIdDescriptor::with_selector(
                d.data_broadcast_id,
                &d.typed_selector(),
                &mut storage,
            );
            (d.try_to_bytes(), typed.and_then(|t| t.try_to_bytes()))
        }
        AnyDescriptor::Muxcode(d) => {
            let MuxCodeTable::Entries(entries) = d.typed_entries() else {
                return;
            };
            let typed = MuxcodeDescriptor::with_entries(&entries, &mut storage);
            (d.try_to_bytes(), typed.and_then(|t| t.try_to_bytes()))
        }
        AnyDescriptor::FmxBufferSize(d) => {
            let sizes = d.typed_buffers().expect("the parser checks the lengths");
            let typed = FmxBufferSizeDescriptor::with_buffers(&sizes, &mut storage);
            (d.try_to_bytes(), typed.and_then(|t| t.try_to_bytes()))
        }
        AnyDescriptor::Mpeg4AudioExtension(d) => {
            let AudioConfig::Typed(asc) = d.typed_audio_specific_config() else {
                return;
            };
            let typed = Mpeg4AudioExtensionDescriptor::with_audio_specific_config(
                d.audio_profile_level_indications.clone(),
                &asc,
            )
            .map(|mut t| {
                t.reserved = d.reserved;
                t.trailing = d.trailing.clone();
                t
            });
            (d.try_to_bytes(), typed.and_then(|t| t.try_to_bytes()))
        }
        _ => return,
    };
    assert_eq!(
        typed.expect("typed descriptor"),
        parsed.expect("parsed descriptor")
    );
}

fuzz_target!(|data: &[u8]| {
    for item in dvb_si::descriptors::parse_loop(data).flatten() {
        rewrite_typed_content(&item);
    }

    let mut registry = DescriptorRegistry::new();
    registry.with_atsc_caption_service();
    for (base, registered) in dvb_si::descriptors::parse_loop(data).zip(registry.parse_loop(data)) {
        let (Ok(base_desc), Ok(registered_desc)) = (base, registered) else {
            continue;
        };
        let AnyDescriptor::Other { tag, value } = registered_desc else {
            continue;
        };
        if tag != dvb_si::descriptors::atsc_caption_service::TAG {
            continue;
        }
        let Some(descriptor) = value.downcast_ref::<AtscCaptionServiceDescriptor>() else {
            continue;
        };
        let AnyDescriptor::Unknown { body, .. } = base_desc else {
            continue;
        };
        let mut original = vec![
            dvb_si::descriptors::atsc_caption_service::TAG,
            body.len() as u8,
        ];
        original.extend_from_slice(body);

        let mut out = vec![0u8; descriptor.serialized_len()];
        let written = descriptor.serialize_into(&mut out).expect("serialize");
        assert_eq!(&out[..written], original.as_slice());
    }
});
