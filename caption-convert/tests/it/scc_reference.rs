//! Real Scenarist SCC files drive the CEA-608 -> cue path: libcaption's
//! `tos.scc` (MIT) and pycaption's `example.scc` (Apache-2.0), see
//! `fixtures/captions/PROVENANCE.md`. Expected caption text is decoded by hand
//! from the SCC byte pairs (odd parity stripped, control pairs skipped) and
//! stored as literals below; cue timing is pinned from the EOC pairs.
#![cfg(feature = "cc-data")]

use caption_convert::Cea608ToWebVtt;
use cc_data::decode::Cea608Channel;

const PTS_PER_FRAME: u64 = 3003; // 90 kHz / (30000/1001) fps
const FPS_NOMINAL: u64 = 30;
const PARITY_MASK: u8 = 0x7F;
const CC_DATA_PREFIX: [u8; 3] = [0xC1, 0xFF, 0xFC]; // em, process, count=1; marker; valid field-1
const CC_DATA_MARKER: u8 = 0xFF;

struct SccPair {
    pts: u64,
    b1: u8,
    b2: u8,
}

fn parse_scc(text: &str) -> Vec<SccPair> {
    let mut out = Vec::new();
    for line in text.lines().skip(1) {
        let Some((tc, words)) = line.split_once('\t') else {
            continue;
        };
        let f: Vec<u64> = tc
            .split([':', ';'])
            .map(|p| p.parse().expect("timecode field"))
            .collect();
        let frames = ((f[0] * 60 + f[1]) * 60 + f[2]) * FPS_NOMINAL + f[3];
        for (i, w) in words.split_whitespace().enumerate() {
            let v = u16::from_str_radix(w, 16).expect("hex word");
            out.push(SccPair {
                pts: (frames + i as u64) * PTS_PER_FRAME,
                b1: (v >> 8) as u8,
                b2: (v & 0xFF) as u8,
            });
        }
    }
    out
}

/// Expected caption text, decoded by hand from the SCC byte pairs: strip odd
/// parity, skip control pairs (PACs reset the 32-column screen position), and
/// collect ASCII alphanumerics between EOC pairs. Source: the fixture bytes,
/// not this crate's output.
const TOS_EXPECTED: &[&str] = &[
    "YoureajerkThom",
    "LookC",
    "youhaveyourroboticsandIj",
    "Whydontyoujustadmitthatyo",
    "Imnotfreakedoutbyits",
    "alrightFine",
    "IthatImbeingchased",
    "by",
    "FourtyyearslaterWhateverThomWeredone",
    "R",
    "Thisisprettyfreaky",
    "Shouldntyoubedownthere",
    "I",
    "Itsnotmyfaultyouknow",
    "Areyouready",
    "Ofco",
    "HowsitlookingBarley",
    "We",
    "Wellthatsperfect",
    "WereoninoneAllsystemsgoYeahyougo",
    "GoMoveyourassesGogogo",
    "IloveitComeongo",
    "Thatsnice",
    "Nothingtoworryabout",
    "Thom",
    "Theresheis",
    "Now",
    "Youloveher",
    "Sheisyourpassion",
    "Betendertoher",
    "BehonestEhbetender",
    "Remindherwhatloveis",
    "andaction",
    "Memoryoverwriteinprogress",
    "YoureajerkThom",
    "OhpSorrySorry",
    "LookCelia",
    "Wehavetofollowourpassions",
    "Youhaveyourrobotics",
    "an",
    "Okay",
    "SpeeditupThom",
    "Vivacissimo",
    "Whfreakedoutbymyrobothand",
    "ListenCeliaIwasyoung",
    "andadick",
    "Butthatsnoreasontodestroytheworld",
    "Whydoeshedothis",
    "Wealreadytriedthatone",
    "Abort",
    "Cut",
    "Whoaaa",
    "Whoaaa",
    "Nooooo",
    "Youbrokemyheart",
    "Iknow",
    "Youforgotmeonearth",
    "Iknow",
    "Ishouldjustcrushyou",
    "Im",
    "Imsorry",
    "Goodadlib",
    "Notmyfault",
    "Thistime",
    "Quietonset",
    "Wereoutoftime",
    "Comeon",
    "RAAAAAAAAH",
    "Memoryoverwrite90",
    "CaptainWehavetoabort",
    "TheworldschangedCelia",
    "maybewecantoo",
    "Memoryoverwritecomplete",
    "Youknow",
    "There",
    "Couldagoneworse",
];
const PYCAPTION_EXPECTED: &[&str] = &[
    "LetratraducidaalEspaolUooyeVmonos",
    "LolelolailolailaiTODOSSesciertoAlma",
    "MAMIVamosadivertirno",
];

fn convert(pairs: &[SccPair]) -> Cea608ToWebVtt {
    let mut conv = Cea608ToWebVtt::new(Cea608Channel::Cc1);
    for p in pairs {
        let mut cc = CC_DATA_PREFIX.to_vec();
        cc.extend([p.b1, p.b2, CC_DATA_MARKER]);
        conv.push_cc_data(p.pts, &cc).expect("valid cc_data()");
    }
    conv.finalize(pairs.last().map_or(0, |p| p.pts) + 90_000);
    conv
}

fn assert_text_matches(path: &str, expected: &[&str]) {
    let pairs = parse_scc(&test_fixtures::read_to_string(path));
    let conv = convert(&pairs);
    let cues = conv.cues();
    assert_eq!(cues.len(), expected.len(), "{path}: cue count");
    for (index, (cue, want)) in cues.iter().zip(expected).enumerate() {
        let got: String = cue
            .text
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .collect();
        assert_eq!(got, *want, "{path}: caption {index}");
    }
}

#[test]
fn tos_scc_text_matches_the_fixture() {
    assert_text_matches("captions/libcaption/tos.scc", TOS_EXPECTED);
}

#[test]
fn pycaption_example_scc_text_matches_the_fixture() {
    assert_text_matches("captions/pycaption/example.scc", PYCAPTION_EXPECTED);
}

#[test]
fn tos_scc_cues_start_at_their_eoc_timecode_and_never_overlap() {
    let pairs = parse_scc(&test_fixtures::read_to_string(
        "captions/libcaption/tos.scc",
    ));
    let conv = convert(&pairs);
    let cues = conv.cues();
    assert!(cues.len() > 40, "{} cues", cues.len());
    for w in cues.windows(2) {
        assert!(
            w[0].start.ticks_90khz() < w[0].end.ticks_90khz(),
            "zero/negative cue {:?}",
            w[0]
        );
        assert!(
            w[0].end.ticks_90khz() <= w[1].start.ticks_90khz(),
            "overlap {:?} / {:?}",
            w[0],
            w[1]
        );
    }
    // Each pop-on cue becomes visible exactly when its EOC (0x942F) pair is
    // received - never earlier.
    let eoc_pts: Vec<u64> = pairs
        .iter()
        .filter(|p| p.b1 & PARITY_MASK == 0x14 && p.b2 & PARITY_MASK == 0x2F)
        .map(|p| p.pts)
        .collect();
    for c in cues {
        assert!(
            eoc_pts.contains(&c.start.ticks_90khz()),
            "cue {:?} does not start at an EOC pair",
            c
        );
    }
}
