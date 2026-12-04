//! Serialise a BBHEADER, parse it back and derive the user-packet stride.
//!
//! Run with: `cargo run -p dvb-bbframe --example build_bbheader`

use dvb_bbframe::header::{BBHEADER_LEN, Bbheader, Matype, Mode, TsGs};
use dvb_bbframe::packet::{TS_SYNC_BYTE, nm_stride_bytes};

/// Bits in one 188-byte user packet.
const UPL_BITS: u16 = 1504;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let header = Bbheader {
        matype: Matype {
            ts_gs: TsGs::Ts,
            sis: true,
            ccm: true,
            issyi: false,
            npd: false,
            ext: 0,
            isi: 0,
        },
        upl: UPL_BITS,
        sync: TS_SYNC_BYTE,
        dfl: UPL_BITS,
        syncd: 0,
        mode: Mode::Normal,
        issy_in_header: None,
    };

    let bytes = header.serialize()?;
    assert_eq!(bytes.len(), BBHEADER_LEN);
    println!("BBHEADER: {bytes:02X?}");

    let parsed = Bbheader::parse(&bytes)?;
    assert_eq!(parsed, header);
    println!(
        "round trip OK, stride = {:?} bytes",
        nm_stride_bytes(&parsed)
    );
    Ok(())
}
