//! Read an AAC `AudioSpecificConfig` (the decoder configuration an `esds`
//! box or a DASH/HLS manifest carries), round-trip it, and derive the RFC 6381
//! codec string and the ADTS header for the same stream.
//!
//! The two configurations are the common shapes: plain AAC-LC, and HE-AAC
//! signalled explicitly (SBR object type with an AAC-LC core), as ISO/IEC
//! 14496-3 §1.6.2.1 lays them out.
//!
//! Run with: `cargo run -p broadcast-bitstream --example aac_config`

use broadcast_bitstream::aac_asc::{AudioSpecificConfig, HeAacSignaling, parse_adts_header};
use broadcast_core::{Parse, Serialize};

const AAC_LC_48K_STEREO: [u8; 2] = [0x11, 0x90];
const HE_AAC_24K_CORE_STEREO: [u8; 4] = [0x2B, 0x11, 0x88, 0x00];
const RAW_BLOCK_LEN: u16 = 300;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    for bytes in [&AAC_LC_48K_STEREO[..], &HE_AAC_24K_CORE_STEREO[..]] {
        let config = AudioSpecificConfig::parse(bytes)?;
        println!("config {bytes:02X?}:");
        println!(
            "  audioObjectType {}, {:?} Hz, channelConfiguration {}",
            config.audio_object_type().raw(),
            config.effective_sampling_frequency(),
            config.channel_configuration()
        );
        let signaling: HeAacSignaling = config.heaac_signaling();
        println!(
            "  SBR {}, PS {}, effective object type {}, {:?} samples per frame",
            signaling.sbr_present(),
            signaling.ps_present(),
            signaling.effective_aot(),
            config.samples_per_frame()
        );
        println!("  codec string: {}", config.rfc6381());
        assert_eq!(config.try_to_bytes()?, bytes);

        let adts = config.to_adts_header(RAW_BLOCK_LEN)?;
        let header = parse_adts_header(&adts)?;
        println!(
            "  ADTS header {adts:02X?}: profile {}, frame_length {}",
            header.profile(),
            header.frame_length()
        );
    }
    Ok(())
}
