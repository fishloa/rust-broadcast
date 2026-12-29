//! Runtime admin API (issue #749): add/remove/list routes, and reload the
//! config file, without restarting the origin — restarting drops every live
//! viewer on every OTHER route, not just the one being changed.
//!
//! # Security posture (decided, non-negotiable — see this crate's README)
//!
//! - **Separate listener.** The admin API binds its own address
//!   ([`crate::config::AdminSpec::bind`]), distinct from the media listener
//!   ([`crate::config::Config::bind`]) — [`crate::config::Config::validate`]
//!   rejects a config where the two are equal. It is never reachable on the
//!   public media port.
//! - **Mandatory auth.** [`crate::config::AdminSpec::auth`] is a plain
//!   `OutputAuthSpec`, not `Option<OutputAuthSpec>` — a config that enables
//!   the admin API without naming a scheme fails to *deserialize*, before
//!   the process ever binds a socket. There is no unauthenticated admin
//!   listener.
//! - **Opt-in.** [`crate::config::Config::admin`] defaults to `None`: no
//!   admin field configured means no admin listener, no admin routes, at
//!   all — `serve_with_admin` is only ever reached when it is `Some`.
//! - **Filesystem confinement.** An admin add would otherwise let an
//!   authenticated caller read any local file (`File` input, `@path` SDP) or
//!   write anywhere (DVR `archive_root`). [`crate::config::AdminSpec::allowed_roots`]
//!   confines all three when configured; empty leaves the admin caller's
//!   filesystem access unconfined, which is the documented (not accidental)
//!   default for a trusted operator.
//!
//! # Endpoints
//!
//! | Method | Path | |
//! | --- | --- | --- |
//! | `GET` | `/admin/routes` | List every route + live status. |
//! | `GET` | `/admin/routes/{name}` | One route's status, or `404`. |
//! | `POST` | `/admin/routes` | Add a route (JSON body: [`crate::config::Route`]). `409` if `name` already exists. |
//! | `DELETE` | `/admin/routes/{name}` | Remove a route (`404` if unknown). Stops its supervisor and drains — see `RouteRegistry::remove_route`. |
//! | `POST` | `/admin/reload` | Re-read the config file this process was started with and converge to it — see `RouteRegistry::reload`. |
//!
//! Every mutation is validated (`crate::config::Route::validate_standalone`)
//! before it is applied: a malformed `POST /admin/routes` body is rejected
//! whole (`400`), the route list is left exactly as it was.
//!
//! # Concurrency
//!
//! `RouteRegistry` holds every live route behind a `parking_lot::RwLock`,
//! mirroring [`crate::route::RouteHandle`]'s own `RwLock<HashMap<..>>`
//! program registry: many concurrent readers (every HTTP request against a
//! route that ISN'T being mutated) must never block on an admin operation
//! elsewhere. The lock is only ever held across synchronous work (building a
//! route's `Output`s and spawning its supervisor task is non-blocking —
//! `tokio::spawn` returns immediately) — **never across an `.await`**.
//! `RouteRegistry::remove_route`/`RouteRegistry::reload` follow a
//! two-phase shape for this reason: remove the entry (and rebuild the router
//! so new requests stop resolving it) under a brief write lock, THEN
//! `.await` that route's supervisor shutdown/drain with no lock held at all
//! — so a slow-to-drain route never stalls a concurrent `GET`/`POST`
//! against any other route.
//!
//! The axum [`Router`] serving media (manifests + resource routes, nested
//! per stream name — see [`super::router`]) is rebuilt whole on every
//! mutation and hot-swapped behind `RouteRegistry::router_slot` — an axum
//! `Router` is cheap to clone (internally reference-counted), so rebuilding
//! on the rare admin mutation and cloning-on-every-request
//! (`RouteRegistry::current_router`) is far cheaper than mutating a live
//! route tree in place, which axum's `matchit`-backed router does not
//! support at all (nests are fixed at build time — see [`super::router`]'s
//! own docs on the "multi-output nest collision" this same fact caused
//! elsewhere).
//!
//! # What an in-flight viewer sees on `DELETE`
//!
//! The moment `DELETE /admin/routes/{name}` returns, the media `Router` has
//! already been rebuilt without that route's nest — a *new* request for
//! `/{name}/...` 404s immediately, exactly like a name that was never
//! configured. A request that was already being served *from* that route
//! (an open LL-HLS blocking-reload long-poll, e.g.) is not aborted: its
//! `Arc<RouteHandle>`/`Trunk` stays alive (nothing holding an `Arc` to it is
//! forced to drop), so it completes normally against whatever media had
//! already landed — it just never sees a segment/part produced after the
//! ingest supervisor is told to stop. This is a graceful drain, not an
//! abrupt disconnect: no in-flight response is ever cut off mid-body.

use std::collections::HashMap;
use std::future::Future;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use axum::Json;
use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, FromRequest, Path as AxumPath, Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use broadcast_auth::{AuthResult, Verifier};
use tokio::sync::watch;
use tower::Service;

use crate::config::keys::{check_route, without_value};
use crate::config::{Config, Route};
use crate::output::{Output, OutputKind};
use crate::registry::SchemeRegistry;
use crate::route::RouteHandle;

use super::{AppState, HttpLimits, SUPERVISOR_SHUTDOWN_GRACE, StreamRoute, build_output};

/// Realm the admin API's mandatory `Verifier` challenges with — distinct
/// from [`super::OUTPUT_AUTH_REALM`] (which names the media output-auth
/// realm) since these are two independent credentials.
const ADMIN_AUTH_REALM: &str = "multimux-admin";

/// One live route's runtime state, as [`RouteRegistry`] tracks it: the
/// [`Route`] config it was built from (compared for equality on
/// [`RouteRegistry::reload`], and reported back by `GET /admin/routes`), the
/// serving state every request resolves against, and the handle needed to
/// stop its supervisor task on removal.
struct RouteRuntime {
    /// Assigned from [`RouteRegistry::next_generation`] when the runtime is spawned, so a
    /// reload can tell that the runtime registered under a name is a different one from the
    /// one it planned against.
    generation: u64,
    route: Route,
    store: Arc<RouteHandle>,
    outputs: Vec<Arc<dyn Output>>,
    /// The route's one shutdown token — cancels the ingest supervisor AND
    /// every push/WHEP egress task (SP1.4: one token, no `watch<bool>`).
    cancel: tokio_util::sync::CancellationToken,
    handle: tokio::task::JoinHandle<()>,
    push_handles: Vec<tokio::task::JoinHandle<()>>,
    push_status: Vec<Arc<crate::push::status::PushOutputStatus>>,
}

impl std::fmt::Debug for RouteRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RouteRuntime")
            .field("route", &self.route.name)
            .finish_non_exhaustive()
    }
}

/// A [`RouteRuntime`] that is *not yet installed in the registry*. Dropping
/// one — because a later step in the same `add_route`/`reload` failed, or a
/// panic unwound — cancels its push/WHEP tasks and aborts its supervisor, so
/// a half-built route can never leave a dialer or a bound listen port behind
/// (audit run 7, W6/A2). [`Self::into_installed`] disarms the rollback and
/// hands the runtime over, so an installed runtime is *not* torn down on
/// drop; the registry owns it from then on and tears it down via
/// [`drain_route`].
///
/// The runtime is held unconditionally (never behind an `Option`) and the
/// rollback lives in a separate [`RollbackGuard`] that owns only cancel/abort
/// handles, so `PendingRuntime` itself has no `Drop` and
/// [`Self::into_installed`] can consume it by value: "installed twice" and
/// "accessed after install" are unrepresentable (audit P2).
struct PendingRuntime {
    runtime: RouteRuntime,
    rollback: RollbackGuard,
}

/// The teardown half of a [`PendingRuntime`]: cancels the route's token and
/// aborts every task it spawned unless [`Self::disarm`]ed first.
struct RollbackGuard {
    cancel: tokio_util::sync::CancellationToken,
    aborts: Vec<tokio::task::AbortHandle>,
    statuses: Vec<Arc<crate::push::status::PushOutputStatus>>,
    armed: bool,
}

impl RollbackGuard {
    /// Consume the guard without tearing anything down.
    fn disarm(mut self) {
        self.armed = false;
    }
}

impl Drop for RollbackGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        self.cancel.cancel();
        for h in &self.aborts {
            h.abort();
        }
        for status in &self.statuses {
            status.retire();
        }
    }
}

impl PendingRuntime {
    fn new(runtime: RouteRuntime) -> Self {
        let mut aborts = vec![runtime.handle.abort_handle()];
        aborts.extend(runtime.push_handles.iter().map(|h| h.abort_handle()));
        PendingRuntime {
            rollback: RollbackGuard {
                cancel: runtime.cancel.clone(),
                aborts,
                statuses: runtime.push_status.clone(),
                armed: true,
            },
            runtime,
        }
    }

    /// The guarded runtime's store — for spawning push/WHEP outputs against
    /// it *before* the runtime is fully assembled (item 7).
    fn store(&self) -> Arc<RouteHandle> {
        Arc::clone(&self.runtime.store)
    }

    /// Attach the push/WHEP handles spawned against this guard's store.
    fn with_push_handles(
        mut self,
        handles: Vec<tokio::task::JoinHandle<()>>,
        status: Vec<Arc<crate::push::status::PushOutputStatus>>,
    ) -> Self {
        self.rollback.statuses.extend(status.iter().cloned());
        self.runtime.push_status.extend(status);
        self.rollback
            .aborts
            .extend(handles.iter().map(|h| h.abort_handle()));
        self.runtime.push_handles.extend(handles);
        self
    }

    /// Take the assembled runtime out (disarming the rollback) — used by
    /// [`RouteRegistry::spawn_route`], whose result the caller re-wraps.
    fn into_runtime(self) -> RouteRuntime {
        self.into_installed()
    }

    /// Take the runtime out for installation, disarming the rollback.
    fn into_installed(self) -> RouteRuntime {
        let PendingRuntime { runtime, rollback } = self;
        rollback.disarm();
        runtime
    }
}

/// Everything [`RouteRegistry`] needs to build/rebuild a route or the media
/// [`Router`] over it, gathered once at startup — process-wide settings that
/// [`RouteRegistry::reload`] does not change (see that method's own docs:
/// only `routes` are converged by reload, everything else needs a restart).
struct RegistryContext {
    /// A clone of the process's [`Config`] with `routes`/`admin` cleared —
    /// [`super::spawn_ingest`] reads `target_duration_secs`/`part_target`/
    /// `window_segments`/the ingest timeouts from it; `routes` and `admin`
    /// are ignored (kept empty so nothing accidentally reads a stale route
    /// list from here instead of [`RouteRegistry::inner`]).
    base_config: Config,
    scheme_registry: SchemeRegistry,
    http_limits: HttpLimits,
    output_auth: Option<Arc<Verifier>>,
    /// The one concurrency budget every router rebuild layers: its ordinary
    /// pool is shared across rebuilds (a new one per rebuild would double the
    /// effective bound while in-flight permits from the old pool drain), while
    /// [`super::router_with_budget`] re-keys only the per-route reload pools.
    budget: super::limit::BudgetLimitLayer,
    /// [`crate::config::AdminSpec::allowed_roots`], canonicalised once at
    /// startup: every route this registry spawns (an admin add, a reload, or
    /// a startup route) must keep its local paths inside these. Empty means
    /// unconfined.
    allowed_roots: Vec<std::path::PathBuf>,
}

/// A media [`Router`] and, for each route it serves, the token that fires when that route is
/// replaced or removed (see [`crate::route::RouteHandle::retire`]).
struct LiveRouter {
    router: Router,
    retire: HashMap<String, tokio_util::sync::CancellationToken>,
}

/// The shared, mutable heart of the runtime admin API: every live route,
/// behind a lock cheap enough to read on every admin request and mutate
/// rarely — see this module's own "Concurrency" docs.
pub(crate) struct RouteRegistry {
    ctx: RegistryContext,
    /// Serialises every registry **mutation** (`add_route`/`remove_route`/
    /// `reload`/`shutdown_all`, audit run 7, W6). Without it, two concurrent
    /// `POST /admin/routes`/`POST /admin/reload` calls each read a snapshot,
    /// build their runtime, then `insert` — the loser's `RouteRuntime` is
    /// silently overwritten and dropped with no `drain_route`, so its
    /// supervisor task detaches (still serving) and any listen port
    /// (RTMP/SRT/WHIP/TS-UDP/WHEP) stays bound forever. An async mutex, not
    /// a `std` one: the critical section awaits `drain_route` (which awaits
    /// the displaced supervisor's shutdown), so it must not block the
    /// executor thread.
    ///
    /// Only mutations take it; reads (`resolve`/`current_router`) stay
    /// lock-free against it, so admin traffic never blocks media serving.
    mutation_lock: tokio::sync::Mutex<()>,
    /// Source of [`RouteRuntime::generation`].
    next_generation: std::sync::atomic::AtomicU64,
    /// One lock per route name (lowercased, the same equivalence `add_route`
    /// uses for collisions), held for a route's whole add / remove / reload
    /// step **including** the drain of a displaced runtime and the archive
    /// scan. That ordering is what makes a route's archive sequence floor safe
    /// to compute outside [`Self::mutation_lock`]: an add of `X` scans the
    /// archive only after any earlier remove of `X` has fully drained (so the
    /// old runtime can write no more segments), and a slow scan of `X` holds
    /// `X`'s lock alone, never the registry-wide one. Always taken in sorted
    /// name order and before `mutation_lock`.
    name_locks: parking_lot::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    hooks: TestHooks,
    inner: parking_lot::RwLock<HashMap<String, RouteRuntime>>,
    /// The currently-active media [`Router`], rebuilt whole on every
    /// mutation (see this module's own docs) and read by
    /// [`DynamicMediaService`] once per accepted request. `ArcSwap` makes
    /// that read lock-free: a rebuild never blocks a request already in
    /// flight, and a request never takes a lock the rebuild path wants.
    router_slot: arc_swap::ArcSwap<LiveRouter>,
    /// The config file this process was loaded from, if any — `None` when
    /// the embedding caller built its [`Config`] in memory (e.g.
    /// `Server` directly): [`Self::reload`] has nothing to
    /// re-read in that case and fails clearly rather than silently no-oping.
    config_path: Option<PathBuf>,
}

impl RouteRegistry {
    /// Builds an empty registry (no routes yet) and its (empty) initial
    /// media router — [`serve_with_admin`] populates it via [`Self::add_route`]
    /// immediately after, one call per `config.routes` entry, exactly like a
    /// live `POST /admin/routes` would.
    fn new(ctx: RegistryContext, config_path: Option<PathBuf>) -> Arc<Self> {
        let registry = Arc::new(RouteRegistry {
            ctx,
            mutation_lock: tokio::sync::Mutex::new(()),
            next_generation: std::sync::atomic::AtomicU64::new(0),
            name_locks: parking_lot::Mutex::new(HashMap::new()),
            #[cfg(all(test, feature = "whip", feature = "whep"))]
            hooks: TestHooks::default(),
            inner: parking_lot::RwLock::new(HashMap::new()),
            router_slot: arc_swap::ArcSwap::from_pointee(LiveRouter {
                router: Router::new(),
                retire: HashMap::new(),
            }),
            config_path,
        });
        registry.rebuild_router();
        registry
    }

