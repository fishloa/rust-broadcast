#[global_allocator]
static A: test_alloc::KeyScan = test_alloc::KeyScan::new();

#[test]
fn freed_blocks_holding_the_watched_key_are_counted() {
    let key = [0x5a; test_alloc::KeyScan::KEY_LEN];
    A.watch(&key);
    let boxed = Box::new(key);
    drop(boxed);
    assert!(A.stop() > 0);

    A.watch(&key);
    let clean = Box::new([0u8; test_alloc::KeyScan::KEY_LEN]);
    drop(clean);
    assert_eq!(A.stop(), 0);
}
