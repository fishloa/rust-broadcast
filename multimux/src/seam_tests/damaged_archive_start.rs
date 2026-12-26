//! A route whose DVR archive cannot be read as the origin starts (#5225): it
//! is served and not recorded, the other routes are not touched, the archive
//! is left as it is, and the recording starts above it once it can be read.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::config::{AdminSpec, Config, InputSpec, OutputAuthSpec, Route};
use crate::dvr::DvrConfig;
use crate::output::OutputKind;
use crate::support::listener::bind_tcp;
use crate::support::shared_it::fixture_string;
use crate::testutil::{record_archive_run, rendered_total, scan_archive};
use transmux::Container;

const DEADLINE: Duration = Duration::from_secs(30);
const LAST_ARCHIVED: u32 = 41;
const UNREADABLE: &str = "multimux_dvr_archive_unreadable";
const UNCREATABLE: &str = "multimux_dvr_recorder_uncreatable";
const TOKEN: &str = "admin-token";

pub(super) fn route(name: &str, dvr: DvrConfig) -> Route {
    Route {
        damage_policy: Default::default(),
        name: name.to_string(),
        input: InputSpec::File {
            path: fixture_string("ts/h264-aac.ts"),
            loop_file: true,
        },
        outputs: match dvr.enabled {
            true => vec![OutputKind::LlHls, OutputKind::Catchup],
            false => vec![OutputKind::LlHls],
        },
        dvr,
        ts_hls_cut: Default::default(),
        ts_hls_idr_fallback: Default::default(),
        declared_bandwidth_bps: None,
        audio_renditions: Vec::new(),
        audio_rendition_sources: Vec::new(),
        closed_caption_overrides: Vec::new(),
        audio_profiles: Vec::new(),
        subtitles: true,
    }
}

fn recorded(root: &Path) -> DvrConfig {
    let mut dvr = DvrConfig::default()
        .with_enabled(true)
        .with_archive_root(root.to_string_lossy().into_owned())
        .with_retention_periods(50)
        .with_period_duration_secs(3600);
    dvr.lock_retry_first_ms = 20;
    dvr.lock_retry_max_ms = 40;
    dvr
}

fn files(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    std::fs::read_dir(dir)
        .expect("archive")
        .map(|entry| entry.expect("entry").path())
        .map(|path| (path.clone(), std::fs::read(&path).expect("file")))
        .collect()
}

/// An archive of two periods whose newest playlist is `damage`; returns its
/// directory, the damaged file and what that held.
fn damaged_archive(root: &Path, name: &str, damage: &[u8]) -> (PathBuf, PathBuf, Vec<u8>) {
    record_archive_run(root, name, Container::Fmp4, 0, &[(1, 1), (2, 2)]);
    record_archive_run(
        root,
        name,
        Container::Fmp4,
        0,
        &[(40, 3), (LAST_ARCHIVED, 4)],
    );
    let dir = root.join(name);
    let newest = dir.join("p1.m3u8");
    let healthy = std::fs::read(&newest).expect("newest playlist");
    std::fs::write(&newest, damage).expect("damage");
    (dir, newest, healthy)
}

pub(super) struct Origin {
    server: tokio::task::JoinHandle<crate::Result<()>>,
    client: reqwest::Client,
    media: String,
    admin: Option<String>,
}

impl Drop for Origin {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Origin {
    pub(super) fn start(routes: Vec<Route>, with_admin: bool) -> Self {
        let (media, media_listener) = bind_tcp();
        let mut config = Config::default()
            .with_bind(media.to_string())
            .with_target_duration(Duration::from_millis(500))
            .with_part_target(Duration::from_millis(100))
            .with_blocking_wait_timeout(Duration::from_secs(1))
            .with_routes(routes);
        config.reconnect_first_wait = Duration::from_millis(20);
        config.reconnect_max_wait = Duration::from_millis(100);
        let (request, admin) = if with_admin {
            let (admin, admin_listener) = bind_tcp();
            config.admin = Some(AdminSpec::new(
                admin.to_string(),
                OutputAuthSpec::Bearer {
                    token: TOKEN.to_string(),
                },
            ));
            (
                crate::ServeRequest::new(config)
                    .with_prebound_listeners(media_listener, admin_listener),
                Some(format!("http://{admin}")),
            )
        } else {
            (
                crate::ServeRequest::new(config).with_prebound_media(media_listener),
                None,
            )
        };
        Self {
            server: tokio::spawn(crate::Server::new(request).serve()),
            client: crate::support::http::client(),
            media: format!("http://{media}"),
            admin,
        }
    }

