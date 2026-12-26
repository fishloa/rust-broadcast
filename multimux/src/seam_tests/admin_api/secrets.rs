//! No answer of the admin API holds a secret of a route (#5248), and a route
//! sent back as it was shown is refused instead of losing its secret.

use super::*;
use serde_json::{Value, json};

const SECRET: &str = "S3CRET";

/// Every kind of push with a secret in each place one can stand, and the URL
/// the admin API shows for it.
fn pushes() -> Vec<(&'static str, Value, &'static str)> {
    vec![
        (
            "rtmp_push",
            json!({"url": "rtmp://127.0.0.1:1/live/S3CRET?token=S3CRET"}),
            "rtmp://127.0.0.1:1/<redacted>",
        ),
        (
            "rtsp_push",
            json!({"url": "rtsp://u:S3CRET@127.0.0.1:1"}),
            "rtsp://127.0.0.1:1/<redacted>",
        ),
        (
            "srt_push",
            json!({"url": "srt://127.0.0.1:1?streamid=S3CRET", "passphrase": "S3CRET-S3CRET"}),
            "srt://127.0.0.1:1/<redacted>",
        ),
        (
            "srt_push",
            json!({"url": "127.0.0.1:1?streamid=S3CRET"}),
            "<redacted>",
        ),
        (
            "dashif_push",
            json!({"url": "http://u:S3CRET@127.0.0.1:1/S3CRET"}),
            "http://127.0.0.1:1/<redacted>",
        ),
        (
            "dashif_cmaf_push",
            json!({"url": "http://127.0.0.1:1/S3CRET", "auth": {"bearer_token": "S3CRET"}}),
            "http://127.0.0.1:1/<redacted>",
        ),
    ]
}

struct Admin {
    server: tokio::task::JoinHandle<crate::Result<()>>,
    client: reqwest::Client,
    addr: SocketAddr,
}

impl Drop for Admin {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Admin {
    async fn start() -> Self {
        let (media, media_listener) = bind_tcp();
        let (addr, admin_listener) = bind_tcp();
        let config = admin_config(media, addr, vec![instant_route("cam1")]);
        let request = crate::ServeRequest::new(config)
            .with_registry(instant_registry())
            .with_prebound_listeners(media_listener, admin_listener);
        let server = tokio::spawn(crate::Server::new(request).serve());
        wait_for_port(addr).await;
        Self {
            server,
            client: crate::support::http::client(),
            addr,
        }
    }

    async fn add(&self, name: &str, input: &Value, outputs: &Value) -> (u16, String) {
        let body = json!({"name": name, "input": input, "outputs": outputs});
        let response = admin_json(
            &self.client,
            self.addr,
            reqwest::Method::POST,
            "/admin/routes",
            Some(ADMIN_TOKEN),
            Some(body),
        )
        .await;
        (
            response.status().as_u16(),
            response.text().await.expect("a body"),
        )
    }

