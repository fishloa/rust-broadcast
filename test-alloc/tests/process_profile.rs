#[global_allocator]
static A: test_alloc::ProcessProfile = test_alloc::ProcessProfile::new();

#[test]
fn measure_reports_count_bytes_and_peak_together() {
    let (sample, held) = A.measure(|| {
        let mut kept = Vec::with_capacity(8);
        let _alloc = vec![0u8; 4096];
        kept.push(1u8);
        kept
    });
    assert!(sample.allocs >= 2, "counted allocations: {:?}", sample);
    assert!(sample.bytes >= 4104, "counted bytes: {:?}", sample);
    assert!(sample.peak >= 4096, "peak live bytes: {:?}", sample);
    assert_eq!(held.len(), 1);
}