    async fn get(&self, path: &str) -> (u16, String) {
        match self
            .client
            .get(format!("{}{path}", self.media))
            .send()
            .await
        {
            Ok(response) => (
                response.status().as_u16(),
                response.text().await.unwrap_or_default(),
            ),
            Err(_) => (0, String::new()),
        }
    }

    pub(super) async fn wait_for(
        &mut self,
        path: &str,
        what: impl Fn(u16, &str) -> bool,
    ) -> String {
        let deadline = tokio::time::Instant::now() + DEADLINE;
        loop {
            if self.server.is_finished() {
                panic!("the origin ended: {:?}", (&mut self.server).await);
            }
            let (status, body) = self.get(path).await;
            if what(status, &body) {
                return body;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "GET {path}: {status} {body}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    pub(super) async fn wait_until_played(&mut self, name: &str) {
        self.wait_for(&format!("/{name}/media.m3u8"), |status, body| {
            status == 200 && body.contains("#EXTINF:")
        })
        .await;
    }

    async fn recording_error(&self, name: &str) -> Option<serde_json::Value> {
        Some(self.status(name).await?["recording_error"].clone())
    }

    /// The admin report of the only push output of `name`, once `done` takes it.
    pub(super) async fn push_report(
        &self,
        name: &str,
        done: impl Fn(&serde_json::Value) -> bool,
    ) -> serde_json::Value {
        let deadline = tokio::time::Instant::now() + DEADLINE;
        loop {
            let status = self.status(name).await.expect("an admin API");
            let report = &status["push_outputs"][0];
            if done(report) {
                return report.clone();
            }
            assert!(tokio::time::Instant::now() < deadline, "{status}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    pub(super) async fn status(&self, name: &str) -> Option<serde_json::Value> {
        let admin = self.admin.as_ref()?;
        let status: serde_json::Value = self
            .client
            .get(format!("{admin}/admin/routes/{name}"))
            .bearer_auth(TOKEN)
            .send()
            .await
            .expect("admin")
            .json()
            .await
            .expect("json");
        assert_eq!(status["name"], name);
        Some(status)
    }
}

async fn only_the_damaged_route_is_not_recorded(with_admin: bool) {
    let tag = format!("dmg{}", u8::from(with_admin));
    let (sick, well) = (format!("{tag}-sick"), format!("{tag}-well"));
    let root = test_fixtures::process::scratch_dir("multimux-damaged-start");
    let (dir, newest, healthy) = damaged_archive(&root, &sick, b"<html>");
    let before = files(&dir);

    let mut origin = Origin::start(
        vec![route(&sick, recorded(&root)), route(&well, recorded(&root))],
        with_admin,
    );
    origin.wait_until_played(&well).await;
    origin.wait_until_played(&sick).await;
    let note = origin
        .wait_for("/readyz", |status, body| status == 200 && !body.is_empty())
        .await;
    assert!(
        note.starts_with("1 of 2 routes not fully recorded"),
        "{note}"
    );
    assert_eq!(
        rendered_total(UNREADABLE, &format!("\"{sick}\"")),
        Some(1.0)
    );
    assert_eq!(
        rendered_total(UNREADABLE, &format!("\"{well}\"")),
        Some(0.0)
    );
    if let Some(error) = origin.recording_error(&sick).await {
        assert!(error.as_str().is_some_and(|e| e.contains(&sick)), "{error}");
        assert!(
            origin
                .recording_error(&well)
                .await
                .expect("admin")
                .is_null()
        );
    }
    assert_eq!(files(&dir), before, "the damaged archive was altered");

    std::fs::write(&newest, healthy).expect("repair");
    origin
        .wait_for("/readyz", |status, body| status == 200 && body.is_empty())
        .await;
    let deadline = tokio::time::Instant::now() + DEADLINE;
    while !std::fs::read_to_string(dir.join("p2.m3u8")).is_ok_and(|p| p.contains("#EXTINF:")) {
        assert!(tokio::time::Instant::now() < deadline, "not recorded");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        rendered_total(UNREADABLE, &format!("\"{sick}\"")),
        Some(0.0)
    );
    let scan = scan_archive(&root, &sick, Container::Fmp4);
    assert!(scan.conflicts.is_empty() && scan.unreadable.is_empty());
    let first_new = scan
        .segments
        .iter()
        .find(|segment| segment.period.value() == 2)
        .expect("a new segment");
    assert!(first_new.seq.value() > LAST_ARCHIVED, "{first_new:?}");
    let after = files(&dir);
    for (path, bytes) in before.iter().filter(|(path, _)| **path != newest) {
        assert_eq!(after.get(path), Some(bytes), "{}", path.display());
    }
    origin
        .wait_for(&format!("/{sick}/catchup.m3u8"), |status, body| {
            status == 200 && body.contains(&format!("seg-{}.", first_new.seq))
        })
        .await;
}

#[tokio::test]
async fn a_damaged_archive_stops_its_own_recording_only() {
    only_the_damaged_route_is_not_recorded(false).await;
}

#[tokio::test]
async fn a_damaged_archive_stops_its_own_recording_only_with_the_admin_api() {
    only_the_damaged_route_is_not_recorded(true).await;
}

#[tokio::test]
async fn an_origin_whose_only_route_has_a_damaged_archive_serves_and_says_so() {
    let root = test_fixtures::process::scratch_dir("multimux-damaged-only");
    damaged_archive(&root, "dmg-only", b"");
    let mut origin = Origin::start(vec![route("dmg-only", recorded(&root))], false);
    origin.wait_until_played("dmg-only").await;
    let (status, note) = origin.get("/readyz").await;
    assert_eq!(
        (status, note.as_str()),
        (
            200,
            "1 of 1 routes not fully recorded: DVR archive unreadable\n"
        )
    );
}

/// Faults of one route's surroundings leave the origin and the other routes
/// serving: an input file that is missing, an input port another process
/// holds, an archive root that cannot be created and one that is a file.
#[tokio::test]
async fn a_fault_of_one_routes_surroundings_does_not_stop_the_origin() {
    let root = test_fixtures::process::scratch_dir("multimux-surroundings");
    let blocker = root.join("a-file");
    std::fs::write(&blocker, b"x").expect("file");
    let held = std::net::TcpListener::bind("127.0.0.1:0").expect("held port");
    let mut missing = route("sur-missing", DvrConfig::default());
    missing.input = InputSpec::File {
        path: root.join("absent/clip.ts").to_string_lossy().into_owned(),
        loop_file: false,
    };
    let mut in_use = route("sur-port", DvrConfig::default());
    in_use.input = InputSpec::Rtmp {
        listen: held.local_addr().expect("address").to_string(),
        app: None,
        stream_key: Some("key".to_string()),
    };
    let mut origin = Origin::start(
        vec![
            missing,
            in_use,
            route("sur-root-is-file", recorded(&blocker)),
            route("sur-no-root", recorded(&blocker.join("below"))),
            route("sur-well", DvrConfig::default()),
        ],
        false,
    );
    for name in ["sur-well", "sur-root-is-file", "sur-no-root"] {
        origin.wait_until_played(name).await;
    }
    assert_eq!(origin.get("/sur-missing/media.m3u8").await.0, 503);
    assert_eq!(origin.get("/sur-port/media.m3u8").await.0, 503);
}

#[tokio::test]
async fn a_mistake_in_the_configuration_still_stops_the_start() {
    let root = test_fixtures::process::scratch_dir("multimux-config-mistake");
    let mut wrong = recorded(&root);
    wrong.retention_periods = 0;
    let config = Config::default().with_routes(vec![route("wrong", wrong)]);
    let started = crate::Server::new(crate::ServeRequest::new(config))
        .serve()
        .await;
    assert!(
        matches!(started, Err(crate::MultimuxError::ConfigInvalid { .. })),
        "{started:?}"
    );
}

/// Two services of [`MULTIPLEX`].
const SERVICE_WELL: u16 = 1537;
const SERVICE_SICK: u16 = 1542;
const MULTIPLEX: &str = "ts/france-tnt-dvbt-20s.ts";

/// [`MULTIPLEX`] over HTTP at about twice its rate, from its start for each
/// request, over and over.
async fn multiplex_server() -> Option<String> {
    const CHUNK: usize = 188 * 512;
    const PACE: Duration = Duration::from_millis(40);
    let media = bytes::Bytes::from(
        std::fs::read(test_fixtures::private(MULTIPLEX)?).expect("read the capture"),
    );
    let app = axum::Router::new().route(
        "/mux.ts",
        axum::routing::get(move || {
            let media = media.clone();
            async move {
                axum::body::Body::from_stream(futures_util::stream::unfold(0usize, move |at| {
                    let media = media.clone();
                    async move {
                        tokio::time::sleep(PACE).await;
                        let at = if at >= media.len() { 0 } else { at };
                        let end = (at + CHUNK).min(media.len());
                        Some((Ok::<_, std::io::Error>(media.slice(at..end)), end))
                    }
                }))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let url = format!("http://{}/mux.ts", listener.local_addr().expect("address"));
    tokio::spawn(async move { axum::serve(listener, app).await });
    Some(url)
}

async fn multiplex_route(name: &str, dvr: DvrConfig) -> Option<Route> {
    let mut route = route(name, dvr);
    route.input = InputSpec::TsHttp {
        url: multiplex_server().await?,
        auth: None,
    };
    Some(route)
}

async fn wait_until_recorded(playlist: &Path) {
    let deadline = tokio::time::Instant::now() + DEADLINE;
    while !std::fs::read_to_string(playlist).is_ok_and(|p| p.contains("#EXTINF:")) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "not recorded: {}",
            playlist.display()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn assert_no_number_twice(root: &Path, archive: &str) {
    let scan = scan_archive(root, archive, Container::Fmp4);
    assert!(
        scan.conflicts.is_empty() && scan.unreadable.is_empty(),
        "{archive}: {:?}",
        scan.conflicts
    );
}

#[tokio::test]
async fn a_damaged_programme_archive_stops_the_recording_of_its_programme_only() {
    let root = test_fixtures::process::scratch_dir("multimux-damaged-programme");
    let sick = format!("mux@{SERVICE_SICK}");
    let well = format!("mux@{SERVICE_WELL}");
    let (dir, newest, healthy) = damaged_archive(&root, &sick, b"<html>");
    let before = files(&dir);

    let Some(route) = multiplex_route("mux", recorded(&root)).await else {
        return;
    };
    let mut origin = Origin::start(vec![route], true);
    wait_until_recorded(&root.join(&well).join("p0.m3u8")).await;
    let note = origin
        .wait_for("/readyz", |status, body| status == 200 && !body.is_empty())
        .await;
    assert!(
        note.starts_with("1 of 1 routes not fully recorded"),
        "{note}"
    );
    assert_eq!(rendered_total(UNREADABLE, "\"mux\""), Some(1.0));
    let error = origin.recording_error("mux").await.expect("admin");
    assert!(
        error
            .as_str()
            .is_some_and(|e| e.contains(&sick) && !e.contains(&well)),
        "{error}"
    );
    assert_eq!(files(&dir), before, "the damaged archive was altered");

    std::fs::write(&newest, healthy).expect("repair");
    origin
        .wait_for("/readyz", |status, body| status == 200 && body.is_empty())
        .await;
    wait_until_recorded(&dir.join("p2.m3u8")).await;
    assert_eq!(rendered_total(UNREADABLE, "\"mux\""), Some(0.0));
    assert!(
        origin
            .recording_error("mux")
            .await
            .expect("admin")
            .is_null()
    );
    let first_new = scan_archive(&root, &sick, Container::Fmp4)
        .segments
        .into_iter()
        .find(|segment| segment.period.value() == 2)
        .expect("a new segment");
    assert!(first_new.seq.value() > LAST_ARCHIVED, "{first_new:?}");
    assert_no_number_twice(&root, &sick);
    assert_no_number_twice(&root, &well);
}

/// The default archive belongs to the route's programme while it carries one;
/// on a multiplex every programme has its own, so none waits for it.
#[tokio::test]
async fn a_damaged_default_archive_does_not_stop_the_programmes_of_a_multiplex() {
    let root = test_fixtures::process::scratch_dir("multimux-damaged-default");
    let (dir, _, _) = damaged_archive(&root, "plex", b"");
    let before = files(&dir);
    let Some(route) = multiplex_route("plex", recorded(&root)).await else {
        return;
    };
    let _origin = Origin::start(vec![route], false);
    for service in [SERVICE_WELL, SERVICE_SICK] {
        wait_until_recorded(&root.join(format!("plex@{service}")).join("p0.m3u8")).await;
    }
    assert_eq!(files(&dir), before, "the damaged archive was altered");
}

/// A directory where the recorder's lock file goes: the archive can be read,
/// and no recorder can be created in it.
fn block_recorder(archive: &Path) {
    let lock = archive.join(".lock");
    if lock.exists() {
        std::fs::remove_file(&lock).expect("the lock of the run before");
    }
    std::fs::create_dir_all(&lock).expect("blocker");
}

/// Waits until `name` is served and reported as not recorded.
async fn wait_until_uncreatable(origin: &mut Origin, name: &str) {
    origin.wait_until_played(name).await;
    let note = origin
        .wait_for("/readyz", |status, body| status == 200 && !body.is_empty())
        .await;
    assert_eq!(
        note,
        "1 of 1 routes not fully recorded: DVR recorder cannot be created\n"
    );
    let label = format!("\"{name}\"");
    assert_eq!(rendered_total(UNCREATABLE, &label), Some(1.0));
    assert_eq!(rendered_total(UNREADABLE, &label), Some(0.0));
    let error = origin.recording_error(name).await.expect("admin");
    assert!(
        error
            .as_str()
            .is_some_and(|e| e.contains(&format!("archive {name}: a recorder cannot be created"))),
        "{error}"
    );
}

async fn wait_until_recorded_above(origin: &mut Origin, root: &Path, name: &str) {
    origin
        .wait_for("/readyz", |status, body| status == 200 && body.is_empty())
        .await;
    wait_until_recorded(&root.join(name).join("p2.m3u8")).await;
    assert_eq!(
        rendered_total(UNCREATABLE, &format!("\"{name}\"")),
        Some(0.0)
    );
    assert!(origin.recording_error(name).await.expect("admin").is_null());
    assert_no_number_twice(root, name);
    let first_new = scan_archive(root, name, Container::Fmp4)
        .segments
        .into_iter()
        .find(|segment| segment.period.value() == 2)
        .expect("a new segment");
    assert!(first_new.seq.value() > LAST_ARCHIVED, "{first_new:?}");
}

#[tokio::test]
async fn a_recorder_that_cannot_be_created_is_reported_until_it_can_be() {
    let root = test_fixtures::process::scratch_dir("multimux-uncreatable");
    let (dir, newest, healthy) = damaged_archive(&root, "nolock", b"");
    std::fs::write(newest, healthy).expect("a healthy archive");
    block_recorder(&dir);
    let mut origin = Origin::start(vec![route("nolock", recorded(&root))], true);
    wait_until_uncreatable(&mut origin, "nolock").await;
    std::fs::remove_dir(dir.join(".lock")).expect("unblock");
    wait_until_recorded_above(&mut origin, &root, "nolock").await;
}

/// The archive appears only while the route runs (its disk was mounted late):
/// the recording starts above what it holds, not above the empty directory
/// the route started with.
#[tokio::test]
async fn a_recording_that_starts_late_numbers_above_an_archive_that_appeared() {
    let root = test_fixtures::process::scratch_dir("multimux-late-disk");
    let (disk, mount) = (root.join("disk"), root.join("mount"));
    let (_, newest, healthy) = damaged_archive(&disk, "late", b"");
    std::fs::write(newest, healthy).expect("a healthy archive");
    block_recorder(&mount.join("late"));
    let mut origin = Origin::start(vec![route("late", recorded(&mount))], true);
    wait_until_uncreatable(&mut origin, "late").await;
    std::fs::rename(&mount, root.join("unmounted")).expect("move away");
    std::fs::rename(&disk, &mount).expect("mount");
    wait_until_recorded_above(&mut origin, &mount, "late").await;
}
