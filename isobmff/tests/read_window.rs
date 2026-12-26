//! `read_up_to` grows with the bytes a source delivers, and `WindowReader`
//! answers a reader's many small seeks and reads with few calls on the source.

use std::cell::RefCell;
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::num::NonZeroUsize;
use std::rc::Rc;

use isobmff::driver::{WindowReader, read_up_to};

#[global_allocator]
static ALLOC: test_alloc::ThreadCounting = test_alloc::ThreadCounting::new();

const HOSTILE_LEN: usize = 1 << 40;
const DELIVERED: usize = 10;
const ALLOCATED_CEILING: usize = 1 << 20;
const WINDOW: usize = 4096;
const FILE_LEN: usize = 100 * WINDOW + 17;
const SAMPLE: usize = 137;

fn window(bytes: usize) -> NonZeroUsize {
    NonZeroUsize::new(bytes).expect("window")
}

type SharedBytes = Rc<RefCell<Vec<u8>>>;

fn pattern(len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| u8::try_from(i % 251).expect("byte"))
        .collect()
}

#[derive(Default)]
struct Calls {
    reads: usize,
    seeks: usize,
    bytes: usize,
}

struct Counting {
    data: Rc<RefCell<Vec<u8>>>,
    pos: u64,
    calls: Rc<RefCell<Calls>>,
}

impl Counting {
    fn new(data: Vec<u8>) -> (Self, SharedBytes, Rc<RefCell<Calls>>) {
        let data = Rc::new(RefCell::new(data));
        let calls = Rc::new(RefCell::new(Calls::default()));
        (
            Self {
                data: Rc::clone(&data),
                pos: 0,
                calls: Rc::clone(&calls),
            },
            data,
            calls,
        )
    }
}

impl Read for Counting {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let data = self.data.borrow();
        let at = usize::try_from(self.pos).expect("pos").min(data.len());
        let take = out.len().min(data.len() - at);
        out[..take].copy_from_slice(&data[at..at + take]);
        self.pos += u64::try_from(take).expect("take");
        let mut calls = self.calls.borrow_mut();
        calls.reads += 1;
        calls.bytes += take;
        Ok(take)
    }
}

impl Seek for Counting {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        self.calls.borrow_mut().seeks += 1;
        let len = u64::try_from(self.data.borrow().len()).expect("len");
        self.pos = match to {
            SeekFrom::Start(at) => at,
            SeekFrom::Current(d) => self.pos.checked_add_signed(d).expect("pos"),
            SeekFrom::End(d) => len.checked_add_signed(d).expect("end"),
        };
        Ok(self.pos)
    }
}

#[test]
fn a_hostile_length_costs_what_arrived() {
    let mut source = Cursor::new(vec![7u8; DELIVERED]);
    let mut out = Vec::new();
    let (read, snapshot) =
        test_alloc::ThreadCounting::measure(|| read_up_to(&mut source, &mut out, HOSTILE_LEN));
    assert_eq!(read.expect("read"), DELIVERED);
    assert_eq!(out, vec![7u8; DELIVERED]);
    assert!(
        snapshot.bytes < ALLOCATED_CEILING,
        "{} bytes requested for {DELIVERED} delivered",
        snapshot.bytes
    );
}

#[test]
fn a_long_source_is_read_in_bounded_steps_up_to_the_length() {
    let mut source = Cursor::new(pattern(5 * isobmff::driver::DISCARD_CHUNK_BYTES));
    let mut out = Vec::new();
    let want = 3 * isobmff::driver::DISCARD_CHUNK_BYTES + 5;
    assert_eq!(read_up_to(&mut source, &mut out, want).expect("read"), want);
    assert_eq!(out, pattern(want));
}

#[test]
fn a_failed_read_leaves_what_was_appended_before_it() {
    struct Fails(bool);
    impl Read for Fails {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            if self.0 {
                return Err(std::io::Error::other("boom"));
            }
            self.0 = true;
            out[..3].copy_from_slice(&[1, 2, 3]);
            Ok(3)
        }
    }
    let mut out = vec![9u8];
    assert!(read_up_to(&mut Fails(false), &mut out, 100).is_err());
    assert_eq!(out, [9, 1, 2, 3]);
}

#[test]
fn sequential_small_reads_cost_one_read_per_window() {
    let (source, _, calls) = Counting::new(pattern(FILE_LEN));
    let mut file = WindowReader::new(source, window(WINDOW));
    let mut got = Vec::new();
    let mut chunk = [0u8; SAMPLE];
    loop {
        let n = file.read(&mut chunk).expect("read");
        if n == 0 {
            break;
        }
        got.extend_from_slice(&chunk[..n]);
    }
    assert_eq!(got, pattern(FILE_LEN));
    let calls = calls.borrow();
    let windows = FILE_LEN.div_ceil(WINDOW);
    assert_eq!(calls.reads, windows + 1, "one fill per window and the end");
    assert!(calls.seeks <= 1, "{} seeks", calls.seeks);
}

