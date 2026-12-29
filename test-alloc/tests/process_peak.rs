#[global_allocator]
static A: test_alloc::ProcessPeak = test_alloc::ProcessPeak::new();

#[test]
fn peak_during_reports_the_high_water_above_entry() {
    const HELD: usize = 8 << 20;
    let (peak, ()) = A.peak_during(|| drop(vec![0u8; HELD]));
    assert!(peak >= HELD, "peak {peak}");
    assert!(peak < HELD + (1 << 20), "peak {peak}");
    let (after, ()) = A.peak_during(|| ());
    assert!(after < 1 << 16, "nothing held: {after}");
}

#[test]
fn size_classes_count_live_bytes_and_blocks_per_power_of_two() {
    let held = std::hint::black_box(vec![0u8; 100]);
    let class_of = |upper: usize| -> (usize, usize) {
        A.size_classes()
            .into_iter()
            .find(|(bound, _, _)| *bound == upper)
            .map_or((0, 0), |(_, bytes, blocks)| (bytes, blocks))
    };
    drop(held);
    A.arm_sizes();
    let (bytes0, blocks0) = class_of(128);
    let held = std::hint::black_box(vec![0u8; 100]);
    let (bytes1, blocks1) = class_of(128);
    assert!(
        bytes1 >= bytes0 + 100 && blocks1 > blocks0,
        "a 100-byte block is not in class 128: {bytes0}/{blocks0} -> {bytes1}/{blocks1}"
    );
    let grow = Vec::<u8>::with_capacity(100);
    let grow = std::hint::black_box(grow);
    let (bytes2, blocks2) = class_of(128);
    assert!(
        bytes2 >= bytes1 + 100 && blocks2 > blocks1,
        "a 100-byte capacity is not in class 128: {bytes1}/{blocks1} -> {bytes2}/{blocks2}"
    );
    drop(held);
    drop(grow);
    let (bytes3, blocks3) = class_of(128);
    assert!(
        bytes3 <= bytes0 && blocks3 <= blocks0,
        "freed blocks stay counted: {bytes0}/{blocks0} -> {bytes3}/{blocks3}"
    );
}

#[test]
fn a_free_of_a_block_allocated_before_arming_cannot_wrap_the_size_counters() {
    A.disarm_sizes();
    let held = std::hint::black_box(vec![0u8; 100_000]);
    A.arm_sizes();
    drop(held);
    let class: usize = A
        .size_classes()
        .iter()
        .filter(|(bound, _, _)| *bound == 131_072)
        .map(|(_, b, _)| *b)
        .sum();
    assert!(class < 1_000_000, "size counters wrapped: {class}");
    A.disarm_sizes();
}