    /// Take the per-name lock of every name in `names`, in sorted order.
    async fn lock_names<'a>(
        &self,
        names: impl IntoIterator<Item = &'a str>,
    ) -> Vec<tokio::sync::OwnedMutexGuard<()>> {
        let mut keys: Vec<String> = names.into_iter().map(str::to_lowercase).collect();
        keys.sort_unstable();
        keys.dedup();
        let locks: Vec<Arc<tokio::sync::Mutex<()>>> = {
            let mut table = self.name_locks.lock();
            table.retain(|_, lock| Arc::strong_count(lock) > 1);
            keys.iter()
                .map(|key| Arc::clone(table.entry(key.clone()).or_default()))
                .collect()
        };
        let mut held = Vec::with_capacity(locks.len());
        for lock in locks {
            held.push(lock.lock_owned().await);
        }
        held
    }

    #[cfg(all(test, feature = "whip", feature = "whep"))]
    fn name_lock_count(&self) -> usize {
        self.name_locks.lock().len()
    }

    /// The highest sequence number `route`'s DVR archive already holds. Callers
    /// hold the route's name lock, not [`Self::mutation_lock`]. See
    /// [`archives_of`].
    async fn archives(&self, route: &Route) -> crate::Result<crate::dvr::ArchiveStart> {
        #[cfg(all(test, feature = "whip", feature = "whep"))]
        self.hooks.wait_floor_gate(&route.name).await;
        let archives = archives_of(route).await?;
        #[cfg(all(test, feature = "whip", feature = "whep"))]
        self.hooks.log(format!("floor:{}", route.name));
        Ok(archives)
    }

    fn check_name_free(&self, route: &Route) -> crate::Result<()> {
        // Exact-name collision, plus a case-insensitive one (audit run 7,
        // A4): two names differing only in case share one DVR archive
        // directory on a case-insensitive filesystem, and the router nests
        // them under distinct URL segments, which is confusing and wrong.
        let key = route.name.to_lowercase();
        let inner = self.inner.read();
        if inner.contains_key(&route.name) || inner.keys().any(|k| k.to_lowercase() == key) {
            return Err(crate::MultimuxError::RouteExists {
                name: route.name.clone(),
            });
        }
        Ok(())
    }

    fn streams_snapshot(&self) -> HashMap<String, StreamRoute> {
        self.inner
            .read()
            .iter()
            .map(|(name, rt)| (name.clone(), (Arc::clone(&rt.store), rt.outputs.clone())))
            .collect()
    }

    /// Builds the media [`Router`] over exactly `streams`. Pure: touches no
    /// registry state, so [`Self::add_route`] can build the *prospective*
    /// router (current routes plus a not-yet-inserted one) and only commit it
    /// once it is known to have succeeded (audit run 7, W5 — a router build
    /// panics on e.g. a `Custom` output mounting an overlapping path, and
    /// `add_route` must not have already mutated the registry when it does).
    fn build_router(&self, streams: HashMap<String, StreamRoute>) -> LiveRouter {
        let retire = streams
            .iter()
            .map(|(name, (store, _))| (name.clone(), store.retired_token()))
            .collect();
        let mut app_state = AppState::new(streams).with_limits(self.ctx.http_limits);
        if let Some(verifier) = &self.ctx.output_auth {
            app_state = app_state.with_output_auth(Arc::clone(verifier));
        }
        // The concurrency bound (and the ops/reload budgets) is applied
        // inside `router_with_budget` itself, over this registry's one shared
        // budget, so the ordinary pool survives the rebuild.
        LiveRouter {
            router: super::router_with_budget(Arc::new(app_state), self.ctx.budget.clone()),
            retire,
        }
    }

    /// Rebuilds the whole media [`Router`] from the current route set and
    /// hot-swaps it into [`Self::router_slot`] — see this module's own
    /// "Concurrency" docs for why a whole rebuild (rather than an in-place
    /// edit, which axum's router does not support) is the right cost to pay
    /// here.
    fn rebuild_router(&self) {
        let new_router = self.build_router(self.streams_snapshot());
        self.router_slot.store(std::sync::Arc::new(new_router));
    }

    /// The active router together with the retire tokens of the routes it serves, read as one
    /// snapshot (so a request never pairs a router with the token of a different route set).
    fn live_router(&self) -> Arc<LiveRouter> {
        self.router_slot.load_full()
    }

    /// Builds `route`'s [`Output`]s and spawns its supervised ingest task —
    /// the same two steps [`super::Server`]'s own per-route
    /// loop performs, pulled out so [`Self::add_route`]/[`Self::reload`]
    /// share exactly one implementation. Does not touch [`Self::inner`] or
    /// rebuild the router — callers do that once they decide to keep the
    /// result.
    ///
    /// `archives` is what the async caller read of the route's DVR archives
    /// ([`archives_of`]).
    fn spawn_route(
        &self,
        route: &Route,
        archives: crate::dvr::ArchiveStart,
        continues: Option<&RouteHandle>,
    ) -> crate::Result<RouteRuntime> {
        crate::config::check_route_paths(&self.ctx.allowed_roots, route)?;
        let outputs: Vec<Arc<dyn Output>> = route
            .outputs
            .iter()
            // `!k.is_whep()` as well as `!k.is_push()` — the startup path in
            // `origin::mod` filters both, and this one did not. A WHEP output
            // survived to `build_output`, which hits `unreachable!()` because
            // WHEP is driven by its own listen socket rather than an
            // `Arc<dyn Output>`. `add_route` holds the registry WRITE LOCK
            // across this call, so the unwind poisoned the lock and every
            // later admin op and router rebuild panicked on
            // `.expect("...poisoned")` — one request, permanent admin lockout.
            .filter(|k| !k.is_push() && !k.is_whep())
            .map(|k| {
                build_output(
                    k,
                    &self.ctx.base_config.playlist_name,
                    &self.ctx.scheme_registry,
                )
            })
            .collect::<crate::Result<Vec<_>>>()?;
        let store = super::route_handle_for(route, &self.ctx.base_config, archives);
        if let Some(old) = continues {
            store.continue_from(old);
        }
        let route_cancel = tokio_util::sync::CancellationToken::new();
        // Spawn the FALLIBLE ingest task first (audit run 7, A2): it is the
        // only step here that can return `Err` (an unknown `Custom` tag, or a
        // factory that returns `Err`). Doing it after the push/WHEP spawns
        // meant an `Err` dropped their handles without cancelling them, so a
        // push dialer kept dialling and a WHEP listener kept its port bound
        // forever, for a route that was never installed.
        let handle = super::spawn_ingest(
            route,
            Arc::clone(&store),
            &self.ctx.base_config,
            &self.ctx.scheme_registry,
            route_cancel.clone(),
        )?;
        // Guard the ingest handle BEFORE spawning push/WHEP (item 7): if
        // either spawn panics (a `Custom` output factory, say), the guard's
        // Drop aborts the ingest task too, so a half-built route cannot leak
        // a running supervisor. `push_cancel` is shared, so it is created
        // and installed before the spawns as well.
        let push_cancel = route_cancel.clone();
        let guarded = PendingRuntime::new(RouteRuntime {
            generation: self
                .next_generation
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            route: route.clone(),
            store,
            outputs,
            cancel: route_cancel,
            handle,
            push_handles: Vec::new(),
            push_status: Vec::new(),
        });

        let (mut push_handles, push_status) =
            super::spawn_push_outputs(route, guarded.store(), &push_cancel)?;
        // Audit run 7, W6: the startup path (`Server`) spawns
        // WHEP egress here too, but this admin path never did — so with the
        // admin API enabled (every startup route goes through `add_route`)
        // a route's `whep` output was silently never started. Spawn it, and
        // fold its handles into the same cancellation/abort group as push.
        push_handles.extend(super::spawn_whep_outputs(
            route,
            guarded.store(),
            &push_cancel,
            self.ctx.output_auth.clone(),
            &self.ctx.base_config,
        ));
        Ok(guarded
            .with_push_handles(push_handles, push_status)
            .into_runtime())
    }

    /// `POST /admin/routes`: validates `route`, rejects a duplicate `name`
    /// with [`crate::MultimuxError::RouteExists`] (`409` — the existing
    /// route is left completely untouched), otherwise builds and spawns it
    /// and rebuilds the media router so it starts serving immediately.
    ///
    /// Serialised by [`Self::mutation_lock`] (audit run 7, W6) and — the
    /// plugin-factory point (W2) — `spawn_route`, which invokes a `Custom`
    /// input/output factory, runs with **no registry lock held**, so a
    /// panicking factory can neither poison `inner` into a permanent admin
    /// lockout nor block a concurrent reader.
    pub(crate) async fn add_route(&self, route: Route) -> crate::Result<RouteStatus> {
        crate::config::check_route_paths(&self.ctx.allowed_roots, &route)?;
        route.validate_standalone(&self.ctx.base_config.playlist_name)?;
        let _name = self.lock_names([route.name.as_str()]).await;
        self.check_name_free(&route)?;
        let archives = self.archives(&route).await?;
        let _guard = self.mutation_lock.lock().await;
        self.check_name_free(&route)?;
        let runtime = self.spawn_route(&route, archives, None)?;
        let status = RouteStatus::from_runtime(&runtime);
        // The runtime is NOT installed yet. Wrap it so any early return or
        // unwind from here on cancels its push/WHEP tasks and aborts its
        // supervisor (audit run 7, A2) — a route that never reaches the
        // registry must not leave a dialer or a bound port behind.
        let pending = PendingRuntime::new(runtime);

        // Build-before-insert (audit run 7, W5/A1): `Router::merge`/`nest`
        // can PANIC (a `Custom` output mounting an overlapping path, e.g.),
        // and `rebuild_router` builds from whatever is in `inner`. Building
        // the prospective router — the current snapshot PLUS this route —
        // *before* inserting means a panic here happens with `inner`
        // untouched: nothing is registered, and the `PendingRuntime` guard
        // tears the half-built route down as it unwinds. Built inside
        // `catch_unwind` so the panic becomes a clean `500` for this one
        // request rather than poisoning anything or leaving a route that
        // every later rebuild also panics on.
        let prospective = {
            let mut streams = self.streams_snapshot();
            streams.insert(
                route.name.clone(),
                (
                    Arc::clone(&pending.runtime.store),
                    pending.runtime.outputs.clone(),
                ),
            );
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.build_router(streams)))
        };
        let new_router = match prospective {
            Ok(router) => router,
            Err(_) => {
                tracing::error!(
                    route = %route.name,
                    "building the router for a new route panicked; the route was not added"
                );
                return Err(crate::config::invalid(
                    crate::error::ConfigField::Routes,
                    format!(
                        "route {:?} could not be mounted (its outputs produce a conflicting  \
                        router path)",
                        route.name
                    ),
                ));
            }
        };

        // Commit: install the router and the runtime together.
        let runtime = pending.into_installed();
        self.router_slot.store(std::sync::Arc::new(new_router));
        let displaced = {
            let mut guard = self.inner.write();
            guard.insert(route.name.clone(), runtime)
        };
        // A concurrent insert (or a reload) could not have raced us — the
        // mutation lock is held — so a displaced runtime here is defensive
        // only. Drain it anyway: dropping a `RouteRuntime` without draining
        // leaks its supervisor task and listen ports (W6).
        if let Some(old) = displaced {
            tracing::warn!(
                route = %route.name,
                "add_route displaced an existing runtime; draining it"
            );
            drain_route(old).await;
        }
        Ok(status)
    }

    /// `DELETE /admin/routes/{name}`: `404` (`RouteNotFound`) if unknown.
    /// Otherwise removes it from the registry and rebuilds the router
    /// *before* awaiting anything — new requests for `name` 404 immediately
    /// — then drains its supervisor task with no lock held (see this
    /// module's own "Concurrency" and "What an in-flight viewer sees" docs),
    /// and finishes its DVR recorders: each closes its open period, and the
    /// route's archives are pruned to their retention limits.
    pub(crate) async fn remove_route(&self, name: &str) -> crate::Result<()> {
        let _name = self.lock_names([name]).await;
        let runtime = {
            let _guard = self.mutation_lock.lock().await;
            let removed = {
                let mut guard = self.inner.write();
                guard.remove(name)
            };
            let Some(runtime) = removed else {
                return Err(crate::MultimuxError::RouteNotFound {
                    name: name.to_string(),
                });
            };
            self.rebuild_router();
            runtime.store.retire();
            runtime
        };
        // The registry-wide lock is released; the name lock is held until the
        // drain finishes, so an add of this name cannot read the archive floor
        // while the old runtime can still write to the archive.
        #[cfg(all(test, feature = "whip", feature = "whep"))]
        self.hooks.wait_drain_gate(name).await;
        let store = Arc::clone(&runtime.store);
        drain_route(runtime).await;
        store.finish_dvr().await;
        // After the drain: the supervisor's own last gauge update cannot race
        // this one back to `1` (audit r07-O5).
        super::supervisor::record_route_removed(name);
        #[cfg(all(test, feature = "whip", feature = "whep"))]
        self.hooks.log(format!("drained:{name}"));
        Ok(())
    }

    /// `GET /admin/routes`.
    pub(crate) fn list_routes(&self) -> Vec<RouteStatus> {
        self.inner
            .read()
            .values()
            .map(RouteStatus::from_runtime)
            .collect()
    }

    /// `GET /admin/routes/{name}`.
    pub(crate) fn get_route(&self, name: &str) -> Option<RouteStatus> {
        self.inner.read().get(name).map(RouteStatus::from_runtime)
    }

    fn report(&self, status: RouteStatus) -> RouteReport {
        let (recording_error, source_error) = self
            .inner
            .read()
            .get(&status.name)
            .map(|runtime| {
                (
                    runtime.store.recording_error(),
                    runtime.store.source_error(),
                )
            })
            .unwrap_or_default();
        RouteReport {
            status,
            recording_error,
            source_error,
        }
    }

    /// `POST /admin/reload`: re-reads [`Self::config_path`] and converges the
    /// live route set to it — added/removed/changed routes are applied,
    /// but **a route whose [`Route`] is byte-for-byte unchanged is never
    /// restarted** (compared via [`Route`]'s `PartialEq`, which walks the
    /// whole `input`/`outputs` tree) — this is the property that
    /// distinguishes reload from "restart with extra steps"; see
    /// [`RouteStatus::created_at_unix_nanos`], which stays identical for an
    /// unchanged route across a reload and changes for anything add/restart
    /// touches.
    ///
    /// Every route this reload would add or restart is validated **and**
    /// built (its `Output`s constructed, its supervisor spawned) before any
    /// of them are inserted into the live registry, or any currently-live
    /// route is removed — a malformed or unbuildable route anywhere in the
    /// file aborts the whole reload with no mutation at all. If a *later*
    /// route in the same batch fails to build after an *earlier* one in the
    /// same batch already spawned its supervisor task (that spawn cannot
    /// itself be undone — `tokio::spawn` doesn't roll back), every runtime
    /// built so far in this batch is torn down immediately (never inserted,
    /// so no request could ever have reached it) rather than left running
    /// detached.
    ///
    /// A reload is validated as a WHOLE by `Config::validate` (which rejects
    /// two route names differing only in case), so the `Cam1`/`cam1` pair a
    /// live registry could briefly hold mid-reload cannot arise from a
    /// reloaded file: either the file is rejected outright (leaving the
    /// existing registry untouched) or it contains no such pair. The live
    /// registry itself also rejects a case-insensitive duplicate at
    /// `add_route`.
    pub(crate) async fn reload(&self) -> crate::Result<ReloadSummary> {
        let Some(path) = self.config_path.clone() else {
            return Err(crate::config::invalid(
                crate::error::ConfigField::AdminReload,
                "no config file path known for this process (config was not loaded via \
                         a `serve_config_file*` entry point)",
            ));
        };
        let new_config = Config::from_json_file(&path)?;
        let (_names, global, plan, added_archives) = loop {
            let plan = self.plan_reload(&new_config);
            for route in plan.added.iter().chain(&plan.changed) {
                crate::config::check_route_paths(&self.ctx.allowed_roots, route)?;
            }
            let names = self
                .lock_names(plan.touched().iter().map(String::as_str))
                .await;
            let mut added_archives = Vec::with_capacity(plan.added.len());
            for route in &plan.added {
                added_archives.push(self.archives(route).await?);
            }
            let global = self.mutation_lock.lock().await;
            // The registry may have changed while the locks were being taken: a route this
            // reload did not lock was added or removed, or a route it did plan was added,
            // replaced or removed (each runtime carries a generation, so a name whose
            // runtime is a different one now is noticed even when the set of names is the
            // same). Plan again against what is there now.
            if self.plan_reload(&new_config).state == plan.state {
                break (names, global, plan, added_archives);
            }
        };
        let ReloadPlan {
            added: added_routes,
            changed: changed_routes,
            removed: removed_names,
            unchanged: unchanged_names,
            ..
        } = plan;

        // Validate every to-add/to-restart route BEFORE building any of
        // them (side-effect-free, so a failure here needs no rollback at
        // all).
        for route in added_routes.iter().chain(changed_routes.iter()) {
            route.validate_standalone(&self.ctx.base_config.playlist_name)?;
        }

        // A changed route's old runtime is drained BEFORE its archive floor is read and its
        // replacement is spawned: until the old runtime has stopped it can still write
        // segments, and a floor read (or a replacement started) earlier could number below
        // them. The retired routes are kept so that a failure further down puts them back.
        let mut retired: Vec<(Route, RouteRuntime)> = Vec::new();
        {
            let mut guard = self.inner.write();
            for route in &changed_routes {
                if let Some(runtime) = guard.remove(&route.name) {
                    retired.push((runtime.route.clone(), runtime));
                }
            }
        }
        let (retired_routes, retired_runtimes): (Vec<Route>, Vec<RouteRuntime>) =
            retired.into_iter().unzip();
        let retired_stores: Vec<Arc<RouteHandle>> = retired_runtimes
            .iter()
            .map(|runtime| Arc::clone(&runtime.store))
            .collect();
        futures_util::future::join_all(retired_runtimes.into_iter().map(drain_route)).await;
        let mut archives = added_archives;
        for (route, old_store) in changed_routes.iter().zip(&retired_stores) {
            // Above what the old runtime showed as well as above the archive, so a client's
            // `_HLS_msn` for this route keeps its meaning on the replacement.
            let mut found = self.archives(route).await?;
            found.floors =
                crate::dvr::merge_floors(found.floors, &old_store.media_sequence_floors());
            archives.push(found);
        }

        // Build (and spawn) every to-add/to-restart route. Each built runtime is held in a
        // `PendingRuntime` guard, so an `Err` from a later route in this batch (or an
        // unwinding panic) drops the earlier ones and, through their `Drop`, cancels their
        // push/WHEP tasks and aborts their supervisors. The changed routes' old runtimes are
        // already drained, so on a failure they are started again from their old
        // configuration (`restore_retired`): a failed reload leaves the same routes running.
        let mut prepared: Vec<(Route, PendingRuntime)> = Vec::new();
        // An added route continues nothing; a changed one continues the runtime it replaces.
        let continues = std::iter::repeat_n(None, added_routes.len())
            .chain(retired_stores.iter().map(|store| Some(store.as_ref())));
        for ((route, archives), continues) in added_routes
            .iter()
            .chain(changed_routes.iter())
            .zip(archives)
            .zip(continues)
        {
            match self.spawn_route(route, archives, continues) {
                Ok(runtime) => prepared.push((route.clone(), PendingRuntime::new(runtime))),
                Err(e) => {
                    drop(prepared);
                    self.restore_retired(&retired_routes, &retired_stores).await;
                    return Err(e);
                }
            }
        }

        // Build the prospective router (current set minus removals/restarts,
        // plus the newly prepared routes) BEFORE mutating `inner`, so a
        // router-build panic leaves the live registry untouched (W5/A1).
        let prospective = {
            let mut streams = self.streams_snapshot();
            for name in removed_names
                .iter()
                .chain(changed_routes.iter().map(|r| &r.name))
            {
                streams.remove(name);
            }
            for (route, pending) in &prepared {
                let runtime = &pending.runtime;
                streams.insert(
                    route.name.clone(),
                    (Arc::clone(&runtime.store), runtime.outputs.clone()),
                );
            }
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.build_router(streams)))
        };
        let new_router = match prospective {
            Ok(router) => router,
            Err(_) => {
                tracing::error!(
                    "building the router for a reloaded configuration panicked; no changes applied"
                );
                drop(prepared);
                self.restore_retired(&retired_routes, &retired_stores).await;
                return Err(crate::config::invalid(
                    crate::error::ConfigField::Routes,
                    "the reloaded routes could not be mounted (a conflicting router path)",
                ));
            }
        };

        let removed_runtimes: Vec<RouteRuntime> = {
            let mut guard = self.inner.write();
            let mut removed_runtimes = Vec::new();
            for name in removed_names
                .iter()
                .chain(changed_routes.iter().map(|r| &r.name))
            {
                if let Some(rt) = guard.remove(name) {
                    removed_runtimes.push(rt);
                }
            }
            for (route, pending) in prepared {
                guard.insert(route.name.clone(), pending.into_installed());
            }
            removed_runtimes
        };
        self.router_slot.store(std::sync::Arc::new(new_router));
        // Every request parked on a store this reload replaced or removed is woken and served
        // again by the router that is live now (the replacement, or a 404 when the name is gone).
        for store in retired_stores
            .iter()
            .chain(removed_runtimes.iter().map(|runtime| &runtime.store))
        {
            store.retire();
        }
        drop(global);

        futures_util::future::join_all(removed_runtimes.into_iter().map(drain_route)).await;
        // Routes that are gone for good (a *changed* route was replaced by a
        // new runtime that reports its own state) must not stay `up`.
        for name in &removed_names {
            super::supervisor::record_route_removed(name);
        }

        Ok(ReloadSummary::new(
            added_routes.into_iter().map(|r| r.name).collect(),
            removed_names,
            changed_routes.into_iter().map(|r| r.name).collect(),
            unchanged_names,
        ))
    }

    /// What reloading `new_config` would add, restart, remove and leave alone,
    /// against the registry as it is now.
    fn plan_reload(&self, new_config: &Config) -> ReloadPlan {
        let (current, generations): (
            std::collections::BTreeMap<String, Route>,
            HashMap<String, u64>,
        ) = {
            let inner = self.inner.read();
            (
                inner
                    .iter()
                    .map(|(name, rt)| (name.clone(), rt.route.clone()))
                    .collect(),
                inner
                    .iter()
                    .map(|(name, rt)| (name.clone(), rt.generation))
                    .collect(),
            )
        };
        let new_by_name: HashMap<&str, &Route> = new_config
            .routes
            .iter()
            .map(|r| (r.name.as_str(), r))
            .collect();
        let mut plan = ReloadPlan::default();
        for name in current.keys() {
            if !new_by_name.contains_key(name.as_str()) {
                plan.removed.push(name.clone());
            }
        }
        for route in &new_config.routes {
            match current.get(&route.name) {
                None => plan.added.push(route.clone()),
                Some(existing) if existing == route => plan.unchanged.push(route.name.clone()),
                Some(_) => plan.changed.push(route.clone()),
            }
        }
        plan.state = plan
            .touched()
            .into_iter()
            .map(|name| {
                let generation = generations.get(&name).copied();
                (name, generation)
            })
            .collect();
        plan
    }

    /// Starts again, from their old configuration, the routes a failed reload had already
    /// stopped, and rebuilds the router around them. A route that cannot be started again is
    /// logged and left out of the registry.
    async fn restore_retired(&self, routes: &[Route], stores: &[Arc<RouteHandle>]) {
        for (route, store) in routes.iter().zip(stores) {
            let archives = match archives_of(route).await {
                Ok(mut found) => {
                    found.floors =
                        crate::dvr::merge_floors(found.floors, &store.media_sequence_floors());
                    found
                }
                Err(e) => {
                    tracing::error!(
                        route = %route.name,
                        error = %e,
                        "admin: a failed reload could not read a stopped route's archive floor; \
                         it was not started again"
                    );
                    continue;
                }
            };
            match self.spawn_route(route, archives, Some(store)) {
                Ok(runtime) => {
                    self.inner.write().insert(
                        route.name.clone(),
                        PendingRuntime::new(runtime).into_installed(),
                    );
                }
                Err(e) => tracing::error!(
                    route = %route.name,
                    error = %e,
                    "admin: a failed reload could not start a stopped route again"
                ),
            }
        }
        self.rebuild_router();
        for store in stores {
            store.retire();
        }
    }

    /// Tears down every currently-registered route's supervisor task, in
    /// orderly fashion (mirrors `Server`'s own final loop) —
    /// called once, from [`serve_with_admin`]'s own shutdown path.
    async fn shutdown_all(&self) {
        let _guard = self.mutation_lock.lock().await;
        let all: Vec<RouteRuntime> = {
            let mut guard = self.inner.write();
            guard.drain().map(|(_, rt)| rt).collect()
        };
        futures_util::future::join_all(all.into_iter().map(|runtime| async move {
            let store = Arc::clone(&runtime.store);
            drain_route(runtime).await;
            store.finish_dvr().await;
        }))
        .await;
    }
}

