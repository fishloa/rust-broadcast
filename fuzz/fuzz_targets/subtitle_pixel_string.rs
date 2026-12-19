#![no_main]

use dvb_subtitle::{PixelDataSubBlock, PixelDepth, PixelRun, code_string_data_type};
use libfuzzer_sys::fuzz_target;

/// Bytes per record: pixel_code(1) + run_length(1, 1..=255), with the depth
/// cycled by record index so one input exercises all three depths.
const RECORD: usize = 2;
/// The largest run length a record can carry.
const MAX_RUN: u8 = 255;
/// Runs decoded per code string are bounded by the input length; the decoder
/// always terminates at the end-of-string signal the encoder writes.
const DEPTHS: [PixelDepth; 3] = [PixelDepth::Two, PixelDepth::Four, PixelDepth::Eight];

fn max_code(depth: PixelDepth) -> u8 {
    match depth {
        PixelDepth::Two => 0b11,
        PixelDepth::Four => 0b1111,
        _ => u8::MAX,
    }
}

/// Encode `runs` at `depth`, decode the bytes back and compare the pixel
/// sequence (adjacent runs of the same code merged, since a long run is split
/// across forms of the same code by the encoder, Tables 22-26).
fn check(depth: PixelDepth, runs: &[PixelRun]) {
    let bytes = match dvb_subtitle::encode_code_string(depth, runs) {
        Ok(bytes) => bytes,
        Err(_) => return,
    };
    let block = PixelDataSubBlock::new(code_string_data_type(depth), &bytes)
        .expect("an encoded code string is a valid sub-block");
    assert_eq!(block.depth(), Some(depth));
    let decoded: Vec<PixelRun> = block.runs().expect("a code string has runs").collect();
    let mut expected: Vec<PixelRun> = Vec::new();
    for run in runs {
        if run.run_length == 0 {
            continue;
        }
        match expected.last_mut() {
            Some(last) if last.pixel_code == run.pixel_code => {
                last.run_length += run.run_length;
            }
            _ => expected.push(*run),
        }
    }
    let mut got: Vec<PixelRun> = Vec::new();
    for run in decoded {
        match got.last_mut() {
            Some(last) if last.pixel_code == run.pixel_code => {
                last.run_length += run.run_length;
            }
            _ => got.push(run),
        }
    }
    assert_eq!(got, expected, "encode/decode round-trip at {depth:?}");
    assert_eq!(
        block.runs().expect("code string").reserved_runs(),
        0,
        "the encoder never emits a reserved run"
    );
}

fuzz_target!(|data: &[u8]| {
    if data.len() > test_fixtures::fuzz::INPUT_CAP_256K {
        return;
    }
    // Each record gives a code (masked to the depth) and a run length 1..=255.
    for (index, chunk) in data.chunks(RECORD).enumerate() {
        let depth = DEPTHS[index % DEPTHS.len()];
        let code = chunk[0] & max_code(depth);
        let len = u32::from(if chunk.len() > 1 { chunk[1] } else { 1 });
        let run = PixelRun {
            pixel_code: code,
            run_length: len,
        };
        // Single-run strings and two-run strings exercise both the short
        // forms and the run-length forms; a run of 0 is skipped by the encoder.
        check(depth, &[run]);
        check(
            depth,
            &[
                run,
                PixelRun {
                    pixel_code: (code.wrapping_add(1)) & max_code(depth),
                    run_length: u32::from(MAX_RUN / 2),
                },
                run,
            ],
        );
    }
    // The all-depths sweep over a fixed run set: every code at every depth.
    for depth in DEPTHS {
        let mut runs = Vec::new();
        for code in 0..=max_code(depth) {
            runs.push(PixelRun {
                pixel_code: code,
                run_length: 1,
            });
            runs.push(PixelRun {
                pixel_code: code,
                run_length: 2,
            });
        }
        check(depth, &runs);
    }
});
