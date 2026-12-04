//! Decode private descriptors with a [`DescriptorRegistry`]: a built-in
//! regional one (NorDig logical channel numbers) and a type of your own,
//! each only inside the `private_data_specifier` scope that defines it.
//!
//! Run with: `cargo run -p dvb-si --example private_descriptor`
//!
//! Private tags (0x80 to 0xFE) mean nothing without the
//! `private_data_specifier_descriptor` in front of them, so a loop walked
//! without a registry yields them as [`AnyDescriptor::Unknown`]. A registry
//! opts in per specifier; the decoded value comes back as
//! [`AnyDescriptor::Other`] and is recovered with `downcast_ref`.

use broadcast_core::Parse;
use dvb_si::descriptors::nordig::NordigLogicalChannelV1;
use dvb_si::descriptors::{AnyDescriptor, DescriptorLoop, DescriptorRegistry};
use dvb_si::traits::DescriptorDef;

const OPERATOR_PDS: u32 = 0x0000_FFAA;
const OPERATOR_TAG: u8 = 0xA7;
const HEADER_LEN: usize = 2;

#[derive(Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
struct OperatorRegion {
    region_id: u16,
}

impl<'a> Parse<'a> for OperatorRegion {
    type Error = dvb_si::Error;

    fn parse(bytes: &'a [u8]) -> dvb_si::Result<Self> {
        match bytes.get(HEADER_LEN..) {
            Some(&[high, low]) => Ok(Self {
                region_id: u16::from_be_bytes([high, low]),
            }),
            _ => Err(dvb_si::Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    HEADER_LEN + 2,
                    bytes.len(),
                    "operator region descriptor",
                ),
            )),
        }
    }
}

impl DescriptorDef<'_> for OperatorRegion {
    const TAG: u8 = OPERATOR_TAG;
    const NAME: &'static str = "OPERATOR_REGION";
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let bytes = [
        0x5F, 0x04, 0x00, 0x00, 0x00, 0x29, // PDS NorDig
        0x83, 0x04, 0x00, 0x01, 0xC0, 0x05, // LCD v1: service 1, visible, LCN 5
        0x5F, 0x04, 0x00, 0x00, 0xFF, 0xAA, // PDS of a private operator
        0xA7, 0x02, 0x01, 0x2C, // operator region 300
    ];
    let descriptors = DescriptorLoop::new(&bytes);

    println!("without a registry:");
    for item in descriptors.iter() {
        println!("  {:?}", item?);
    }

    let mut registry = DescriptorRegistry::new();
    registry
        .with_nordig_lcn()
        .register_for_pds::<OperatorRegion>(OPERATOR_PDS);

    println!("\nwith a registry:");
    for item in descriptors.iter_with(&registry) {
        match item? {
            AnyDescriptor::Other { tag, value } => {
                if let Some(lcd) = value.downcast_ref::<NordigLogicalChannelV1>() {
                    for entry in &lcd.entries {
                        println!(
                            "  tag {tag:#04X}: service {} has LCN {}",
                            entry.service_id, entry.logical_channel_number
                        );
                    }
                } else if let Some(region) = value.downcast_ref::<OperatorRegion>() {
                    println!("  tag {tag:#04X}: operator region {}", region.region_id);
                }
            }
            other => println!("  {other:?}"),
        }
    }
    Ok(())
}
