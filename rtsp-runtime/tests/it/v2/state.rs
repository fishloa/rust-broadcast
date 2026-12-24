//! RFC 7826 App. B.4, Tables 9 to 12, row by row.
//!
//! Written from the tables of the RFC. A row that has no prerequisite on the number of streams is
//! there for one stream and for several. What the tables leave out is a refusal, with the status the
//! named section gives it.

use rtsp_runtime::v2::SessionEvent::{self, *};
use rtsp_runtime::v2::SessionState::{self, Init, Play as Playing, Ready};
use rtsp_runtime::v2::Target::{Aggregate, Stream};

/// State, streams, event; then the new state and streams, or the refusing status.
type Row = (
    SessionState,
    usize,
    SessionEvent,
    Result<(SessionState, usize), u16>,
);

fn table_9() -> Vec<Row> {
    vec![
        (Init, 0, Parameters, Ok((Init, 0))),
        (Ready, 1, Parameters, Ok((Ready, 1))),
        (Ready, 2, Parameters, Ok((Ready, 2))),
        (Playing, 1, Parameters, Ok((Playing, 1))),
        (Playing, 2, Parameters, Ok((Playing, 2))),
    ]
}

fn table_10_init() -> Vec<Row> {
    vec![
        (Init, 0, SetupNew, Ok((Ready, 1))),
        (Init, 0, Redirected, Ok((Init, 0))),
        // Without a session: 454 (§17.4.18).
        (Init, 0, SetupAgain, Err(454)),
        (Init, 0, SetupAgainAllowed, Err(454)),
        (Init, 0, Play(Aggregate), Err(454)),
        (Init, 0, Play(Stream), Err(454)),
        (Init, 0, Pause(Aggregate), Err(454)),
        (Init, 0, Pause(Stream), Err(454)),
        (Init, 0, Teardown(Aggregate), Err(454)),
        (Init, 0, Teardown(Stream), Err(454)),
        (Init, 0, PlayNotify, Err(454)),
        // "there exists a timeout event for all states except Init": nothing to end.
        (Init, 0, Timeout, Ok((Init, 0))),
        (Init, 0, RedirectReached, Ok((Init, 0))),
        (Init, 0, RedirectScheduled, Ok((Init, 0))),
        (Init, 0, EndOfMedia, Ok((Init, 0))),
    ]
}

fn table_11_ready() -> Vec<Row> {
    vec![
        (Ready, 1, SetupNew, Ok((Ready, 2))),
        (Ready, 2, SetupNew, Ok((Ready, 3))),
        (Ready, 1, SetupAgain, Ok((Ready, 1))),
        (Ready, 2, SetupAgain, Ok((Ready, 2))),
        (Ready, 2, SetupAgainAllowed, Ok((Ready, 2))),
        (Ready, 1, Teardown(Aggregate), Ok((Init, 0))),
        (Ready, 3, Teardown(Aggregate), Ok((Init, 0))),
        (Ready, 1, Teardown(Stream), Ok((Init, 0))),
        (Ready, 2, Teardown(Stream), Ok((Ready, 1))),
        (Ready, 3, Teardown(Stream), Ok((Ready, 2))),
        (Ready, 1, Play(Aggregate), Ok((Playing, 1))),
        (Ready, 2, Play(Aggregate), Ok((Playing, 2))),
        (Ready, 1, Play(Stream), Ok((Playing, 1))),
        (Ready, 1, Pause(Aggregate), Ok((Ready, 1))),
        (Ready, 2, Pause(Aggregate), Ok((Ready, 2))),
        (Ready, 1, Pause(Stream), Ok((Ready, 1))),
        (Ready, 2, RedirectScheduled, Ok((Ready, 2))),
        (Ready, 2, Redirected, Ok((Init, 0))),
        (Ready, 2, Timeout, Ok((Init, 0))),
        (Ready, 2, RedirectReached, Ok((Init, 0))),
        // One stream of several: 460 (§13.4.2, §13.6).
        (Ready, 2, Play(Stream), Err(460)),
        (Ready, 2, Pause(Stream), Err(460)),
        // PLAY_NOTIFY is for a session in Play state (§13.5).
        (Ready, 1, PlayNotify, Err(455)),
        (Ready, 1, EndOfMedia, Ok((Ready, 1))),
    ]
}

fn table_12_play() -> Vec<Row> {
    vec![
        (Playing, 1, Pause(Aggregate), Ok((Ready, 1))),
        (Playing, 2, Pause(Aggregate), Ok((Ready, 2))),
        (Playing, 1, Pause(Stream), Ok((Ready, 1))),
        (Playing, 2, EndOfMedia, Ok((Playing, 2))),
        (Playing, 1, Play(Aggregate), Ok((Playing, 1))),
        (Playing, 2, Play(Aggregate), Ok((Playing, 2))),
        (Playing, 1, Play(Stream), Ok((Playing, 1))),
        (Playing, 2, PlayNotify, Ok((Playing, 2))),
        (Playing, 1, SetupNew, Err(455)),
        (Playing, 2, SetupNew, Err(455)),
        (Playing, 1, SetupAgain, Err(455)),
        (Playing, 2, SetupAgain, Err(455)),
        (Playing, 2, SetupAgainAllowed, Ok((Playing, 2))),
        (Playing, 1, Teardown(Aggregate), Ok((Init, 0))),
        (Playing, 2, Teardown(Aggregate), Ok((Init, 0))),
        (Playing, 1, Teardown(Stream), Ok((Init, 0))),
        (Playing, 2, Teardown(Stream), Err(455)),
        (Playing, 2, RedirectScheduled, Ok((Playing, 2))),
        (Playing, 2, Redirected, Ok((Init, 0))),
        (Playing, 2, RedirectReached, Ok((Init, 0))),
        (Playing, 2, Timeout, Ok((Init, 0))),
        // One stream of several: 460 (§13.4.2, §13.6).
        (Playing, 2, Play(Stream), Err(460)),
        (Playing, 2, Pause(Stream), Err(460)),
    ]
}

#[test]
fn every_row_of_the_state_tables() {
    let rows = [
        table_9(),
        table_10_init(),
        table_11_ready(),
        table_12_play(),
    ];
    for (state, streams, event, want) in rows.into_iter().flatten() {
        let got = state
            .on_event(streams, event)
            .map(|next| (next.state(), next.streams()))
            .map_err(|refusal| refusal.status().code());
        assert_eq!(got, want, "{state} with {streams}: {event:?}");
    }
}

#[test]
fn a_session_has_no_streams_exactly_when_it_is_in_init() {
    let rows = [table_10_init(), table_11_ready(), table_12_play()];
    for (state, streams, event, _) in rows.into_iter().flatten() {
        if let Ok(next) = state.on_event(streams, event) {
            assert_eq!(next.streams() == 0, next.state() == Init, "{event:?}");
        }
    }
}