/// The difference between the live registry and a reloaded configuration.
#[derive(Default)]
struct ReloadPlan {
    added: Vec<Route>,
    changed: Vec<Route>,
    removed: Vec<String>,
    unchanged: Vec<String>,
    /// Each touched name with the generation of the runtime registered under it when the
    /// plan was made (`None` when none was): two plans over the same names are the same plan
    /// only if every one of them is the same runtime.
    state: Vec<(String, Option<u64>)>,
}

impl ReloadPlan {
    /// The names a reload of this plan changes, sorted: the ones whose locks it
    /// needs.
    fn touched(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .added
            .iter()
            .chain(self.changed.iter())
            .map(|route| route.name.clone())
            .chain(self.removed.iter().cloned())
            .collect();
        names.sort_unstable();
        names
    }
}

/// Test-only gates and an event log, so a test can hold a route's archive scan
/// or drain open and observe the order the registry did things in.
#[cfg(all(test, feature = "whip", feature = "whep"))]
#[derive(Default)]
struct TestHooks {
    floor_gates: parking_lot::Mutex<HashMap<String, Arc<tokio::sync::Notify>>>,
    drain_gates: parking_lot::Mutex<HashMap<String, Arc<tokio::sync::Notify>>>,
    log: parking_lot::Mutex<Vec<String>>,
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
impl TestHooks {
    fn gate(
        map: &parking_lot::Mutex<HashMap<String, Arc<tokio::sync::Notify>>>,
        name: &str,
    ) -> Arc<tokio::sync::Notify> {
        Arc::clone(map.lock().entry(name.to_string()).or_default())
    }

    async fn wait_floor_gate(&self, name: &str) {
        if self.floor_gates.lock().contains_key(name) {
            Self::gate(&self.floor_gates, name).notified().await;
        }
    }

    async fn wait_drain_gate(&self, name: &str) {
        if self.drain_gates.lock().contains_key(name) {
            Self::gate(&self.drain_gates, name).notified().await;
        }
    }

