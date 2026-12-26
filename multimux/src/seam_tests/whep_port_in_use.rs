//! A WHEP output whose port another process holds (#5254): the route is served
//! without it, the output says so, and it listens once the port is free.

use std::time::Duration;

use super::damaged_archive_start::{Origin, route};
use crate::dvr::DvrConfig;
use crate::output::OutputKind;
use crate::testutil::rendered_total;

const LISTENING: &str = "multimux_whep_listening";
const DEADLINE: Duration = Duration::from_secs(30);

async fn preflight(listen: &str) -> Option<u16> {
    crate::support::http::client()
        .request(reqwest::Method::OPTIONS, format!("http://{listen}/whep"))
        .send()
        .await
        .ok()
        .map(|response| response.status().as_u16())
}

#[tokio::test]
async fn a_whep_output_listens_once_its_port_is_free() {
    let held = std::net::TcpListener::bind("127.0.0.1:0").expect("held port");
    let listen = held.local_addr().expect("address").to_string();
    let mut deaf = route("deaf", DvrConfig::default());
    deaf.outputs.push(OutputKind::Whep {
        listen: listen.clone(),
    });
    let mut origin = Origin::start(vec![deaf], true);
    origin.wait_until_played("deaf").await;
    let note = origin
        .wait_for("/readyz", |status, body| status == 200 && !body.is_empty())
        .await;
    assert_eq!(note, "1 of 1 routes with an output that cannot listen\n");
    assert_eq!(rendered_total(LISTENING, "\"deaf\""), Some(0.0));
    let status = origin.status("deaf").await.expect("admin");
    assert_eq!(status["health"], "live");
    assert!(
        status["output_error"]
            .as_str()
            .is_some_and(|error| error.contains(&listen)),
        "{status}"
    );

    drop(held);
    let deadline = tokio::time::Instant::now() + DEADLINE;
    while preflight(&listen).await != Some(204) {
        assert!(tokio::time::Instant::now() < deadline, "not listening");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    origin
        .wait_for("/readyz", |status, body| status == 200 && body.is_empty())
        .await;
    assert_eq!(rendered_total(LISTENING, "\"deaf\""), Some(1.0));
    let status = origin.status("deaf").await.expect("admin");
    assert!(status["output_error"].is_null(), "{status}");
}