    async fn get(&self, path: &str) -> String {
        let response = admin_get(&self.client, self.addr, path).await;
        response.text().await.expect("a body")
    }
}

fn file_input() -> Value {
    json!({"type": "file", "path": crate::support::shared_it::fixture_string("ts/h264-aac.ts")})
}

#[tokio::test]
async fn a_push_is_shown_without_its_secrets_and_refused_when_sent_back() {
    let (log, _guard) = crate::source::damage_log_tests::capture();
    let admin = Admin::start().await;
    for (n, (kind, spec, shown)) in pushes().into_iter().enumerate() {
        let name = format!("push{n}");
        let outputs = json!(["llhls", {kind: spec}]);
        let (status, created) = admin.add(&name, &file_input(), &outputs).await;
        assert_eq!(status, 201, "{kind}: {created}");
        let one = admin.get(&format!("/admin/routes/{name}")).await;
        let all = admin.get("/admin/routes").await;
        for answer in [&created, &one, &all] {
            assert!(!answer.contains(SECRET), "{kind}: {answer}");
        }
        let read: Value = serde_json::from_str(&one).expect("JSON");
        assert_eq!(read["outputs"][1][kind]["url"], shown);

        let (status, refused) = admin.add("again", &file_input(), &read["outputs"]).await;
        assert_eq!(status, 400, "{kind}: {refused}");
        assert!(
            refused.contains("in place of a secret"),
            "{kind}: {refused}"
        );
    }
    let lines = log.all_lines().join("\n");
    assert!(!lines.contains(SECRET), "{lines}");
}

#[tokio::test]
async fn a_push_without_a_secret_is_shown_whole_and_can_be_sent_back() {
    let admin = Admin::start().await;
    for (n, (kind, url)) in [
        ("udp_push", "udp://127.0.0.1:9"),
        ("udp_push", "rtp://127.0.0.1:9"),
        ("srt_push", "srt://127.0.0.1:9"),
    ]
    .into_iter()
    .enumerate()
    {
        let outputs = json!(["llhls", {kind: {"url": url}}]);
        let (status, created) = admin.add(&format!("a{n}"), &file_input(), &outputs).await;
        assert_eq!(status, 201, "{created}");
        let read: Value = serde_json::from_str(&created).expect("JSON");
        assert_eq!(read["outputs"][1][kind]["url"], url);
        let (status, again) = admin
            .add(&format!("b{n}"), &file_input(), &read["outputs"])
            .await;
        assert_eq!(status, 201, "{again}");
    }
}

/// An input is shown by its kind only; its URL may come from a log.
#[tokio::test]
async fn an_input_is_never_shown_and_a_redacted_one_is_refused() {
    let admin = Admin::start().await;
    let outputs = json!(["llhls"]);
    for (kind, scheme) in [
        ("rtsp", "rtsp"),
        ("ts_http", "http"),
        ("hls_pull", "http"),
        ("dash_pull", "http"),
        ("smooth_pull", "http"),
    ] {
        let input = |url: String| json!({"type": kind, "url": url});
        let url = format!("{scheme}://u:S3CRET@127.0.0.1:1/S3CRET?t=S3CRET");
        let (status, created) = admin.add(kind, &input(url), &outputs).await;
        assert_eq!(status, 201, "{created}");
        assert!(!created.contains(SECRET), "{created}");
        for placeholder in [
            format!("{scheme}://***@127.0.0.1:1/x"),
            format!("{scheme}://127.0.0.1:1/<redacted>"),
            format!("{scheme}://127.0.0.1:1/x?%3Credacted%3e"),
        ] {
            let (status, refused) = admin.add("again", &input(placeholder), &outputs).await;
            assert_eq!(status, 400, "{refused}");
            assert!(refused.contains("in place of a secret"), "{refused}");
        }
        let broken = format!("{scheme}://u:S3CRET@127.0.0.1:99999/S3CRET?t=S3CRET");
        let (status, refused) = admin.add("broken", &input(broken), &outputs).await;
        assert_eq!(status, 400, "{refused}");
        let query_and_login = refused.contains(":S3CRET") || refused.contains("=S3CRET");
        assert!(!query_and_login, "{refused}");
    }
    assert!(!admin.get("/admin/routes").await.contains(SECRET));
}

#[test]
fn the_params_of_a_plug_in_are_hidden_and_refused_when_sent_back() {
    let custom = json!({"custom": {"type_tag": "x", "params": {"url": "x://h/S3CRET"}}});
    let output: OutputKind = serde_json::from_value(custom).expect("an output");
    let shown = serde_json::to_value(&output).expect("JSON");
    assert_eq!(shown, json!({"custom": {"type_tag": "x", "params": "***"}}));
    let input = json!({"type": "custom", "type_tag": "x", "params": "***"});
    for route in [
        json!({"name": "a", "input": file_input(), "outputs": [shown]}),
        json!({"name": "a", "input": input, "outputs": ["llhls"]}),
    ] {
        let told = crate::config::keys::check_route(&route).expect_err("a placeholder");
        assert!(told.contains("in place of a secret"), "{told}");
        let route: Route = serde_json::from_value(route).expect("a route");
        let told = route.validate_standalone("media.m3u8").expect_err("too");
        assert!(told.to_string().contains("in place of a secret"), "{told}");
    }
}
