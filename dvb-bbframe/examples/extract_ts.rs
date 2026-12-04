//! Build one Normal-Mode BBFrame carrying two TS packets and recover them with
//! the per-PLP `BbframePump`.
//!
//! Run with: `cargo run -p dvb-bbframe --example extract_ts`

use dvb_bbframe::header::{BBHEADER_LEN, Bbheader, Matype, Mode, TsGs};
use dvb_bbframe::packet::{NM_UP_SIZE, TS_SYNC_BYTE};
use dvb_bbframe::pump::BbframePump;

/// Bits in one 188-byte user packet.
const UP_BITS: u16 = 8 * NM_UP_SIZE as u16;
/// User packets in the frame this program builds.
const UP_COUNT: u16 = 2;
/// PLP the frame belongs to.
const PLP_ID: u8 = 0;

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
        upl: UP_BITS,
        sync: TS_SYNC_BYTE,
        dfl: UP_BITS * UP_COUNT,
        syncd: 0,
        mode: Mode::Normal,
        issy_in_header: None,
    };

    let mut frame = header.serialize()?.to_vec();
    for _ in 0..UP_COUNT {
        frame.extend_from_slice(&[0u8; NM_UP_SIZE]);
    }
    assert_eq!(
        frame.len(),
        BBHEADER_LEN + usize::from(UP_COUNT) * NM_UP_SIZE
    );

    let mut pump = BbframePump::new();
    let recovered = pump.feed(PLP_ID, &frame).len();
    println!("inner TS packets recovered: {recovered}");
    println!("pump stats: {:?}", pump.stats());
    Ok(())
}
