//! Split a TCP byte stream into SimulCrypt messages with `frame_len`, feeding
//! it in awkward pieces the way a socket would.
//!
//! Run: `cargo run -p dvb-simulcrypt --example frame_stream`

use broadcast_core::traits::Serialize;
use dvb_simulcrypt::{
    EcmgScsMessageType, EcmgScsParameterType, Interface, MessageType, Parameter, ParameterType,
    SimulcryptMessage,
};

const CHUNK: usize = 7;

fn wire(
    message_type: EcmgScsMessageType,
    channel: &[u8; 2],
) -> Result<Vec<u8>, dvb_simulcrypt::Error> {
    let msg = SimulcryptMessage::new(
        Interface::EcmgScs.protocol_version(),
        MessageType::EcmgScs(message_type),
        vec![Parameter::new(
            ParameterType::EcmgScs(EcmgScsParameterType::EcmChannelId),
            channel,
        )],
    );
    let mut bytes = vec![0u8; msg.serialized_len()];
    msg.serialize_into(&mut bytes)?;
    Ok(bytes)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut stream = wire(EcmgScsMessageType::ChannelTest, &[0x00, 0x2A])?;
    stream.extend_from_slice(&wire(EcmgScsMessageType::ChannelStatus, &[0x00, 0x2A])?);

    let mut buffer: Vec<u8> = Vec::new();
    for piece in stream.chunks(CHUNK) {
        buffer.extend_from_slice(piece);
        while let Some(frame) = SimulcryptMessage::frame_len(&buffer) {
            if frame > buffer.len() {
                break;
            }
            let msg = SimulcryptMessage::parse_on(Interface::EcmgScs, &buffer[..frame])?;
            println!(
                "{} ({} parameter(s))",
                msg.message_type,
                msg.parameters.len()
            );
            buffer.drain(..frame);
        }
    }
    println!("{} byte(s) left over", buffer.len());
    Ok(())
}