    fn log(&self, event: String) {
        self.log.lock().push(event);
    }
}

/// Signals `runtime`'s supervisor task to stop and waits (bounded by
/// [`super::SUPERVISOR_SHUTDOWN_GRACE`]) for it to return on its own,
/// aborting it if it doesn't — the same bounded-drain shape
/// `Server`'s final loop applies to every route at process
/// shutdown, applied here to exactly one route at a time so
/// [`RouteRegistry::remove_route`]/[`RouteRegistry::reload`] never hold a
/// lock across it (see this module's own "Concurrency" docs).
async fn drain_route(runtime: RouteRuntime) {
    runtime.cancel.cancel();
    super::join_supervisor(runtime.handle, "admin: route supervisor").await;
    for h in runtime.push_handles {
        super::join_supervisor(h, "admin: push task").await;
    }
    for status in &runtime.push_status {
        status.retire();
    }
}

/// One route's admin-visible status — `GET /admin/routes`/`GET
/// /admin/routes/{name}`'s response body. Reuses [`OutputKind`] (already
/// `Serialize`) verbatim rather than inventing a second output-kind
/// encoding; never includes the raw [`Route`] (which may embed
/// `InputSpec`/`AuthSpec` credentials — `Route`/`InputSpec`/`AuthSpec` are
/// deliberately `Deserialize`-only, never `Serialize`, so this can't
/// accidentally leak one).
#[derive(Debug, serde::Serialize)]
pub struct RouteStatus {
    /// Served stream name.
    pub name: String,
    /// A stable, lowercase token naming [`Route::input`]'s kind (`"rtsp"`,
    /// `"rtp"`, `"ts_udp"`, `"ts_http"`, `"srt"`, `"hls_pull"`,
    /// `"dash_pull"`, `"smooth_pull"`, `"rtmp"`, or `"custom"`) — never the
    /// input's own fields (which may carry a credential).
    pub input_kind: &'static str,
    /// This route's configured outputs. Serialized without a secret: a push
    /// URL as `scheme://host[:port]/<redacted>`, a passphrase, a login and a
    /// plug-in's `params` as `***`.
    pub outputs: Vec<OutputKind>,
    /// This route's current [`crate::route::HealthState`], as its
    /// [`crate::route::RouteHandle::health`] label
    /// ([`crate::route::HealthState::name`]).
    pub health: String,
    /// The typed error that failed this route's output
    /// ([`crate::route::RouteHandle::output_error`]), e.g. HEVC delivered to
    /// a `ts_hls` output, or why a `whep` output cannot listen; `null` while the output is healthy.
    pub output_error: Option<String>,
    /// `"fell_back"` or `"awaiting"` once a `ts_hls` output passed its IDR-wait
    /// bound without an IDR picture
    /// ([`crate::route::RouteHandle::ts_idr_status`]); `null` while the output
    /// is IDR-aligned.
    pub ts_hls_idr: Option<&'static str>,
    /// The RTSP version an `rtsp` input last chose for its connection, why, and whether it is
    /// a downgrade ([`crate::route::RouteHandle::rtsp_version`]); `null` for other inputs and
    /// before the first connection chose.
    pub rtsp_version: Option<RtspVersionReport>,
    /// Unix timestamp (**nanoseconds**) this route's [`RouteHandle`] was
    /// constructed — [`crate::route::RouteHandle::created_at`]. The proof
    /// that `RouteRegistry::reload` left an *unchanged* route's serving
    /// state completely alone: it is the same `RouteHandle`, so this value
    /// is identical before and after the reload, while an added or
    /// restarted route gets a new, later one. Nanosecond (not
    /// whole-second) resolution deliberately: two `RouteHandle`s built
    /// microseconds apart (as an add-then-reload-immediately test would)
    /// must compare unequal, not coincidentally round to the same second.
    pub created_at_unix_nanos: u128,
    /// One entry per push output (`srt_push`, `rtmp_push`, `rtsp_push`,
    /// `udp_push`, `dashif_cmaf_push`, `dashif_push`) of this route, in
    /// configuration order: the same state, counts and last error the
    /// `multimux_push_output_*` metrics carry. Empty for a route without
    /// push outputs.
    pub push_outputs: Vec<crate::push::status::PushOutputReport>,
}

/// The RTSP version an `rtsp` input chose, in [`RouteStatus`].
#[derive(Debug, serde::Serialize)]
#[non_exhaustive]
pub struct RtspVersionReport {
    /// `"RTSP/1.0"` or `"RTSP/2.0"`.
    pub version: &'static str,
    /// Why the connection plays in it.
    pub reason: &'static str,
    /// Whether the input preferred RTSP 2.0 and the connection plays in 1.0.
    pub downgrade: bool,
}

impl From<crate::route::RtspVersionStatus> for RtspVersionReport {
    fn from(status: crate::route::RtspVersionStatus) -> Self {
        Self {
            version: status.version,
            reason: status.reason,
            downgrade: status.downgrade,
        }
    }
}

impl RouteStatus {
    fn from_runtime(rt: &RouteRuntime) -> Self {
        RouteStatus {
            name: rt.route.name.clone(),
            input_kind: input_kind_name(&rt.route.input),
            outputs: rt.route.outputs.clone(),
            health: rt.store.health().name().to_string(),
            output_error: rt.store.output_error(),
            ts_hls_idr: rt.store.ts_idr_status().map(|status| status.name()),
            rtsp_version: rt.store.rtsp_version().map(RtspVersionReport::from),
            created_at_unix_nanos: rt
                .store
                .created_at()
                .as_nanosecond()
                .try_into()
                .unwrap_or(0),
            push_outputs: rt.push_status.iter().map(|s| s.report()).collect(),
        }
    }
}

/// The response body for one route: its [`RouteStatus`], why it is not
/// recorded and why its source does not deliver.
#[derive(serde::Serialize)]
struct RouteReport {
    #[serde(flatten)]
    status: RouteStatus,
    /// [`RouteHandle::recording_error`]; `null` for a route that records
    /// every program or has no DVR.
    recording_error: Option<String>,
    /// [`RouteHandle::source_error`]; `null` while the source delivers.
    source_error: Option<String>,
}

/// The admin JSON token of an input kind — also the damage metric's `source`
/// label, so the two cannot drift.
pub(crate) fn input_kind_name(input: &crate::config::InputSpec) -> &'static str {
    use crate::config::InputSpec::*;
    match input {
        Rtsp { .. } => "rtsp",
        Rtp { .. } => "rtp",
        TsUdp { .. } => "ts_udp",
        TsHttp { .. } => "ts_http",
        HlsPull { .. } => "hls_pull",
        DashPull { .. } => "dash_pull",
        SmoothPull { .. } => "smooth_pull",
        Rtmp { .. } => "rtmp",
        #[cfg(feature = "whip")]
        Whip { .. } => "whip",
        DashifIngest { .. } => "dashif_ingest",
        DashifInterface2 { .. } => "dashif_interface2",
        Srt { .. } => "srt",
        Custom { .. } => "custom",
        File { .. } => "file",
    }
}

/// `POST /admin/reload`'s response body — which route names were added,
/// removed, changed (same name, different config — restarted), or left
/// completely alone. The server builds it; a consumer only reads it.
#[derive(Debug, serde::Serialize)]
#[non_exhaustive]
pub struct ReloadSummary {
    /// Route names present in the reloaded file but not the running set.
    pub added: Vec<String>,
    /// Route names present in the running set but not the reloaded file.
    pub removed: Vec<String>,
    /// Route names present in both, with a different [`Route`] config —
    /// restarted (old instance drained, new one spawned).
    pub changed: Vec<String>,
    /// Route names present in both with byte-for-byte identical [`Route`]
    /// config — **left running, never restarted**.
    pub unchanged: Vec<String>,
}

impl ReloadSummary {
    /// The four name lists a reload reports, as it computed them.
    fn new(
        added: Vec<String>,
        removed: Vec<String>,
        changed: Vec<String>,
        unchanged: Vec<String>,
    ) -> Self {
        Self {
            added,
            removed,
            changed,
            unchanged,
        }
    }
}

#[derive(Debug, serde::Serialize)]
struct ErrorBody {
    error: String,
}

fn error_response(status: StatusCode, message: String) -> Response {
    (status, Json(ErrorBody { error: message })).into_response()
}

fn status_for_error(e: &crate::MultimuxError) -> StatusCode {
    match e {
        crate::MultimuxError::RouteExists { .. } => StatusCode::CONFLICT,
        crate::MultimuxError::RouteNotFound { .. } => StatusCode::NOT_FOUND,
        crate::MultimuxError::ConfigInvalid { .. }
        | crate::MultimuxError::ConfigParse { .. }
        | crate::MultimuxError::UnknownScheme { .. } => StatusCode::BAD_REQUEST,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

#[derive(Clone)]
struct AdminState {
    registry: Arc<RouteRegistry>,
}

async fn list_routes_handler(State(state): State<AdminState>) -> Response {
    let registry = &state.registry;
    let routes: Vec<RouteReport> = registry
        .list_routes()
        .into_iter()
        .map(|status| registry.report(status))
        .collect();
    Json(routes).into_response()
}

async fn get_route_handler(
    State(state): State<AdminState>,
    AxumPath(name): AxumPath<String>,
) -> Response {
    match state.registry.get_route(&name) {
        Some(status) => Json(state.registry.report(status)).into_response(),
        None => error_response(StatusCode::NOT_FOUND, format!("no such route {name:?}")),
    }
}

/// The `Route` a request body holds.
///
/// Force every rejection to `400` ourselves, rather than axum's default
/// `JsonRejection::into_response` (which varies by *why* the body didn't
/// parse: `422` for a data/shape mismatch, `415` for a missing/wrong
/// `Content-Type`, `400` only for outright invalid JSON syntax) — issue
/// #749's contract is one status for "the body is not a usable `Route`":
/// `400`, regardless of which of those three it was.
async fn read_route(request: Request) -> Result<Route, String> {
    let (parts, body) = request.into_parts();
    let bytes = bytes::Bytes::from_request(Request::from_parts(parts.clone(), body), &())
        .await
        .map_err(|rejection| rejection.body_text())?;
    let request = Request::from_parts(parts, Body::from(bytes.clone()));
    let Json(json) = Json::<serde_json::Value>::from_request(request, &())
        .await
        .map_err(|rejection| rejection.body_text())?;
    check_route(&json)?;
    let Json(route) =
        Json::<Route>::from_bytes(&bytes).map_err(|e| without_value(&e.body_text()))?;
    Ok(route)
}

async fn add_route_handler(State(state): State<AdminState>, request: Request) -> Response {
    let route = match read_route(request).await {
        Ok(route) => route,
        Err(reason) => return error_response(StatusCode::BAD_REQUEST, reason),
    };
    match state.registry.add_route(route).await {
        Ok(status) => (StatusCode::CREATED, Json(state.registry.report(status))).into_response(),
        Err(e) => error_response(status_for_error(&e), e.to_string()),
    }
}

async fn delete_route_handler(
    State(state): State<AdminState>,
    AxumPath(name): AxumPath<String>,
) -> Response {
    match state.registry.remove_route(&name).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => error_response(status_for_error(&e), e.to_string()),
    }
}

async fn reload_handler(State(state): State<AdminState>) -> Response {
    match state.registry.reload().await {
        Ok(summary) => Json(summary).into_response(),
        Err(e) => error_response(status_for_error(&e), e.to_string()),
    }
}

/// Mandatory admin-auth gate — unlike [`super::output_auth_gate`] (which
/// no-ops when [`crate::config::Config::output_auth`] is `None`), this is
/// unconditional: reaching this middleware at all already means
/// [`crate::config::AdminSpec::auth`] resolved to a real [`Verifier`] (see
/// [`crate::config::AdminSpec`]'s own docs on why that field can't be
/// missing), so every admin request is checked, no exceptions.
async fn admin_auth_gate(
    State(verifier): State<Arc<Verifier>>,
    req: Request,
    next: Next,
) -> Response {
    let method = req.method().as_str().to_string();
    let uri = req
        .uri()
        .path_and_query()
        .map(|pq| pq.as_str().to_string())
        .unwrap_or_else(|| req.uri().path().to_string());
    let headers: Vec<(&str, &str)> = req
        .headers()
        .iter()
        .map(|(name, value)| (name.as_str(), value.to_str().unwrap_or_default()))
        .collect();
    let peer_addr = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ci| ci.0);
    let mut ctx = broadcast_auth::RequestContext::new(&method, &uri).with_headers(&headers);
    if let Some(peer_addr) = peer_addr {
        ctx = ctx.with_peer_addr(peer_addr);
    }
    match verifier.verify(&ctx) {
        AuthResult::Ok => next.run(req).await,
        AuthResult::BadRequest => StatusCode::BAD_REQUEST.into_response(),
        _ => {
            let mut resp = StatusCode::UNAUTHORIZED.into_response();
            // `challenge_for` (not `challenge`): an expired nonce must be
            // answered with its own fresh nonce carrying `stale=true` (RFC
            // 7616 §3.3) — see `super::output_auth_gate`'s identical call.
            if let Ok(value) = HeaderValue::from_str(&verifier.challenge_for(&ctx)) {
                resp.headers_mut().insert(header::WWW_AUTHENTICATE, value);
            }
            resp
        }
    }
}

/// Builds the admin API's own (static — its shape never changes at runtime,
/// unlike the media router) [`Router`]: the five endpoints in this module's
/// own docs, gated whole behind `verifier`.
pub(crate) fn admin_router(registry: Arc<RouteRegistry>, verifier: Arc<Verifier>) -> Router {
    Router::new()
        .route(
            "/admin/routes",
            get(list_routes_handler).post(add_route_handler),
        )
        .route(
            "/admin/routes/{name}",
            get(get_route_handler).delete(delete_route_handler),
        )
        .route("/admin/reload", post(reload_handler))
        .with_state(AdminState { registry })
        .layer(middleware::from_fn_with_state(verifier, admin_auth_gate))
}

/// Per-connection media service: reads the *current* router snapshot
/// ([`RouteRegistry::current_router`]) on every request rather than once at
/// startup, so a route added/removed after this connection was accepted is
/// still reflected — see this module's own "Concurrency" docs. Holds the
/// address so `ConnectInfo<SocketAddr>` can still be inserted into every
/// request.
#[derive(Clone)]
struct DynamicMediaService {
    registry: Arc<RouteRegistry>,
    remote_addr: SocketAddr,
}

impl<B> Service<Request<B>> for DynamicMediaService
where
    B: axum::body::HttpBody<Data = bytes::Bytes> + Send + 'static,
    B::Error: Into<axum::BoxError>,
{
    type Response = Response;
    type Error = std::convert::Infallible;
    type Future = Pin<Box<dyn Future<Output = Result<Response, std::convert::Infallible>> + Send>>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, req: Request<B>) -> Self::Future {
        let registry = Arc::clone(&self.registry);
        let remote_addr = self.remote_addr;
        Box::pin(async move {
            let (mut parts, body) = req.into_parts();
            // Mirrors what `Router::into_make_service_with_connect_info` does
            // for the static path (`super::Server`) — inserted
            // directly (rather than via `axum::Extension`'s `tower::Layer`,
            // whose produced service type isn't nameable outside axum itself)
            // since `ConnectInfo<T>`'s own `FromRequestParts` impl reads it from
            // the request extensions either way.
            parts.extensions.insert(ConnectInfo(remote_addr));
            let name = parts
                .uri
                .path()
                .trim_start_matches('/')
                .split('/')
                .next()
                .unwrap_or_default()
                .to_string();
            // A GET or HEAD has no body, so it can be served again from its parts. Such a
            // request is bound to the route that served it: when that route is replaced or
            // removed (its retire token fires) the request is dropped wherever it waits,
            // including a parked LL-HLS blocking reload, and served again against the router
            // that is live then, so it continues to wait on the replacement (same msn and
            // part) or answers 404 when no route of that name is left.
            let replay = matches!(parts.method, Method::GET | Method::HEAD).then(|| {
                (
                    parts.method.clone(),
                    parts.uri.clone(),
                    parts.version,
                    parts.headers.clone(),
                )
            });
            let mut request = Some(Request::from_parts(parts, Body::new(body)));
            let mut attempts = 0usize;
            loop {
                let req = match request.take() {
                    Some(req) => req,
                    None => match replay.as_ref() {
                        Some((method, uri, version, headers)) => {
                            let mut req = Request::new(Body::empty());
                            *req.method_mut() = method.clone();
                            *req.uri_mut() = uri.clone();
                            *req.version_mut() = *version;
                            *req.headers_mut() = headers.clone();
                            req.extensions_mut().insert(ConnectInfo(remote_addr));
                            req
                        }
                        None => return Ok(StatusCode::INTERNAL_SERVER_ERROR.into_response()),
                    },
                };
                let live = registry.live_router();
                let mut router = live.router.clone();
                attempts += 1;
                #[cfg(all(test, feature = "whip", feature = "whep"))]
                registry.hooks.log(format!("attempt:{attempts}"));
                let token = match (&replay, attempts <= MAX_REDISPATCHES) {
                    (Some(_), true) => live.retire.get(&name).cloned(),
                    _ => None,
                };
                let Some(token) = token else {
                    return router.call(req).await;
                };
                tokio::select! {
                    response = router.call(req) => return response,
                    () = token.cancelled() => {}
                }
            }
        })
    }
}

/// How many times one request is served again because its route was replaced under it; a route
/// replaced faster than that is served by the router of the last attempt.
const MAX_REDISPATCHES: usize = 8;

