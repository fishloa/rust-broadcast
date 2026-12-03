//! A pending request keeps its `Authorization` header so it can be re-signed on a 401; no `Debug`
//! of the session or of the retry event may print it.
use broadcast_auth::Credentials;
use rtsp_runtime::ClientEvent;

const PASSWORD: &str = "hunter2-secret";
const BASIC_TOKEN: &str = "YWxpY2U6aHVudGVyMi1zZWNyZXQ=";

fn wire(s: &str) -> Vec<u8> {
    s.replace('\n', "\r\n").into_bytes()
}

fn assert_no_secret(rendered: &str) {
    assert!(!rendered.contains(PASSWORD), "{rendered}");
    assert!(!rendered.contains(BASIC_TOKEN), "{rendered}");
    assert!(!rendered.contains("Authorization"), "{rendered}");
}

#[test]
fn a_session_with_an_authorized_request_outstanding_does_not_debug_the_header() {
    let mut session = crate::support::session().with_credentials(Credentials::Basic {
        username: "alice".into(),
        password: PASSWORD.into(),
    });
    session.options("rtsp://h/s").unwrap();
    let events = session
        .handle_data_strict(&wire(
            "RTSP/1.0 401 Unauthorized\nCSeq: 1\nWWW-Authenticate: Basic realm=\"r\"\n\n",
        ))
        .unwrap();
    let [retry @ ClientEvent::AuthRetry { request, .. }] = &events[..] else {
        panic!("expected one AuthRetry: {events:?}");
    };
    assert!(
        String::from_utf8_lossy(request).contains(BASIC_TOKEN),
        "the retry itself carries the header"
    );
    assert_no_secret(&format!("{retry:?}"));
    assert_no_secret(&format!("{events:?}"));
    assert_no_secret(&format!("{session:?}"));
}
