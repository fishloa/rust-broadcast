//! Whose frame it is, what is lost with a connection, and when the host is told to close it.

use broadcast_core::damage::DamageKind;
use rtsp_runtime::InterleavedFrame;
use rtsp_runtime::v2::{Action, ClientError, Disconnect, Event, Startup};

use super::host::{Host, SERVER, answer, interleaved, setup_headers, track, uri};

const ID: &str = "abcdefgh";

fn frame(channel: u8) -> Vec<u8> {
    InterleavedFrame::slice_to_bytes(channel, &[0x80, 96, 0, 1]).unwrap()
}

/// The owners of the frames, in order.
fn owners(host: &mut Host) -> Vec<Option<(rtsp_runtime::v2::SessionKey, String)>> {
    let events = host.events().into_iter();
    let media = events.filter_map(|event| match event {
        Event::Media { owner, .. } => Some(owner),
        _ => None,
    });
    media
        .map(|owner| owner.map(|owner| (owner.session(), owner.uri().to_string())))
        .collect()
}

/// A frame belongs to who had the channel when it arrived, not to who has it when the event is read.
#[test]
fn a_channel_that_changes_hands_within_one_read() {
    let mut host = Host::connected();
    let first = host.ready(ID, 1);
    host.client.teardown(first, &uri(SERVER), host.now).unwrap();
    let second = host.client.open(Startup::Sequential).unwrap();
    host.client
        .setup(second, &track(1), interleaved(0), host.now)
        .unwrap();
    let sent = host.sent();
    let wire = [
        frame(0),
        answer(sent[0].cseq(), 200, ""),
        frame(0),
        answer(sent[1].cseq(), 200, &setup_headers("ijklmnop", 0)),
        frame(0),
    ];
    host.receive(wire.concat());
    assert_eq!(
        owners(&mut host),
        [
            Some((first, track(0).to_string())),
            None,
            Some((second, track(1).to_string())),
        ]
    );
}

#[test]
fn a_frame_in_front_of_the_answer_that_closes_has_its_owner() {
    let mut host = Host::connected();
    let session = host.ready(ID, 1);
    host.client
        .teardown(session, &uri(SERVER), host.now)
        .unwrap();
    let cseq = host.sent_one().cseq();
    host.receive([frame(0), answer(cseq, 200, "Connection: close")].concat());
    assert_eq!(owners(&mut host), [Some((session, track(0).to_string()))]);
}

/// A host that stops at `Close` has read every event by then, whatever ended the connection.
#[test]
fn the_close_comes_after_the_last_event() {
    type End = fn(&mut Host, u32);
    let ends: [(End, bool); 3] = [
        (
            |host, cseq| host.receive(answer(cseq, 200, "Connection: close")),
            true,
        ),
        (
            |host, _| {
                host.now = host.client.next_deadline().unwrap();
                host.client.on_deadline(host.now);
            },
            true,
        ),
        (|host, _| host.receive(b"RTSP/9.9 OK\r\n\r\n"), true),
    ];
    for (end, is_told) in ends {
        let mut host = Host::connected();
        host.client.options(None, &uri(SERVER), host.now).unwrap();
        let cseq = host.sent_one().cseq();
        end(&mut host, cseq);
        assert_eq!(host.client.poll(host.now), None, "there are events to read");
        assert_eq!(
            host.client.next_deadline(),
            None,
            "the close is polled, not waited for"
        );
        host.client.on_data(b"late", host.now).unwrap();
        let events = host.events();
        assert_eq!(
            events.iter().any(|e| matches!(e, Event::Disconnected(_))),
            is_told
        );
        assert_eq!(host.actions(), [Action::Close]);
        assert_eq!(host.client.next_deadline(), None);
        assert!(matches!(
            host.client.on_data(b"later", host.now),
            Err(ClientError::NotConnected)
        ));
    }
}

#[test]
fn frames_that_were_not_written_are_reported() {
    for reconnects in [false, true] {
        let mut host = Host::connected();
        host.client.options(None, &uri(SERVER), host.now).unwrap();
        // The answer timer of the request starts when the host takes it to write it (§10.4).
        let now = host.now;
        assert!(matches!(host.client.poll(now), Some(Action::Send(_))));
        host.client.send_frame(1, b"one").unwrap();
        host.client.send_frame(1, b"two").unwrap();
        if reconnects {
            host.now = host.client.next_deadline().unwrap();
            host.client.on_deadline(host.now);
            host.connect(rtsp_runtime::v2::Security::Plain);
        } else {
            host.client.on_closed(host.now);
        }
        let events = host.events();
        let lost: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                Event::Damage(damage) => Some((damage.kind(), damage.location().count())),
                _ => None,
            })
            .collect();
        assert_eq!(lost, [(DamageKind::MediaUnitDropped, Some(2))]);
        let gave_up = events
            .iter()
            .any(|event| matches!(event, Event::Disconnected(Disconnect::Unresponsive)));
        assert_eq!(gave_up, reconnects);
        assert_eq!(host.actions(), []);
    }
}

/// How many bytes of events a server gets for a byte: the number the documentation gives.
#[test]
fn a_flood_of_empty_frames_costs_what_the_documentation_says() {
    const EMPTY_FRAME: usize = 4;
    const DOCUMENTED: usize = 16;
    let per_byte = size_of::<Event>() / EMPTY_FRAME;
    assert_eq!(
        per_byte,
        DOCUMENTED,
        "{} bytes an event",
        size_of::<Event>()
    );
}