/// The admin-configured entry's connection policy, built from the same
/// `HttpLimits` the plain listener uses.
pub(crate) fn serve_config_from_admin(config: &Config) -> super::ServeConfig {
    super::ServeConfig::from_limits(HttpLimits::from(config))
}

fn registry_context(
    config: &Config,
    scheme_registry: &SchemeRegistry,
    output_auth: Option<Arc<Verifier>>,
) -> crate::Result<RegistryContext> {
    let http_limits = HttpLimits::from(config);
    let allowed_roots = match &config.admin {
        Some(admin) => admin.resolved_allowed_roots()?,
        None => Vec::new(),
    };
    Ok(RegistryContext {
        base_config: Config {
            routes: Vec::new(),
            admin: None,
            ..config.clone()
        },
        scheme_registry: scheme_registry.clone(),
        budget: super::budget_layer_for(http_limits),
        http_limits,
        output_auth,
        allowed_roots,
    })
}

/// Run the multimux origin with the runtime admin API enabled — reached only
/// from [`super::serve_with_registry_impl`] when
/// [`crate::config::Config::admin`] is `Some`. Binds **two** listeners:
/// [`crate::config::Config::bind`] (media, served over a router rebuilt on
/// every admin mutation — see [`DynamicMediaService`]) and
/// [`crate::config::AdminSpec::bind`] (admin, a plain static [`Router`] —
/// see [`admin_router`]), and installs the same graceful-shutdown handling
/// [`super::Server`] does for both, plus tearing down every
/// still-registered route's supervisor task via [`RouteRegistry::shutdown_all`].
pub(crate) async fn serve_with_admin(
    config: Config,
    scheme_registry: SchemeRegistry,
    config_path: Option<PathBuf>,
    prebound: Option<super::PreboundListeners>,
) -> crate::Result<()> {
    let (prebound_media, prebound_admin_listener) = match prebound {
        Some(p) => (Some(p.media), p.admin),
        None => (None, None),
    };
    let admin_spec = config
        .admin
        .clone()
        .expect("serve_with_admin is only ever called when config.admin.is_some()");

    tracing::info!(
        bind = %config.bind,
        admin_bind = %admin_spec.bind,
        routes = config.routes.len(),
        "multimux origin starting (runtime admin API enabled)"
    );
    if admin_spec.allowed_roots.is_empty() {
        tracing::warn!(
            "admin.allowed_roots is empty: a route added through the admin API may read and \
             write any path this process can, so its credential is equal to shell access; set \
             admin.allowed_roots to confine it"
        );
    }

    // Resolve both verifiers before binding anything -- an unresolvable
    // `Custom` admin/output-auth scheme must fail startup, not open either
    // listener half-configured.
    let admin_verifier = Arc::new(super::resolve_verifier(
        &admin_spec.auth,
        ADMIN_AUTH_REALM,
        &scheme_registry,
    )?);
    let output_auth = match &config.output_auth {
        Some(spec) => Some(Arc::new(super::resolve_verifier(
            spec,
            super::OUTPUT_AUTH_REALM,
            &scheme_registry,
        )?)),
        None => None,
    };

    let ctx = registry_context(&config, &scheme_registry, output_auth)?;

    let registry = RouteRegistry::new(ctx, config_path);
    // Build every startup route exactly like a live `POST /admin/routes`
    // would (`config.validate()`, called by our one caller before
    // dispatching here, already rejected duplicate names, so `RouteExists`
    // can never trigger in this loop). A failure here returns `Err` and the
    // process exits before serving anything -- unlike `RouteRegistry::reload`,
    // no rollback of earlier-in-this-loop routes is needed: the whole
    // process is about to exit, not keep running with an orphaned task.
    for route in &config.routes {
        registry.add_route(route.clone()).await?;
    }

    let media_listener = match prebound_media {
        Some(listener) => listener,
        None => tokio::net::TcpListener::bind(config.bind.as_str()).await?,
    };
    let admin_listener = match prebound_admin_listener {
        Some(listener) => listener,
        None => tokio::net::TcpListener::bind(admin_spec.bind.as_str()).await?,
    };

    let (external_shutdown_tx, external_shutdown_rx) = watch::channel(false);
    let shutdown_task = tokio::spawn(async move {
        super::shutdown_signal().await;
        tracing::info!("shutdown signal received, draining");
        let _ = external_shutdown_tx.send(true);
    });

    // One shutdown token, cancelled when the watcher flips the channel — the
    // same event both listeners used to race with `with_graceful_shutdown`.
    let shutdown_token = tokio_util::sync::CancellationToken::new();
    let admin_token = shutdown_token.clone();
    let media_token = shutdown_token.clone();
    let mut shutdown_rx = external_shutdown_rx.clone();
    let shutdown_watch = tokio::spawn(async move {
        let _ = shutdown_rx.changed().await;
        shutdown_token.cancel();
    });

    let admin_built = admin_router(Arc::clone(&registry), admin_verifier);
    let serve_config = serve_config_from_admin(&config);
    let admin_config = serve_config;
    let admin_task: tokio::task::JoinHandle<std::io::Result<()>> = tokio::spawn(async move {
        super::serve_hyper_util_with_config(admin_listener, admin_built, admin_token, admin_config)
            .await
    });

    let media_registry = Arc::clone(&registry);
    let media_result = super::serve_hyper_util_service(
        media_listener,
        move |addr| {
            let registry = Arc::clone(&media_registry);
            async move {
                DynamicMediaService {
                    registry,
                    remote_addr: addr,
                }
            }
        },
        media_token,
        serve_config,
    )
    .await;

    // The media server has stopped (shutdown fired, or a fatal accept-loop
    // error) -- make sure the Ctrl-C/SIGTERM watcher tasks don't outlive us.
    shutdown_task.abort();
    shutdown_watch.abort();

    // Join the admin server the same bounded way every route's supervisor
    // is joined below — grab the abort handle before consuming `admin_task`
    // in the timeout so a wedged admin server can still be aborted rather
    // than left running detached.
    let admin_abort_handle = admin_task.abort_handle();
    match tokio::time::timeout(SUPERVISOR_SHUTDOWN_GRACE, admin_task).await {
        Ok(Ok(Ok(()))) => {}
        Ok(Ok(Err(e))) => tracing::warn!(error = %e, "admin HTTP server exited with an error"),
        Ok(Err(e)) => tracing::warn!(error = %e, "admin HTTP server task panicked"),
        Err(_) => {
            tracing::warn!(
                "admin HTTP server did not exit within the shutdown grace period; aborting"
            );
            admin_abort_handle.abort();
        }
    }

    registry.shutdown_all().await;

    media_result?;
    Ok(())
}

