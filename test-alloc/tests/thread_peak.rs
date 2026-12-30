use std::sync::mpsc;
use std::thread;

#[global_allocator]
static A: test_alloc::ThreadPeak = test_alloc::ThreadPeak::new();

const HELD: usize = 8 << 20;

#[test]
fn peak_during_reports_this_threads_high_water_above_entry() {
    let (peak, ()) = test_alloc::ThreadPeak::peak_during(|| drop(vec![0u8; HELD]));
    assert!((HELD..HELD + (1 << 20)).contains(&peak), "peak {peak}");
    let (after, ()) = test_alloc::ThreadPeak::peak_during(|| ());
    assert!(after < 1 << 16, "nothing held: {after}");
}

#[test]
fn another_threads_allocations_stay_out_of_the_window() {
    let (go, wait) = mpsc::channel::<()>();
    let (done, finished) = mpsc::channel::<()>();
    let (release, released) = mpsc::channel::<()>();
    let noisy = thread::spawn(move || {
        wait.recv().expect("start");
        let held = vec![1u8; 16 * HELD];
        done.send(()).expect("done");
        released.recv().expect("release");
        drop(held);
    });
    let (peak, ()) = test_alloc::ThreadPeak::peak_during(|| {
        go.send(()).expect("go");
        finished.recv().expect("finished");
        std::hint::black_box(vec![0u8; 64]);
    });
    release.send(()).expect("release");
    noisy.join().expect("noisy thread");
    assert!(peak < 1 << 16, "a sibling thread's bytes counted: {peak}");
}

#[test]
fn growing_a_vec_counts_the_new_block_beside_the_old() {
    let (peak, ()) = test_alloc::ThreadPeak::peak_during(|| {
        let mut v = vec![0u8; HELD];
        v.reserve_exact(HELD);
        drop(v);
    });
    assert!(peak >= 2 * HELD, "peak {peak}");
    assert!(peak < 4 * HELD, "peak {peak}");
}
