use std::string::String;

use broadcast_common::clock33::Clock27;
use broadcast_core::stage::Instant;
use buffering_runtime::input_log::Input;
use buffering_runtime::{BufferController, Hint, policy::Policy};

#[test]
fn clock_inputs_are_instants() {
    let _: fn(&mut BufferController, Instant, u32, Option<Clock27>) = BufferController::on_chunk;
    let _: fn(&mut BufferController, Instant, u32, Clock27) = BufferController::on_track_media;
    let _: fn(&mut BufferController, Instant, Option<Clock27>) = BufferController::on_tick;
    let _: fn(&mut BufferController, Instant, Hint) = BufferController::on_hint;
    let _: fn(&mut Policy, u64, Instant) -> u64 = Policy::follow;
    let _: fn(&Input) -> Instant = Input::now;
}

#[test]
fn clock_conversions_have_one_home() {
    let time = include_str!("../../src/time.rs");
    let root = include_str!("../../src/lib.rs");
    assert!(!time.contains("pub fn micros_at"));
    assert!(!time.contains("pub fn duration_between_points"));
    assert!(!root.contains("micros_at,"));
    assert!(!root.contains("duration_between_points,"));
}

#[test]
fn the_breaking_changelog_states_the_clock_conversion_limits() {
    let changelog = include_str!("../../CHANGELOG.md");
    assert!(changelog.contains("u64 microseconds"));
    assert!(changelog.contains("secs,nanos"));
    assert!(changelog.contains("1.8e16"));
    assert!(changelog.contains("Input::now()"));
}

#[test]
fn a_microsecond_log_reading_becomes_an_instant() {
    let input = Input::parse_row("chunk,1500000,188,").expect("a valid row");
    assert_eq!(input.now(), Instant::from_micros(1_500_000));
    let mut row = String::new();
    input.write_row(&mut row).expect("write into a String");
    assert_eq!(row, "chunk,1500000,188,");
}