/// What `route` finds of its DVR archives as it starts: nothing when DVR is
/// off. An archive that cannot be read is not an error of the origin, nor of
/// the other routes: the program it belongs to is served and not recorded
/// until it can be ([`RouteHandle::recording_error`]).
///
/// # Errors
/// [`crate::MultimuxError::ConfigInvalid`] for a route name that cannot name
/// an archive.
pub(super) async fn archives_of(route: &Route) -> crate::Result<crate::dvr::ArchiveStart> {
    if route.dvr.enabled {
        crate::dvr::read_archives(&route.dvr, &route.name, super::route_container(route)).await
    } else {
        Ok(crate::dvr::ArchiveStart::default())
    }
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod tests {
    use super::*;
    use crate::config::InputSpec;
    use crate::dvr::DvrConfig;
    use crate::route::RouteConfig;

    fn ctx_for_tests() -> RegistryContext {
        let http_limits = HttpLimits::default();
        RegistryContext {
            base_config: Config::default(),
            scheme_registry: SchemeRegistry::new(),
            http_limits,
            output_auth: None,
            budget: crate::origin::budget_layer_for(http_limits),
            allowed_roots: Vec::new(),
        }
    }

    /// A route carrying a `whep` output must not panic `spawn_route`.
    ///
    /// `build_output` has an `unreachable!()` for `OutputKind::Whep` (WHEP is
    /// driven by its own listen socket, not an `Arc<dyn Output>`), and
    /// `add_route` calls `spawn_route` while holding the registry WRITE lock.
    /// So the unwind poisoned the lock and every subsequent admin operation
    /// and router rebuild panicked on `.expect("...poisoned")` — one
    /// authenticated request, permanent admin lockout for the process
    /// lifetime. The startup path filtered `is_whep()`; this one did not.
    #[cfg(feature = "whep")]
    #[tokio::test]
    async fn adding_a_route_with_a_whep_output_does_not_poison_the_registry() {
        let registry = RouteRegistry::new(ctx_for_tests(), None);
        let mut route = rtsp_route("cam", "rtsp://127.0.0.1:554/s");
        route.outputs.push(OutputKind::Whep {
            listen: "127.0.0.1:0".to_string(),
        });

        // Must not panic. Whether the spawn itself succeeds is not the point.
        let _ = registry.add_route(route).await;

        // The lock must still be usable — this is what the poisoning broke.
        // The lock must still be usable — poisoning is what bricked this.
        let _routes = registry.list_routes();
    }

    /// A route added through admin must carry the base config's warm limit and
    /// blocking wait, and name its input kind for damage metrics.
    #[tokio::test]
    async fn add_route_carries_the_base_config_route_settings() {
        let ctx = RegistryContext {
            base_config: Config::default()
                .with_blocking_wait_timeout(std::time::Duration::from_secs(11))
                .with_max_concurrent_warms_per_route(3),
            ..ctx_for_tests()
        };
        let registry = RouteRegistry::new(ctx, None);
        registry
            .add_route(rtsp_route("cam", "rtsp://127.0.0.1:554/s"))
            .await
            .expect("add");
        let store = Arc::clone(&registry.inner.read().get("cam").expect("route").store);
        assert_eq!(store.blocking_wait(), std::time::Duration::from_secs(11));
        assert_eq!(store.warm_permits(), 3);
        assert_eq!(store.input_kind(), "rtsp");
    }

    /// Lets every spawned task run until it is blocked. On the current-thread test runtime this
    /// is exact (no timers are involved), so a "has not finished yet" check after it cannot
    /// pass merely because a loaded machine had not scheduled the task.
    async fn settle() {
        for _ in 0..32 {
            tokio::task::yield_now().await;
        }
    }

    /// Removing a route cancels its push tasks and waits for them to close
    /// their transport; an abort would skip that close, so the downstream
    /// server would see an abrupt drop instead of a graceful shutdown.
    #[tokio::test]
    async fn drain_route_lets_push_tasks_close_before_aborting_them() {
        let cancel = tokio_util::sync::CancellationToken::new();
        let closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let task_cancel = cancel.clone();
        let task_closed = Arc::clone(&closed);
        let push = tokio::spawn(async move {
            task_cancel.cancelled().await;
            tokio::task::yield_now().await;
            task_closed.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        let runtime = RouteRuntime {
            generation: 0,
            route: rtsp_route("x", "rtsp://host/x"),
            store: Arc::new(RouteHandle::new(RouteConfig::default())),
            outputs: Vec::new(),
            cancel,
            handle: tokio::spawn(async {}),
            push_handles: vec![push],
            push_status: Vec::new(),
        };
        drain_route(runtime).await;
        assert!(
            closed.load(std::sync::atomic::Ordering::SeqCst),
            "the push task must run its close, not be aborted"
        );
    }

    #[cfg(all(feature = "whip", feature = "whep"))]
    mod auth_table {
        use super::*;
        use broadcast_auth::{Credentials, RequestContext, respond};
        use std::sync::atomic::{AtomicU64, Ordering};
        use tower::ServiceExt;

        type Build = fn(Option<Arc<Verifier>>) -> Router;

        struct Surface {
            name: &'static str,
            method: &'static str,
            path: &'static str,
            build: Build,
            optional_verifier: bool,
        }

        fn media(verifier: Option<Arc<Verifier>>) -> Router {
            let store = Arc::new(RouteHandle::new(RouteConfig::default()));
            let outputs: Vec<Arc<dyn Output>> =
                vec![Arc::new(crate::output::hls::HlsOutput::low_latency(
                    crate::output::hls::DEFAULT_PLAYLIST_NAME,
                ))];
            let mut state = AppState::new(HashMap::from([("cam1".to_string(), (store, outputs))]));
            if let Some(verifier) = verifier {
                state = state.with_output_auth(verifier);
            }
            crate::origin::router(Arc::new(state))
        }

        fn admin(verifier: Option<Arc<Verifier>>) -> Router {
            let registry = RouteRegistry::new(ctx_for_tests(), None);
            admin_router(registry, verifier.expect("admin always has a verifier"))
        }

        fn whep(verifier: Option<Arc<Verifier>>) -> Router {
            crate::output::whep::whep_router_for_test(verifier, 8)
        }

        const SURFACES: [Surface; 3] = [
            Surface {
                name: "media",
                method: "GET",
                path: "/cam1/master.m3u8",
                build: media,
                optional_verifier: true,
            },
            Surface {
                name: "admin",
                method: "GET",
                path: "/admin/routes",
                build: admin,
                optional_verifier: false,
            },
            Surface {
                name: "whep",
                method: "POST",
                path: "/whep",
                build: whep,
                optional_verifier: true,
            },
        ];

        fn basic() -> Arc<Verifier> {
            Arc::new(
                Verifier::new(
                    Credentials::Basic {
                        username: "admin".into(),
                        password: "hunter2".into(),
                    },
                    crate::origin::OUTPUT_AUTH_REALM,
                )
                .expect("OS random source"),
            )
        }

        fn digest(now: &Arc<AtomicU64>) -> Arc<Verifier> {
            let clock = Arc::clone(now);
            Arc::new(
                Verifier::digest(
                    "admin",
                    "hunter2",
                    crate::origin::OUTPUT_AUTH_REALM,
                    crate::config::DEFAULT_DIGEST_LIMITS,
                    move || {
                        jiff::Timestamp::from_second(
                            i64::try_from(clock.load(Ordering::SeqCst)).unwrap(),
                        )
                        .unwrap()
                    },
                )
                .expect("OS random source"),
            )
        }

        async fn probe(
            router: Router,
            method: &str,
            path: &str,
            authorization: Option<&str>,
        ) -> String {
            let mut request = Request::builder().method(method).uri(path);
            if let Some(authorization) = authorization {
                request = request.header(header::AUTHORIZATION, authorization);
            }
            let response = router
                .oneshot(request.body(Body::empty()).unwrap())
                .await
                .unwrap();
            let challenge = response
                .headers()
                .get(header::WWW_AUTHENTICATE)
                .map(|value| {
                    let value = value.to_str().unwrap();
                    let scheme = value.split(' ').next().unwrap();
                    let stale = if value.ends_with(", stale=true") {
                        " stale"
                    } else {
                        ""
                    };
                    format!(" {scheme}{stale}")
                })
                .unwrap_or_default();
            format!("{}{challenge}", response.status().as_u16())
        }

        fn digest_answer(verifier: &Verifier, method: &str, path: &str) -> String {
            respond(
                &verifier.challenge(),
                &RequestContext::new(method, path),
                Credentials::new("admin", "hunter2"),
            )
            .unwrap()
        }

        #[tokio::test]
        async fn every_gate_answers_each_request_the_same_way() {
            let basic_answer = |password: &str, method: &str, path: &str| {
                respond(
                    &basic().challenge(),
                    &RequestContext::new(method, path),
                    Credentials::new("admin", password),
                )
                .unwrap()
            };
            let mut seen = Vec::new();
            for surface in SURFACES {
                let build = surface.build;
                let (method, path) = (surface.method, surface.path);
                let basic = basic();
                let mut record = |case: &str, outcome: String| {
                    seen.push(format!("{}/{case}: {outcome}", surface.name));
                };
                record(
                    "none",
                    probe(build(Some(basic.clone())), method, path, None).await,
                );
                record(
                    "wrong",
                    probe(
                        build(Some(basic.clone())),
                        method,
                        path,
                        Some(&basic_answer("wrong", method, path)),
                    )
                    .await,
                );
                record(
                    "right",
                    probe(
                        build(Some(basic.clone())),
                        method,
                        path,
                        Some(&basic_answer("hunter2", method, path)),
                    )
                    .await,
                );
                record(
                    "options",
                    probe(build(Some(basic.clone())), "OPTIONS", path, None).await,
                );
                let now = Arc::new(AtomicU64::new(1_800_000_000));
                let digest = digest(&now);
                let answer = digest_answer(&digest, method, path);
                record(
                    "digest",
                    probe(build(Some(digest.clone())), method, path, Some(&answer)).await,
                );
                now.fetch_add(
                    crate::config::DEFAULT_DIGEST_LIMITS
                        .nonce_lifetime
                        .as_secs()
                        + 1,
                    Ordering::SeqCst,
                );
                record(
                    "stale",
                    probe(build(Some(digest)), method, path, Some(&answer)).await,
                );
                if surface.optional_verifier {
                    record("no-verifier", probe(build(None), method, path, None).await);
                }
            }
            let expected: Vec<String> = EXPECTED.iter().map(|line| line.to_string()).collect();
            assert_eq!(seen, expected, "{seen:#?}");
        }

        const EXPECTED: [&str; 20] = [
            "media/none: 401 Basic",
            "media/wrong: 401 Basic",
            "media/right: 503",
            "media/options: 204",
            "media/digest: 503",
            "media/stale: 401 Digest stale",
            "media/no-verifier: 503",
            "admin/none: 401 Basic",
            "admin/wrong: 401 Basic",
            "admin/right: 200",
            "admin/options: 401 Basic",
            "admin/digest: 200",
            "admin/stale: 401 Digest stale",
            "whep/none: 401 Basic",
            "whep/wrong: 401 Basic",
            "whep/right: 400",
            "whep/options: 204",
            "whep/digest: 400",
            "whep/stale: 401 Digest stale",
            "whep/no-verifier: 400",
        ];
    }

    fn floors(entries: &[(u16, u32)]) -> crate::dvr::ArchiveFloors {
        entries
            .iter()
            .map(|&(program_number, floor)| {
                let archive = match program_number {
                    0 => crate::dvr::ProgramArchive::Default,
                    n => crate::dvr::ProgramArchive::Program(n),
                };
                (archive, floor)
            })
            .collect()
    }

    fn rtsp_route(name: &str, url: &str) -> Route {
        Route {
            damage_policy: Default::default(),
            name: name.to_string(),
            input: InputSpec::Rtsp {
                url: url.to_string(),
                auth: None,
                rtsp_version: Default::default(),
                tls: Default::default(),
            },
            outputs: vec![OutputKind::LlHls],
            dvr: DvrConfig::default(),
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

    /// The admin API rejects a route whose local paths leave
    /// `admin.allowed_roots` (audit 20 finding 64: an authenticated admin
    /// could otherwise point a `File` input at any local file). MUTATION
    /// VERIFIED: without `spawn_route`'s check the outside path is accepted.
    #[tokio::test]
    async fn add_route_rejects_a_path_outside_the_allowed_roots() {
        let root = test_fixtures::process::scratch_dir("multimux-admin-allowed-roots");
        let mut ctx = ctx_for_tests();
        ctx.allowed_roots = vec![root.canonicalize().expect("canonical root")];
        let registry = RouteRegistry::new(ctx, None);

        let mut outside = rtsp_route("cam", "rtsp://host/cam");
        outside.input = InputSpec::File {
            path: root.join("..").join("outside.ts").display().to_string(),
            loop_file: true,
        };
        let err = registry
            .add_route(outside)
            .await
            .expect_err("a path outside the allowed roots is rejected");
        match err {
            crate::MultimuxError::ConfigInvalid { field, .. } => {
                assert_eq!(field, crate::ConfigField::RoutesInputPath);
            }
            other => panic!("not a ConfigInvalid: {other}"),
        }

        let clip = root.join("clip.ts");
        std::fs::write(&clip, b"x").expect("clip inside the root");
        let mut inside = rtsp_route("cam2", "rtsp://host/cam2");
        inside.input = InputSpec::File {
            path: clip.display().to_string(),
            loop_file: true,
        };
        registry
            .add_route(inside)
            .await
            .expect("a path inside the allowed roots is accepted");
    }

    /// The floor a replacement numbers above comes from the route's on-disk
    /// DVR archive, not a guess: three archived segments mean floor 3, and a
    /// route without DVR has floor 0 (nothing to continue above).
    #[tokio::test]
    async fn archive_floor_of_reads_the_archive_and_is_zero_without_dvr() {
        let root = test_fixtures::process::scratch_dir("multimux-admin-archive-floor");
        let dvr = DvrConfig::default()
            .with_enabled(true)
            .with_archive_root(root.to_string_lossy().to_string())
            .with_retention_periods(10)
            .with_period_duration_secs(3600);
        crate::testutil::record_archive_run(
            &root,
            "cam",
            transmux::Container::Fmp4,
            0,
            &[(1, 0xAA), (2, 0xBB), (3, 0xCC)],
        );

        let mut route = rtsp_route("cam", "rtsp://host/cam");
        route.dvr = dvr;
        assert_eq!(
            archives_of(&route).await.expect("floor").floors,
            floors(&[(0, 3)])
        );

        let plain = rtsp_route("cam", "rtsp://host/cam");
        assert_eq!(
            archives_of(&plain).await.expect("floor").floors,
            floors(&[])
        );
    }

    fn dvr_route(root: &std::path::Path, name: &str) -> Route {
        let mut route = rtsp_route(name, "rtsp://127.0.0.1:9/none");
        route.dvr = DvrConfig::default()
            .with_enabled(true)
            .with_archive_root(root.to_string_lossy().to_string())
            .with_retention_periods(2)
            .with_period_duration_secs(3600);
        route
    }

    fn dvr_segment(seq: u32) -> transmux::ll_hls::SegmentInfo {
        transmux::ll_hls::SegmentInfo::new(vec![0x5A; 8], std::time::Duration::from_secs(1), seq)
            .with_part_count(1)
    }

    fn period_playlist(root: &std::path::Path, name: &str) -> String {
        std::fs::read_to_string(root.join(name).join("p0.m3u8")).expect("p0")
    }

    fn archived(root: &std::path::Path, name: &str) -> Vec<u32> {
        crate::testutil::scan_archive(root, name, transmux::Container::Fmp4)
            .segments
            .iter()
            .map(|s| s.seq.value())
            .collect()
    }

    /// Removing a recording route finishes its recorder: the segment closed
    /// after its last archive poll is archived and the open period ends with
    /// `#EXT-X-ENDLIST`. Before, removal only stopped the ingest; the open
    /// period never got its endlist and the last segment was lost.
    #[tokio::test]
    async fn removing_a_recording_route_closes_its_open_period() {
        let root = test_fixtures::process::scratch_dir("multimux-admin-remove-dvr");
        let registry = RouteRegistry::new(ctx_for_tests(), None);
        registry
            .add_route(dvr_route(&root, "rec"))
            .await
            .expect("add");
        let store = Arc::clone(&registry.inner.read().get("rec").expect("route").store);
        let program = media_plane::ProgramId::new(0);
        store.publish_new_program(program);
        store.set_init(program, vec![0xAA; 4]);
        store.add_segment(program, dvr_segment(1)).expect("segment");
        store.drain_dvr().await;
        store.add_segment(program, dvr_segment(2)).expect("segment");
        assert!(!period_playlist(&root, "rec").contains("#EXT-X-ENDLIST"));
        registry.remove_route("rec").await.expect("remove");
        let p0 = period_playlist(&root, "rec");
        assert!(p0.ends_with("#EXT-X-ENDLIST\n"), "{p0}");
        assert_eq!(archived(&root, "rec"), [1, 2]);
    }

    /// A route removed while an archive poll holds its recorder waits for
    /// that poll and then finishes the recorder: the removal never skips the
    /// final flush, and never runs it concurrently with the poll.
    #[tokio::test]
    async fn a_route_removed_during_a_poll_still_closes_its_period() {
        let root = test_fixtures::process::scratch_dir("multimux-admin-remove-polling");
        let registry = Arc::new(RouteRegistry::new(ctx_for_tests(), None));
        registry
            .add_route(dvr_route(&root, "busy"))
            .await
            .expect("add");
        let store = Arc::clone(&registry.inner.read().get("busy").expect("route").store);
        let program = media_plane::ProgramId::new(0);
        store.publish_new_program(program);
        store.set_init(program, vec![0xAA; 4]);
        store.add_segment(program, dvr_segment(1)).expect("segment");
        store.drain_dvr().await;
        store.add_segment(program, dvr_segment(2)).expect("segment");
        let serving = store.serving(program).expect("published");
        let (held_tx, held_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let poll = std::thread::spawn(move || {
            let _held_by_a_poll = serving.hold_recorder();
            held_tx.send(()).expect("held");
            release_rx.recv().expect("release");
        });
        held_rx.recv().expect("the poll holds the recorder");
        let removal = tokio::spawn({
            let registry = Arc::clone(&registry);
            async move { registry.remove_route("busy").await }
        });
        settle().await;
        assert!(!removal.is_finished(), "the removal waits for the poll");
        release_tx.send(()).expect("release");
        poll.join().expect("poll thread");
        tokio::time::timeout(std::time::Duration::from_secs(10), removal)
            .await
            .expect("the removal finishes once the poll is done")
            .expect("task")
            .expect("remove");
        let p0 = period_playlist(&root, "busy");
        assert!(p0.ends_with("#EXT-X-ENDLIST\n"), "{p0}");
        assert_eq!(archived(&root, "busy"), [1, 2]);
    }

    /// An archive no program records any more (the default archive after an
    /// MPTS move, here) is pruned to the route's retention limits when the
    /// route starts. Before, only a running recorder ever pruned, so such an
    /// archive kept every period for ever.
    #[tokio::test]
    async fn an_archive_no_program_records_is_pruned_when_the_route_starts() {
        let root = test_fixtures::process::scratch_dir("multimux-admin-orphan-prune");
        let container = transmux::Container::Fmp4;
        for run in 0..4u8 {
            let seq = u32::from(run) + 1;
            crate::testutil::record_archive_run(
                &root,
                "moved",
                container,
                u64::from(run),
                &[(1, run)],
            );
            assert_eq!(
                archived(&root, "moved").len(),
                usize::from(run) + 1,
                "{seq}"
            );
        }
        crate::testutil::record_archive_run(&root, "moved@1538", container, 0, &[(1, 9)]);
        let route = dvr_route(&root, "moved");
        archives_of(&route).await.expect("floors");
        assert_eq!(archived(&root, "moved"), [3, 4], "two periods kept");
        assert_eq!(archived(&root, "moved@1538"), [1]);
    }

    /// #3950: every program archive of a route has its own floor, and a
    /// restarted route numbers each program above its own: the second
    /// program's archive (`cam@2`, at 5) never lifts the default program's
    /// (at 2), and a directory that is not one of this route's program
    /// archives is ignored.
    #[tokio::test]
    async fn each_program_archive_has_its_own_floor_across_a_restart() {
        let root = test_fixtures::process::scratch_dir("multimux-admin-program-floors");
        let container = transmux::Container::Fmp4;
        crate::testutil::record_archive_run(&root, "cam", container, 0, &[(1, 1), (2, 2)]);
        crate::testutil::record_archive_run(
            &root,
            "cam@1538",
            container,
            0,
            &[(1, 1), (2, 2), (3, 3), (4, 4), (5, 5)],
        );
        for other in ["cam@01538", "cam@x", "camera@3", "cam@0"] {
            crate::testutil::record_archive_run(&root, other, container, 0, &[(1, 9)]);
        }
        let mut route = rtsp_route("cam", "rtsp://host/cam");
        route.dvr = DvrConfig::default()
            .with_enabled(true)
            .with_archive_root(root.to_string_lossy().to_string())
            .with_retention_periods(10);
        let floors_read = archives_of(&route).await.expect("floors").floors;
        assert_eq!(floors_read, floors(&[(0, 2), (1538, 5)]));

        let store = RouteHandle::new(RouteConfig::default())
            .with_name("cam")
            .with_dvr(route.dvr.clone().with_dvb_service_id(0x0601))
            .with_archive_floors(floors_read);
        store.publish_new_service(media_plane::ProgramId::new(0), 0x0601);
        store.publish_new_service(media_plane::ProgramId::new(1), 1538);
        let offset = |program| {
            store
                .serving(media_plane::ProgramId::new(program))
                .expect("published")
                .ll_hls()
                .media_sequence_offset()
        };
        assert_eq!(offset(0), 2);
        assert_eq!(offset(1), 5);
    }

    /// #3950: on a case-insensitive filesystem a route renamed only in case
    /// (`cam` -> `Cam`) writes into the same program archives, so it must read
    /// their floors too: each archive is opened under the route's own
    /// spelling, never matched case-sensitively against the listing.
    #[tokio::test]
    async fn a_case_only_rename_reads_the_program_archive_floor() {
        let root = test_fixtures::process::scratch_dir("multimux-admin-case-floors");
        std::fs::create_dir_all(root.join("probe")).expect("temp dir");
        if !root.join("PROBE").exists() {
            eprintln!(
                "SKIP a_case_only_rename_reads_the_program_archive_floor: case-sensitive filesystem"
            );
            let _ = std::fs::remove_dir_all(&root);
            return;
        }
        let container = transmux::Container::Fmp4;
        crate::testutil::record_archive_run(
            &root,
            "cam@1538",
            container,
            0,
            &[(1, 1), (2, 2), (3, 3)],
        );
        let mut route = rtsp_route("Cam", "rtsp://host/cam");
        route.dvr = DvrConfig::default()
            .with_enabled(true)
            .with_archive_root(root.to_string_lossy().to_string())
            .with_retention_periods(10);
        assert_eq!(
            archives_of(&route).await.expect("floors").floors,
            floors(&[(0, 0), (1538, 3)])
        );
    }

    /// A restarted route numbers above its archive floor, so the archive never
    /// holds two periods claiming one sequence number (#3941): without the
    /// floor the second run would number from 1 again and `FsArchive::scan`
    /// would report every one of its segments as a conflict.
    #[tokio::test]
    async fn a_restarted_route_numbers_above_its_floor_and_never_conflicts() {
        let root = test_fixtures::process::scratch_dir("multimux-admin-restart-floor");
        let mut route = rtsp_route("cam", "rtsp://host/cam");
        route.dvr = DvrConfig::default()
            .with_enabled(true)
            .with_archive_root(root.to_string_lossy().to_string())
            .with_retention_periods(10);
        let container = transmux::Container::Fmp4;
        crate::testutil::record_archive_run(&root, "cam", container, 0, &[(1, 1), (2, 2)]);
        let floor =
            archives_of(&route).await.expect("floor").floors[&crate::dvr::ProgramArchive::Default];
        assert_eq!(floor, 2);
        crate::testutil::record_archive_run(
            &root,
            "cam",
            container,
            u64::from(floor),
            &[(1, 3), (2, 4)],
        );
        let scan = crate::testutil::scan_archive(&root, "cam", container);
        assert!(scan.conflicts.is_empty(), "{:?}", scan.conflicts);
        assert!(scan.unreadable.is_empty());
        let seqs: Vec<u32> = scan.segments.iter().map(|s| s.seq.value()).collect();
        assert_eq!(seqs, [1, 2, 3, 4]);
        assert_eq!(
            archives_of(&route).await.expect("floor").floors,
            floors(&[(0, 4)])
        );

        crate::testutil::record_archive_run(&root, "cam", container, 0, &[(1, 5)]);
        assert_eq!(
            crate::testutil::scan_archive(&root, "cam", container)
                .conflicts
                .len(),
            1,
            "a run without the floor does conflict, so the check above bites"
        );
    }

    /// A router rebuild keeps the same ordinary concurrency pool: a permit an
    /// in-flight request still holds after a route add still bounds the new
    /// router, so the effective limit does not double (audit 20 finding 63).
    /// MUTATION VERIFIED: building a fresh `BudgetLimitLayer` per rebuild lets
    /// the second request through with `200` and this fails.
    #[tokio::test]
    async fn a_router_rebuild_keeps_the_shared_concurrency_pool() {
        use tower::ServiceExt as _;

        const QUEUE: std::time::Duration = std::time::Duration::from_millis(20);
        let limits = HttpLimits {
            max_concurrent_requests: 1,
            queue_timeout: QUEUE,
            ..HttpLimits::default()
        };
        let budget = crate::origin::budget_layer_for(limits);
        let watch = budget.clone();
        let ctx = RegistryContext {
            base_config: Config::default(),
            scheme_registry: SchemeRegistry::new(),
            http_limits: limits,
            output_auth: None,
            budget,
            allowed_roots: Vec::new(),
        };
        let registry = RouteRegistry::new(ctx, None);
        registry
            .add_route(rtsp_route("a", "rtsp://host/a"))
            .await
            .expect("add a");
        let req = || {
            axum::http::Request::builder()
                .uri("/zzz/not-a-route")
                .body(axum::body::Body::empty())
                .expect("request")
        };
        // Hold the only ordinary permit: the response body is never polled.
        let held = registry
            .live_router()
            .router
            .clone()
            .oneshot(req())
            .await
            .expect("infallible");
        assert_eq!(
            watch.ordinary_available(),
            0,
            "the first request acquired the only permit"
        );

        registry
            .add_route(rtsp_route("b", "rtsp://host/b"))
            .await
            .expect("add b rebuilds the router");
        let shed = registry
            .live_router()
            .router
            .clone()
            .oneshot(req())
            .await
            .expect("infallible");
        assert_eq!(
            shed.status(),
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "the permit held across the rebuild still bounds the new router"
        );
        drop(held);
    }

    /// A slow archive scan for route `a` holds only `a`'s name lock: an admin
    /// change to route `b` is not delayed by it.
    #[tokio::test]
    async fn a_slow_archive_scan_for_one_route_does_not_block_another() {
        let registry = RouteRegistry::new(ctx_for_tests(), None);
        let gate = TestHooks::gate(&registry.hooks.floor_gates, "a");
        let slow = tokio::spawn({
            let registry = Arc::clone(&registry);
            async move { registry.add_route(rtsp_route("a", "rtsp://host/a")).await }
        });
        settle().await;
        assert!(!slow.is_finished(), "route a's scan is held open");

        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            registry.add_route(rtsp_route("b", "rtsp://host/b")),
        )
        .await
        .expect("route b is not delayed by route a's scan")
        .expect("add b");
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            registry.remove_route("b"),
        )
        .await
        .expect("removing b is not delayed either")
        .expect("remove b");

        gate.notify_one();
        slow.await.expect("task").expect("add a");
        assert!(registry.get_route("a").is_some());
    }

    /// Removing a route and adding the same name again: the add reads the
    /// archive floor only after the removed route has drained, so the new
    /// runtime cannot start numbering below a segment the old one still wrote.
    #[tokio::test]
    async fn an_add_after_a_remove_reads_the_floor_only_after_the_drain() {
        let registry = RouteRegistry::new(ctx_for_tests(), None);
        registry
            .add_route(rtsp_route("x", "rtsp://host/x"))
            .await
            .expect("first add");
        registry.hooks.log.lock().clear();
        let drain_gate = TestHooks::gate(&registry.hooks.drain_gates, "x");

        let remove = tokio::spawn({
            let registry = Arc::clone(&registry);
            async move { registry.remove_route("x").await }
        });
        while registry.get_route("x").is_some() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        let add = tokio::spawn({
            let registry = Arc::clone(&registry);
            async move { registry.add_route(rtsp_route("x", "rtsp://host/x")).await }
        });
        settle().await;
        assert!(
            !add.is_finished() && registry.hooks.log.lock().is_empty(),
            "the add must wait for the drain, not scan the archive under it"
        );

        drain_gate.notify_one();
        remove.await.expect("task").expect("remove");
        add.await.expect("task").expect("add");
        assert_eq!(
            *registry.hooks.log.lock(),
            ["drained:x".to_string(), "floor:x".to_string()]
        );
    }

    /// MUTATION VERIFIED: changing `add_route` to skip the
    /// `guard.contains_key` check (always insert, overwriting any existing
    /// entry) makes this test fail: the second `add_route` call for `"cam1"`
    /// returns `Ok(..)` instead of `Err(RouteExists { .. })`, and
    /// `list_routes().len()` is `1` instead of the still-registered original
    /// -- both assertions below fail. Recompiled and re-run to confirm, then
    /// reverted.
    #[tokio::test]
    async fn add_duplicate_name_is_conflict_and_original_is_untouched() {
        let registry = RouteRegistry::new(ctx_for_tests(), None);
        let first = registry
            .add_route(rtsp_route("cam1", "rtsp://host/a"))
            .await
            .expect("first add succeeds");

        let err = registry
            .add_route(rtsp_route("cam1", "rtsp://host/b"))
            .await
            .expect_err("duplicate name must be rejected");
        assert!(matches!(err, crate::MultimuxError::RouteExists { name } if name == "cam1"));

        let still_there = registry.get_route("cam1").expect("route still registered");
        assert_eq!(
            still_there.created_at_unix_nanos, first.created_at_unix_nanos,
            "the original route's RouteHandle must not have been rebuilt"
        );
    }

    /// MUTATION VERIFIED: changing `remove_route` to return `Ok(())` for an
    /// unknown name instead of `RouteNotFound` makes this test's
    /// `expect_err` panic (`Ok(())` where an `Err` was expected). Recompiled
    /// and re-run to confirm, then reverted.
    #[tokio::test]
    async fn remove_unknown_route_is_not_found() {
        let registry = RouteRegistry::new(ctx_for_tests(), None);
        let err = registry
            .remove_route("nope")
            .await
            .expect_err("unknown route must 404-map");
        assert!(matches!(err, crate::MultimuxError::RouteNotFound { name } if name == "nope"));
    }

    /// Two names differing only in case share one archive directory on a
    /// case-insensitive filesystem, so the case-insensitive collision is
    /// rejected just like an exact one.
    #[tokio::test]
    async fn add_case_variant_name_is_conflict() {
        let registry = RouteRegistry::new(ctx_for_tests(), None);
        registry
            .add_route(rtsp_route("cam", "rtsp://host/a"))
            .await
            .expect("add cam");
        let err = registry
            .add_route(rtsp_route("Cam", "rtsp://host/b"))
            .await
            .expect_err("a case-only variant must collide");
        assert!(matches!(err, crate::MultimuxError::RouteExists { name } if name == "Cam"));
        assert!(registry.get_route("Cam").is_none());
    }

    /// A per-name lock is pruned once nobody holds it, so the lock table does
    /// not grow with one entry per name ever used; a held lock is kept and
    /// still excludes a second holder.
    #[tokio::test]
    async fn name_locks_are_pruned_only_once_nobody_holds_them() {
        let registry = RouteRegistry::new(ctx_for_tests(), None);
        drop(registry.lock_names(["a"]).await);
        drop(registry.lock_names(["b"]).await);
        assert_eq!(
            registry.name_lock_count(),
            1,
            "the unreferenced name's lock must be pruned"
        );

        let held = registry.lock_names(["c"]).await;
        let mut second = Box::pin(registry.lock_names(["c"]));
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), &mut second)
                .await
                .is_err(),
            "a held name lock must exclude a second holder"
        );
        drop(held);
        tokio::time::timeout(std::time::Duration::from_secs(10), &mut second)
            .await
            .expect("the lock is released")
            .clear();
    }

    /// A push output is not a serving `Output`: it is started by the push
    /// layer, and filtering it out of the serving set must leave the route
    /// addable (building it as a serving output errors).
    #[tokio::test]
    async fn a_route_with_a_push_output_is_added() {
        let registry = RouteRegistry::new(ctx_for_tests(), None);
        let mut route = rtsp_route("pushy", "rtsp://host/pushy");
        route.outputs.push(OutputKind::RtmpPush {
            tls: Default::default(),
            url: "rtmp://127.0.0.1:1/live/x".to_string(),
            format: None,
            reconnect: None,
        });
        registry
            .add_route(route)
            .await
            .expect("a push output must not be built as a serving output");
        assert!(registry.get_route("pushy").is_some());
        registry.remove_route("pushy").await.expect("remove");
    }

    /// Every push output of a route shows in the admin status, by its
    /// position in the configuration, from the moment the route is added; no
    /// secret of its destination is in the status or its metrics; and removing
    /// the route clears the output's state series.
    #[tokio::test]
    async fn the_admin_status_lists_every_push_output_and_removal_clears_its_series() {
        crate::prometheus::install();
        let registry = RouteRegistry::new(ctx_for_tests(), None);
        let mut route = rtsp_route("pushmet-status", "rtsp://host/pushmet-status");
        for output in [
            serde_json::json!({"srt_push": {"url": "srt://127.0.0.1:1?streamid=STREAMKEY123"}}),
            serde_json::json!({"rtmp_push": {"url": "rtmp://admin:hunter2@127.0.0.1:1/live/STREAMKEY123"}}),
            serde_json::json!({"rtsp_push": {"url": "rtsp://admin:hunter2@127.0.0.1:1/STREAMKEY123"}}),
            serde_json::json!({"udp_push": {"url": "udp://127.0.0.1:1"}}),
            serde_json::json!({"dashif_push": {"url": "http://admin:hunter2@127.0.0.1:1/STREAMKEY123"}}),
            serde_json::json!({"dashif_cmaf_push": {"url": "http://admin:hunter2@127.0.0.1:1/STREAMKEY123"}}),
        ] {
            route
                .outputs
                .push(serde_json::from_value(output).expect("an output"));
        }
        registry.add_route(route).await.expect("add");
        let status = registry.get_route("pushmet-status").expect("route");
        let kinds: Vec<(usize, &str, &str)> = status
            .push_outputs
            .iter()
            .map(|o| (o.output, o.kind.as_str(), o.state))
            .collect();
        assert_eq!(
            kinds,
            [
                (1, "srt_push", "connecting"),
                (2, "rtmp_push", "connecting"),
                (3, "rtsp_push", "connecting"),
                (4, "udp_push", "connecting"),
                (5, "dashif_push", "connecting"),
                (6, "dashif_cmaf_push", "connecting"),
            ]
        );
        let json = serde_json::to_string(&status.push_outputs).expect("json");
        crate::testutil::assert_no_push_secret(&json);
        let render = crate::prometheus::install().render();
        let ours: Vec<&str> = render
            .lines()
            .filter(|l| l.starts_with("multimux_push_output_state") && l.contains("pushmet-status"))
            .collect();
        assert_eq!(ours.len(), 6 * 5, "{ours:#?}");
        crate::testutil::assert_no_push_secret(&ours.concat());
        assert_eq!(
            ours.iter().filter(|l| l.ends_with(" 1")).count(),
            6,
            "one live state per output: {ours:#?}"
        );
        registry
            .remove_route("pushmet-status")
            .await
            .expect("remove");
        let render = crate::prometheus::install().render();
        let after: Vec<&str> = render
            .lines()
            .filter(|l| l.starts_with("multimux_push_output_state") && l.contains("pushmet-status"))
            .collect();
        assert_eq!(after.len(), 6 * 5);
        assert!(after.iter().all(|l| l.ends_with(" 0")), "{after:#?}");
    }

    /// Shutting the registry down stops and unregisters every route.
    #[tokio::test]
    async fn shutdown_all_stops_every_route() {
        let registry = RouteRegistry::new(ctx_for_tests(), None);
        registry
            .add_route(rtsp_route("cam", "rtsp://127.0.0.1:1/cam"))
            .await
            .expect("add");
        registry.shutdown_all().await;
        assert!(
            registry.list_routes().is_empty(),
            "a shut-down registry must hold no routes"
        );
    }

    /// The admin JSON `kind` of every input variant is the literal an API
    /// client selects on.
    #[test]
    fn input_kind_names_are_the_admin_json_tokens() {
        let mut cases = vec![
            (
                serde_json::json!({ "type": "rtsp", "url": "rtsp://h/s" }),
                "rtsp",
            ),
            (
                serde_json::json!({
                    "type": "rtp", "addr": "127.0.0.1:5000", "sdp": "v=0",
                }),
                "rtp",
            ),
            (
                serde_json::json!({
                    "type": "ts_udp", "addr": "127.0.0.1:5000",
                }),
                "ts_udp",
            ),
            (
                serde_json::json!({ "type": "ts_http", "url": "http://h/x" }),
                "ts_http",
            ),
            (
                serde_json::json!({ "type": "hls_pull", "url": "http://h/x.m3u8" }),
                "hls_pull",
            ),
            (
                serde_json::json!({ "type": "dash_pull", "url": "http://h/x.mpd" }),
                "dash_pull",
            ),
            (
                serde_json::json!({ "type": "smooth_pull", "url": "http://h/x" }),
                "smooth_pull",
            ),
            (
                serde_json::json!({ "type": "rtmp", "listen": "127.0.0.1:1935" }),
                "rtmp",
            ),
            (
                serde_json::json!({ "type": "dashif_ingest", "listen": "127.0.0.1:8081" }),
                "dashif_ingest",
            ),
            (
                serde_json::json!({ "type": "srt", "listen": "127.0.0.1:9000" }),
                "srt",
            ),
            (
                serde_json::json!({ "type": "custom", "type_tag": "x" }),
                "custom",
            ),
        ];
        cases.push((
            serde_json::json!({ "type": "file", "path": "/srv/x.ts" }),
            "file",
        ));
        #[cfg(feature = "whip")]
        cases.push((
            serde_json::json!({ "type": "whip", "listen": "127.0.0.1:8080" }),
            "whip",
        ));
        for (json, expected) in cases {
            let input: InputSpec = serde_json::from_value(json.clone())
                .unwrap_or_else(|error| panic!("{json}: {error}"));
            assert_eq!(input_kind_name(&input), expected, "{json}");
        }
    }

    /// The runtime's `Debug` names the route and nothing credential-bearing.
    #[tokio::test]
    async fn route_runtime_debug_names_the_route_without_credentials() {
        let runtime = RouteRuntime {
            generation: 0,
            route: rtsp_route("cam", "rtsp://user:hunter2@host/s"),
            store: Arc::new(RouteHandle::new(RouteConfig::default())),
            outputs: Vec::new(),
            cancel: tokio_util::sync::CancellationToken::new(),
            handle: tokio::spawn(async {}),
            push_handles: Vec::new(),
            push_status: Vec::new(),
        };
        let debug = format!("{runtime:?}");
        assert!(debug.contains("cam"), "{debug}");
        assert!(!debug.contains("hunter2"), "{debug}");
        assert!(!debug.contains("user:"), "{debug}");
    }

    /// A `PendingRuntime` that is dropped without being disarmed cancels its
    /// route's token and aborts every task it spawned: a failed add/reload
    /// must not leave a half-built route running.
    #[tokio::test]
    async fn dropping_a_pending_runtime_tears_down_its_tasks() {
        let cancel = tokio_util::sync::CancellationToken::new();
        let handle = tokio::spawn(std::future::pending::<()>());
        let handle_probe = handle.abort_handle();
        let push = tokio::spawn(std::future::pending::<()>());
        let push_probe = push.abort_handle();
        let runtime = RouteRuntime {
            generation: 0,
            route: rtsp_route("x", "rtsp://host/x"),
            store: Arc::new(RouteHandle::new(RouteConfig::default())),
            outputs: Vec::new(),
            cancel: cancel.clone(),
            handle,
            push_handles: vec![push],
            push_status: Vec::new(),
        };
        drop(PendingRuntime::new(runtime));
        assert!(cancel.is_cancelled(), "the route token must be cancelled");
        for _ in 0..16 {
            tokio::task::yield_now().await;
        }
        assert!(
            handle_probe.is_finished(),
            "the ingest task must be aborted"
        );
        assert!(push_probe.is_finished(), "the push task must be aborted");
    }

    /// A parked request follows its route's retire token at most
    /// `MAX_REDISPATCHES` times, then is served by whatever router is live:
    /// without the bound a replacement storm would keep one request chasing
    /// tokens forever instead of answering.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_parked_request_follows_at_most_max_redispatch_replacements() {
        use crate::registry::{InputCtx, InputFactory};

        let dir = test_fixtures::process::scratch_dir("multimux-admin-redispatch");
        let config_path = dir.join("config.json");
        let mut ctx = ctx_for_tests();
        ctx.scheme_registry.register_input(
            "hold",
            Arc::new(|ctx: InputCtx| Ok(tokio::spawn(async move { ctx.cancel.cancelled().await })))
                as InputFactory,
        );
        let route = |version: u32| {
            let mut route = rtsp_route("live", "rtsp://host/live");
            route.input = InputSpec::Custom {
                type_tag: "hold".to_string(),
                params: serde_json::json!({ "version": version }),
            };
            route
        };
        let write = |version: u32| {
            let config = serde_json::json!({
                "routes": [{
                    "name": "live",
                    "input": {
                        "type": "custom",
                        "type_tag": "hold",
                        "params": { "version": version },
                    },
                    "outputs": ["llhls"],
                }],
            });
            std::fs::write(
                &config_path,
                serde_json::to_vec_pretty(&config).expect("serialize config"),
            )
            .expect("write config");
        };
        write(0);
        let registry = RouteRegistry::new(ctx, Some(config_path.clone()));
        registry.add_route(route(0)).await.expect("first add");

        let mut service = DynamicMediaService {
            registry: Arc::clone(&registry),
            remote_addr: "127.0.0.1:12345".parse().expect("addr"),
        };
        let request = Request::builder()
            .uri("/live/media.m3u8?_HLS_msn=5&_HLS_part=0")
            .body(Body::empty())
            .expect("request");
        let call = tokio::spawn(async move { service.call(request).await });
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while !registry
            .hooks
            .log
            .lock()
            .iter()
            .any(|line| line == "attempt:1")
        {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the request never started: {:?}",
                registry.hooks.log.lock()
            );
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        assert!(
            !call.is_finished(),
            "the request must be parked, not answered"
        );

        let cap = MAX_REDISPATCHES + 1;
        let mut reached = false;
        for version in 1..=(MAX_REDISPATCHES as u32 + 4) {
            write(version);
            registry.reload().await.expect("reload");
            settle().await;
            if registry
                .hooks
                .log
                .lock()
                .contains(&format!("attempt:{cap}"))
            {
                reached = true;
            }
        }
        let log = registry.hooks.log.lock().clone();
        assert!(
            reached,
            "the request never reached the redispatch cap: {log:?}"
        );
        assert!(
            !log.contains(&format!("attempt:{}", cap + 1)),
            "a replacement past the cap was followed again: {log:?}"
        );
        call.abort();
    }

    /// MUTATION VERIFIED: changing `add_route`'s validation call from
    /// `route.validate_standalone()?` to always `Ok(())` (skip validation
    /// entirely) makes this test fail: `add_route` returns `Ok(..)` for an
    /// empty-outputs route instead of `Err(ConfigInvalid { .. })`.
    /// Recompiled and re-run to confirm, then reverted.
    #[tokio::test]
    async fn add_route_rejects_invalid_route_before_mutating() {
        let registry = RouteRegistry::new(ctx_for_tests(), None);
        let bad = Route {
            damage_policy: Default::default(),
            name: "cam1".to_string(),
            input: InputSpec::Rtsp {
                url: "rtsp://host/a".to_string(),
                auth: None,
                rtsp_version: Default::default(),
                tls: Default::default(),
            },
            outputs: Vec::new(),
            dvr: DvrConfig::default(),
            ts_hls_cut: Default::default(),
            ts_hls_idr_fallback: Default::default(),
            declared_bandwidth_bps: None,
            audio_renditions: Vec::new(),
            audio_rendition_sources: Vec::new(),
            closed_caption_overrides: Vec::new(),
            audio_profiles: Vec::new(),
            subtitles: true,
        };
        let err = registry
            .add_route(bad)
            .await
            .expect_err("empty outputs must be rejected");
        assert!(matches!(err, crate::MultimuxError::ConfigInvalid { .. }));
        assert!(
            registry.list_routes().is_empty(),
            "a rejected add must leave the registry empty"
        );
    }

    /// a reload plans `z` as "added", an admin add of `z` (different config) finishes
    /// while the reload waits for z's name lock; the re-plan sees `z` as "changed" but compares
    /// only the touched NAMES, so the stale plan installs z over the live runtime without
    /// draining it.
    #[tokio::test]
    async fn a_reload_planned_before_a_concurrent_add_does_not_leak_the_added_runtime() {
        let dir = test_fixtures::process::scratch_dir("audit14-reload");
        let path = dir.join("config.json");
        std::fs::write(
            &path,
            r#"{"routes":[{"name":"z","input":{"type":"rtsp","url":"rtsp://127.0.0.1:554/z2"},"outputs":["llhls"]}]}"#,
        )
        .unwrap();
        let registry = RouteRegistry::new(ctx_for_tests(), Some(path));
        let gate = TestHooks::gate(&registry.hooks.floor_gates, "z");

        let add = tokio::spawn({
            let registry = Arc::clone(&registry);
            async move {
                registry
                    .add_route(rtsp_route("z", "rtsp://127.0.0.1:554/z1"))
                    .await
            }
        });
        settle().await;
        let reload = tokio::spawn({
            let registry = Arc::clone(&registry);
            async move { registry.reload().await }
        });
        settle().await;

        gate.notify_one();
        add.await.expect("task").expect("add z");
        let first_runtime_cancel = registry
            .inner
            .read()
            .get("z")
            .expect("z installed")
            .cancel
            .clone();
        // The reload reads z's floor again on its second plan: keep opening the gate.
        let opener = tokio::spawn({
            let gate = Arc::clone(&gate);
            async move {
                loop {
                    gate.notify_one();
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
            }
        });
        let summary = tokio::time::timeout(std::time::Duration::from_secs(20), reload)
            .await
            .expect("reload finishes")
            .expect("task")
            .expect("reload");
        opener.abort();
        assert!(
            first_runtime_cancel.is_cancelled(),
            "the runtime the add installed was replaced without being cancelled/drained \
             (summary: {summary:?})"
        );
    }

    /// a reload that restarts a CHANGED route reads its archive floor while the old
    /// runtime is still live and writing; the old runtime is drained only after the new one is
    /// installed, so the new runtime can number below a segment the old one still writes.
    #[tokio::test]
    async fn a_changed_route_reads_its_archive_floor_only_after_the_old_runtime_drained() {
        let dir = test_fixtures::process::scratch_dir("audit14-changed");
        let path = dir.join("config.json");
        std::fs::write(
            &path,
            r#"{"routes":[{"name":"z","input":{"type":"rtsp","url":"rtsp://127.0.0.1:554/z2"},"outputs":["llhls"]}]}"#,
        )
        .unwrap();
        let registry = RouteRegistry::new(ctx_for_tests(), Some(path));
        registry
            .add_route(rtsp_route("z", "rtsp://127.0.0.1:554/z1"))
            .await
            .expect("add z");
        let old_cancel = registry.inner.read().get("z").expect("z").cancel.clone();
        let gate = TestHooks::gate(&registry.hooks.floor_gates, "z");
        let reload = tokio::spawn({
            let registry = Arc::clone(&registry);
            async move { registry.reload().await }
        });
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let drained_when_floor_is_read = old_cancel.is_cancelled();
        gate.notify_one();
        let _ = reload.await;
        assert!(
            drained_when_floor_is_read,
            "the archive floor of the changed route z was read while the old runtime was live"
        );
    }

    /// The archive of a changed route is read after its old runtime stopped.
    /// One that cannot be read then must not take the reload, and with it
    /// every changed route, down (#5225).
    #[tokio::test]
    async fn a_reload_keeps_every_changed_route_when_an_archive_cannot_be_read() {
        let root = test_fixtures::process::scratch_dir("multimux-reload-damaged");
        let path = root.join("config.json");
        let routes: Vec<serde_json::Value> = ["bad", "good"]
            .iter()
            .map(|name| {
                serde_json::json!({
                    "name": name,
                    "input": { "type": "rtsp", "url": "rtsp://127.0.0.1:9/changed" },
                    "outputs": ["llhls"],
                    "dvr": {
                        "enabled": true,
                        "archive_root": root.join("archives"),
                        "retention_periods": 2,
                    },
                })
            })
            .collect();
        std::fs::write(&path, serde_json::json!({ "routes": routes }).to_string()).expect("config");
        let registry = RouteRegistry::new(ctx_for_tests(), Some(path));
        for name in ["bad", "good"] {
            registry
                .add_route(dvr_route(&root.join("archives"), name))
                .await
                .expect("add");
        }
        std::fs::create_dir_all(root.join("archives")).expect("archives");
        std::fs::write(root.join("archives/bad"), b"not a directory").expect("damage");

        let summary = registry.reload().await.expect("reload");
        assert_eq!(summary.changed, ["bad", "good"]);
        let error = |name: &str| {
            let status = registry.get_route(name).expect("route");
            registry.report(status).recording_error
        };
        assert!(error("bad").expect("not recorded").contains("bad"));
        assert_eq!(error("good"), None);
    }

    /// `ReloadSummary` is `#[non_exhaustive]`, so a name set this crate has not
    /// a field for can be added later without breaking a consumer, and the four
    /// lists an admin client reads are the ones the reload computed.
    #[test]
    fn reload_summary_reports_every_name_set() {
        let summary = ReloadSummary::new(
            vec!["a".to_string()],
            vec!["b".to_string()],
            vec!["c".to_string()],
            vec!["d".to_string()],
        );
        let json = serde_json::to_value(&summary).expect("summary serializes");
        assert_eq!(json["added"], serde_json::json!(["a"]));
        assert_eq!(json["removed"], serde_json::json!(["b"]));
        assert_eq!(json["changed"], serde_json::json!(["c"]));
        assert_eq!(json["unchanged"], serde_json::json!(["d"]));
    }
    /// #4953: the admin-configured server entry builds its request budget
    /// through the same constructor as the plain entry, so a caller's idle
    /// deadline and per-peer share cannot be silently ignored there.
    #[test]
    fn admin_configured_entry_uses_the_callers_request_budget() {
        use std::time::Duration;
        let mut config = Config::default();
        config.admin = Some(crate::config::AdminSpec {
            bind: "127.0.0.1:18081".to_string(),
            auth: crate::config::OutputAuthSpec::Basic {
                username: "admin".to_string(),
                password: "secret-admin-password".to_string(),
            },
            allowed_roots: Vec::new(),
        });
        config.idle_write_timeout = Duration::from_millis(123);
        config.max_concurrent_requests_per_ip = Some(7);
        let ctx = registry_context(&config, &SchemeRegistry::new(), None).expect("context");
        assert_eq!(
            serve_config_from_admin(&config).idle_write(),
            Duration::from_millis(123)
        );
        assert_eq!(ctx.budget.max_per_peer(), Some(7));
    }

    /// #5186: an admin API whose routes may name any path says so at startup.
    /// The unknown auth scheme ends the start before anything is bound.
    #[tokio::test]
    async fn an_unconfined_admin_api_is_warned_about_at_startup() {
        let root = std::env::current_dir().expect("cwd").display().to_string();
        for (roots, warnings) in [(Vec::new(), 1), (vec![root], 0)] {
            let (log, _guard) = crate::source::damage_log_tests::capture();
            let mut config = Config::default();
            config.admin = Some(
                crate::config::AdminSpec::new(
                    "127.0.0.1:0".to_string(),
                    crate::config::OutputAuthSpec::Custom {
                        type_tag: "not-registered".to_string(),
                        params: serde_json::Value::Null,
                    },
                )
                .with_allowed_roots(roots),
            );
            serve_with_admin(config, SchemeRegistry::new(), None, None)
                .await
                .expect_err("an unknown auth scheme fails the start");
            let lines = log.all_lines();
            let warned = lines
                .iter()
                .filter(|l| l.contains("WARN") && l.contains("admin.allowed_roots"))
                .count();
            assert_eq!(warned, warnings, "{lines:?}");
        }
    }
}
