use std::sync::Mutex;

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

#[global_allocator]
static A: test_alloc::ProcessProfile = test_alloc::ProcessProfile::new();

#[test]
fn measure_reports_count_bytes_and_peak_together() {
    let _guard = serial();
    let (sample, held) = A.measure(|| {
        let mut kept = Vec::with_capacity(8);
        let _alloc = vec![0u8; 4096];
        kept.push(1u8);
        kept
    });
    assert!(sample.allocs >= 2, "counted allocations: {:?}", sample);
    assert!(sample.bytes >= 4104, "counted bytes: {:?}", sample);
    assert!(sample.peak >= 3000, "peak live bytes: {:?}", sample);
    assert_eq!(held.len(), 1);
}

#[test]
fn realloc_peak_counts_the_live_size_not_old_plus_new() {
    let _guard = serial();
    let mut buffer = Vec::with_capacity(4096);
    buffer.push(1u8);
    let (sample, _) = A.measure(|| {
        buffer.reserve_exact(8192 - buffer.len());
        std::hint::black_box(&buffer);
    });
    assert!(
        sample.peak >= 4096,
        "peak covers the grown buffer: {:?}",
        sample
    );
    assert!(sample.peak < 8192, "peak is not old + new: {:?}", sample);
    assert!(
        sample.bytes >= 8192,
        "bytes count the full new size: {:?}",
        sample
    );
}

#[test]
fn arming_resets_counters_before_a_counted_pass() {
    let _guard = serial();
    A.set_armed(false);
    let held = vec![0u8; 4096];
    A.set_armed(true);
    assert!(A.live() < 4096, "arming resets the live baseline");
    let (sample, len) = A.measure(|| {
        let mut counted = Vec::with_capacity(128);
        counted.extend_from_slice(&[0u8; 128]);
        std::hint::black_box(counted.len())
    });
    assert!(
        sample.allocs >= 1,
        "counted pass still counts: {:?}",
        sample
    );
    assert_eq!(len, 128);
    std::hint::black_box(held);
}