#[test]
fn seeks_inside_the_window_touch_the_source_not_at_all() {
    let (source, _, calls) = Counting::new(pattern(FILE_LEN));
    let mut file = WindowReader::new(source, window(WINDOW));
    let mut chunk = [0u8; SAMPLE];
    file.seek(SeekFrom::Start(1000)).expect("seek");
    file.read_exact(&mut chunk).expect("read");
    let before = (calls.borrow().reads, calls.borrow().seeks);
    for at in [1100u64, 1010, 3000, 1000, 4000] {
        file.seek(SeekFrom::Start(at)).expect("seek");
        file.read_exact(&mut chunk).expect("read");
        assert_eq!(chunk.to_vec(), pattern(FILE_LEN)[at as usize..][..SAMPLE]);
    }
    assert_eq!((calls.borrow().reads, calls.borrow().seeks), before);
}

#[test]
fn a_backward_seek_outside_the_window_refills_it() {
    let (source, _, _) = Counting::new(pattern(FILE_LEN));
    let mut file = WindowReader::new(source, window(WINDOW));
    let mut chunk = [0u8; SAMPLE];
    file.seek(SeekFrom::Start(50_000)).expect("seek");
    file.read_exact(&mut chunk).expect("read");
    file.seek(SeekFrom::Start(10)).expect("seek");
    file.read_exact(&mut chunk).expect("read");
    assert_eq!(chunk.to_vec(), pattern(FILE_LEN)[10..][..SAMPLE]);
    file.seek(SeekFrom::Current(-5)).expect("seek");
    file.read_exact(&mut chunk).expect("read");
    assert_eq!(
        chunk.to_vec(),
        pattern(FILE_LEN)[10 + SAMPLE - 5..][..SAMPLE]
    );
}

#[test]
fn a_read_larger_than_the_window_goes_to_the_source_whole() {
    let (source, _, calls) = Counting::new(pattern(FILE_LEN));
    let mut file = WindowReader::new(source, window(WINDOW));
    let mut big = vec![0u8; 10 * WINDOW];
    file.seek(SeekFrom::Start(333)).expect("seek");
    file.read_exact(&mut big).expect("read");
    assert_eq!(big, pattern(FILE_LEN)[333..][..10 * WINDOW]);
    assert_eq!(calls.borrow().reads, 1);
}

#[test]
fn the_end_of_the_file_reads_as_zero_bytes_and_a_seek_past_it_is_allowed() {
    let (source, _, _) = Counting::new(pattern(FILE_LEN));
    let mut file = WindowReader::new(source, window(WINDOW));
    let mut chunk = [0u8; SAMPLE];
    assert_eq!(file.seek(SeekFrom::End(0)).expect("seek"), FILE_LEN as u64);
    assert_eq!(file.read(&mut chunk).expect("read"), 0);
    file.seek(SeekFrom::End(-4)).expect("seek");
    assert_eq!(file.read(&mut chunk).expect("read"), 4);
    assert_eq!(file.read(&mut chunk).expect("read"), 0);
    file.seek(SeekFrom::Start(FILE_LEN as u64 + 1000))
        .expect("seek");
    assert_eq!(file.read(&mut chunk).expect("read"), 0);
}

#[test]
fn a_file_that_grows_is_read_to_its_new_end() {
    let (source, data, _) = Counting::new(pattern(100));
    let mut file = WindowReader::new(source, window(WINDOW));
    let mut all = Vec::new();
    file.read_to_end(&mut all).expect("read");
    assert_eq!(all.len(), 100);
    data.borrow_mut().extend_from_slice(&[0xEE; 50]);
    let mut more = Vec::new();
    file.read_to_end(&mut more).expect("read");
    assert_eq!(more, vec![0xEE; 50]);
}

#[test]
fn a_negative_position_is_an_error() {
    let (source, _, _) = Counting::new(pattern(10));
    let mut file = WindowReader::new(source, window(WINDOW));
    assert!(file.seek(SeekFrom::Current(-1)).is_err());
    assert_eq!(file.stream_position().expect("pos"), 0);
}

#[test]
fn any_mix_of_seeks_and_reads_agrees_with_the_plain_source() {
    let data = pattern(FILE_LEN);
    let mut plain = Cursor::new(data.clone());
    let (source, _, _) = Counting::new(data);
    let mut file = WindowReader::new(source, window(WINDOW));
    let mut state = 0x2545_F491_4F6C_DD1D_u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for _ in 0..5000 {
        let r = next();
        let to = match r % 3 {
            0 => SeekFrom::Start(next() % (FILE_LEN as u64 + 50)),
            1 => SeekFrom::Current(i64::try_from(next() % 9000).expect("d") - 4500),
            _ => SeekFrom::End(-i64::try_from(next() % 9000).expect("d")),
        };
        let a = plain.seek(to);
        let b = file.seek(to);
        assert_eq!(a.is_ok(), b.is_ok(), "{to:?}");
        if let (Ok(a), Ok(b)) = (a, b) {
            assert_eq!(a, b);
        }
        let len = usize::try_from(next() % 3 * WINDOW as u64 / 2 + next() % 300).expect("len");
        let mut x = vec![0u8; len];
        let mut y = vec![0u8; len];
        let nx = plain.read(&mut x).expect("plain");
        let ny = file.read(&mut y).expect("window");
        let n = nx.min(ny);
        assert_eq!(x[..n], y[..n]);
        if nx != ny {
            plain
                .seek(SeekFrom::Current(
                    i64::try_from(n).expect("n") - i64::try_from(nx).expect("n"),
                ))
                .expect("fix");
            file.seek(SeekFrom::Current(
                i64::try_from(n).expect("n") - i64::try_from(ny).expect("n"),
            ))
            .expect("fix");
        }
    }
}
