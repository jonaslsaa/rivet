//! `net.minecraft.server` — the server surface.
//!
//! `ServerConfig` is the immutable config snapshot (OWNERSHIP "config
//! snapshots" exception — `Arc`-shared), `Server` owns the configuration and
//! runs the two halves of the M1 spine: the tokio-side accept loop
//! (`ServerConnectionListener`) and the sync tick thread (`tick::ServerTickLoop`,
//! OWNERSHIP "one owner: the tick thread"). The connection registry is the only
//! shared mutable structure — the OWNERSHIP "connection registry" exception.

pub mod dataconverter;
pub mod dedicated;
pub mod gametest;
pub mod interaction;
pub mod keepalive;
pub mod level;
pub mod lighting;
pub mod movement_math;
pub mod movement_trace;
pub mod network;
pub mod player;
pub mod players;
pub mod status;
pub mod teleport_ack;
pub mod tick;

use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::mpsc;

use crate::server::tick::TickContext;
use crate::server::tick::channels::LifecycleEvent;
use network::server_connection_listener::ServerConnectionListener;
use tick::endpoint::NetworkEndpoint;
use tick::shutdown::Shutdown;
use tick::time::RealTime;
use tick::time::TickTime;
use tick::{ServerTickLoop, TickScheduler, TickStats, Tickable};

/// `ServerConnectionListener` port config plus the tick-loop knobs (issue #93).
/// Fields are immutable after startup.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// Startup snapshot shared by the tick owner and network listeners.
    pub properties: dedicated::DedicatedServerProperties,
    /// `ServerConnectionListener.startTcpServerListener(InetAddress, int)`.
    pub bind_host: IpAddr,
    /// Server port (Paper default 25565).
    pub port: u16,
    /// Slice-local safety cap on concurrent TCP connections. Paper has no
    /// pre-login TCP cap; it rejects at login via max-players (sub-issue #101).
    /// This bound deterministically closes sockets beyond it so a misbehaving
    /// client cannot pile up accepted connections on the tokio side.
    pub max_connections: usize,
    /// Per-connection read timeout (Paper `new ReadTimeoutHandler(30)` seconds).
    pub read_timeout: Duration,
    /// Compression threshold — Paper `MinecraftServer.getCompressionThreshold()`
    /// returns `256`; a negative value disables compression. Sent to the client
    /// in `ClientboundLoginCompressionPacket` and applied by
    /// `Connection::setupCompression` at login.
    pub compression_threshold: i32,
    /// Tick interval — Paper `TickRateManager.nanosecondsPerTick()` = 1s / 20.
    pub tick_interval: Duration,
    /// Max backlogged ticks the schedule catches up before dropping (Paper
    /// `GlobalConfiguration misc.catchupTicks`, default 5).
    pub catchup_ticks: u64,
    /// Per-connection inbound (network→tick) channel capacity.
    pub inbound_channel_capacity: usize,
    /// Per-connection outbound (tick→network) channel capacity.
    pub outbound_channel_capacity: usize,
    /// Network→tick lifecycle/registration channel capacity.
    pub lifecycle_capacity: usize,
    /// Live play sessions: when set, `Server::new` wires the tick-owned
    /// [`PlayerSessionManager`](player::session::PlayerSessionManager) that
    /// consumes configuration→play handoffs and fires the join burst (issue
    /// #101 Slice B). Off by default so the offline-login tests exercise the
    /// handoff seam without the burst; the M1 binary enables it.
    pub enable_join: bool,
    /// The keepalive kick limit (`paper.playerconnection.keepalive`, issue
    /// #236). Paper's default 30s is pinned; a shorter value lets the live
    /// keepalive tests exercise the timeout window without a half-minute wait
    /// each (the 1s transmit cadence is never configurable, as in Java).
    pub keepalive_timeout: Duration,
    /// Disposable world copy supplied by the load-world harness. `None` keeps
    /// the deterministic no-level superflat boot path.
    pub level_path: Option<PathBuf>,
    /// Resolved Paper GlobalConfiguration.time.affectsAllWorlds. The default
    /// is per-world; enabling global ownership requires its server manager.
    pub time_affects_all_worlds: bool,
    /// The world seed for the generated world (`--seed` CLI argument; Paper
    /// `level-seed`). The superflat no-level boot uses it for the world object
    /// and the login packet's obfuscated seed; the region-backed boot always
    /// reads the real seed from `world_gen_settings.dat` instead (loaded-world
    /// behavior is untouched). Defaults to the M1 superflat fixture seed.
    pub seed: i64,
    /// Resolved world feature snapshot shared with configuration listeners.
    /// try_new replaces this from actual boot settings; the no-level M1
    /// fixture explicitly uses WorldDataConfiguration.DEFAULT.
    pub enabled_features: rivet_world::flag::FeatureFlagSet,
}

impl Default for ServerConfig {
    fn default() -> Self {
        ServerConfig {
            properties: dedicated::DedicatedServerProperties::default(),
            bind_host: IpAddr::from([0, 0, 0, 0]),
            port: 25565,
            max_connections: 100,
            read_timeout: Duration::from_secs(30),
            compression_threshold: 256,
            tick_interval: Duration::from_millis(50),
            catchup_ticks: 5,
            inbound_channel_capacity: 1024,
            outbound_channel_capacity: 1024,
            lifecycle_capacity: 256,
            enable_join: false,
            keepalive_timeout: Duration::from_secs(30),
            level_path: None,
            time_affects_all_worlds: false,
            seed: level::ServerLevelConfig::M1_FIXTURE_SEED,
            enabled_features: rivet_world::level::world_data_configuration::WorldDataConfiguration::default_config().enabled_features().clone(),
        }
    }
}

/// The server: owns the immutable config, the network→tick lifecycle channel,
/// and the shutdown signal; runs the accept loop and the tick thread. Mirrors
/// `MinecraftServer` owning a `ServerConnectionListener` plus the "Server
/// thread".
pub struct Server {
    config: Arc<ServerConfig>,
    endpoint: Arc<NetworkEndpoint>,
    shutdown: Arc<Shutdown>,
    stats: Arc<TickStats>,
    tickables: Vec<Tickable>,
    lifecycle_rx: Option<mpsc::Receiver<LifecycleEvent>>,
    /// The login `is_flat` flag this server advertises: `ServerLevel.isFlat()`
    /// of the booted region-backed world (the real generator type from
    /// `world_gen_settings.dat`), or the superflat default `true` when no disk
    /// level is configured. The session manager consumes the authoritative
    /// `JoinConfig.is_flat`; this copy makes the `try_new` wiring observable
    /// to integration tests.
    join_is_flat: bool,
    /// The seed the session's level advertises — the region-backed world's real
    /// `ServerLevel.seed()` (from `world_gen_settings.dat`) when a disk level is
    /// configured, or the config's generated-world seed (the no-level superflat
    /// boot's seed, defaulting to the M1 fixture) otherwise. Mirrors
    /// [`Self::join_is_flat`]; makes the `try_new` seed wiring observable to
    /// integration tests without exposing the session's level.
    join_seed: i64,
}

impl Server {
    pub fn new(config: ServerConfig) -> Self {
        Self::try_new(config).expect(
            "Server::new supports only the default no-level superflat boot; \
             use Server::try_new when config.level_path is set",
        )
    }

    /// Build the server, surfacing typed region-backed capability boundaries
    /// before the binary announces readiness.
    pub fn try_new(mut config: ServerConfig) -> Result<Self, level::RegionBackedBootError> {
        if config.time_affects_all_worlds {
            return Err(
                level::level_clock_runtime::LevelClockError::GlobalClockManagerUnavailable.into(),
            );
        }
        // World selection is independent of whether the live join manager is
        // installed. A requested disk level must never be silently ignored and
        // replaced by superflat for a library caller with `enable_join=false`.
        let region_level = config
            .level_path
            .as_deref()
            .map(|root| {
                level::region_backed::boot_level_with_time_policy(
                    root,
                    config.time_affects_all_worlds,
                )
            })
            .transpose()?;
        config.enabled_features = region_level.as_ref().map_or_else(
            || rivet_world::level::world_data_configuration::WorldDataConfiguration::default_config().enabled_features().clone(),
            |level| level.boot_settings().expect("region boot finalizes pack settings").enabled_features().clone(),
        );
        // StoredUserList removes expired entries on the tick thread.
        let player_lists = std::mem::take(&mut config.properties.player_lists);
        let config = Arc::new(config);
        let shutdown = Arc::new(Shutdown::new());
        let (lifecycle_tx, lifecycle_rx) = mpsc::channel(config.lifecycle_capacity);
        let status = status::StatusCache::new(&config.properties);
        let endpoint = Arc::new(NetworkEndpoint::new(
            lifecycle_tx,
            shutdown.clone(),
            status.subscribe(),
        ));
        let mut tickables: Vec<Tickable> = Vec::new();
        // Live play sessions (issue #101 Slice B): the tick-owned session manager
        // that consumes configuration→play handoffs and fires the join burst. Off
        // by default so the offline-login tests exercise the handoff seam without
        // the burst; the M1 binary enables it. The session manager is moved into
        // the tick thread by `serve` (`std::mem::take`).
        //
        // The login flags this server advertises are read from the *selected*
        // session level after world selection: the region-backed overworld (real
        // generator type and seed from `world_gen_settings.dat`) when a disk
        // level is configured, the superflat default otherwise. Deriving the
        // mirrors from the authoritative session level (rather than an
        // independently recomputed `region_level`) means a broken
        // `session.level` swap is caught by the integration tests, not silently
        // masked.
        let (join_is_flat, join_seed) = if config.enable_join {
            let mut session =
                player::session::default_session_config(config.compression_threshold, config.seed);
            if let Some(level) = region_level {
                session.level = level;
                // `ServerLevel.isFlat()` drives the login packet's `is_flat`
                // flag: the region-backed overworld (real generator type from
                // `world_gen_settings.dat`) advertises not-flat, while the
                // superflat default stays flat.
                session.join.is_flat = session.level.is_flat();
            }
            session.keepalive_timeout_ns = config.keepalive_timeout.as_nanos() as i64;
            session.join.max_players = config.properties.max_players;
            session.player_lists = *player_lists;
            session.status = status;
            let level = &session.level;
            let flags = (level.is_flat(), level.seed());
            tickables.push(player::session::session_manager_tickable(session));
            flags
        } else {
            let mut players =
                players::PlayerList::new(*player_lists, config.properties.max_players);
            tickables.push(Box::new(move |ctx| {
                // A login-only library boot has no placed players to replace.
                let duplicates = players.tick_logins(ctx);
                debug_assert!(duplicates.is_empty());
            }));
            // No live session manager installed: what a session would advertise
            // is the booted region-backed world, or the config's generated-world
            // seed for the no-level superflat boot.
            (
                region_level
                    .as_ref()
                    .map(level::ServerLevel::is_flat)
                    .unwrap_or(true),
                region_level
                    .as_ref()
                    .map(level::ServerLevel::seed)
                    .unwrap_or(config.seed),
            )
        };
        Ok(Server {
            config,
            endpoint,
            shutdown,
            stats: Arc::new(TickStats::default()),
            tickables,
            lifecycle_rx: Some(lifecycle_rx),
            join_is_flat,
            join_seed,
        })
    }

    /// Register a tickable that runs every tick on the tick thread. Tests use
    /// this to observe tick processing; play-state systems land here later.
    pub fn with_tickable(
        mut self,
        tickable: impl FnMut(&mut TickContext) + Send + 'static,
    ) -> Self {
        self.tickables.push(Box::new(tickable));
        self
    }

    /// Live tick-thread counters (tick number, connected connections).
    pub fn stats(&self) -> Arc<TickStats> {
        Arc::clone(&self.stats)
    }

    /// The shutdown handle, for a signal handler / external caller.
    pub fn shutdown_handle(&self) -> Arc<Shutdown> {
        Arc::clone(&self.shutdown)
    }

    /// Request orderly shutdown: the accept loop stops, connection tasks close,
    /// and the tick thread drains and exits.
    pub fn shutdown(&self) {
        self.endpoint.shutdown();
    }

    /// The immutable config snapshot.
    pub fn config(&self) -> &ServerConfig {
        &self.config
    }

    /// The login `is_flat` flag this server advertises — the booted
    /// region-backed world's `ServerLevel.isFlat()` (real generator type from
    /// `world_gen_settings.dat`), or the superflat default `true` when no disk
    /// level is configured. The session manager consumes the authoritative
    /// `JoinConfig.is_flat` (wired from this value in `try_new`); this accessor
    /// makes the wiring observable to integration tests.
    pub fn join_is_flat(&self) -> bool {
        self.join_is_flat
    }

    /// The seed the session's level advertises — the real region-backed seed or
    /// the config's generated-world seed.
    pub fn join_seed(&self) -> i64 {
        self.join_seed
    }

    /// Bind the TCP listener without accepting yet (tests use this to learn the
    /// ephemeral port from `TcpListener::local_addr`).
    pub async fn bind(&self) -> std::io::Result<tokio::net::TcpListener> {
        ServerConnectionListener::new(
            self.config.clone(),
            Arc::clone(&self.endpoint),
            Arc::clone(&self.shutdown),
        )
        .bind()
        .await
    }

    /// Serve on an already-bound listener: spawn the tick thread, then run the
    /// accept loop until shutdown, then join the tick thread. If the future is
    /// dropped before that (cancellation, runtime teardown), the [`TickThread`]
    /// guard requests shutdown so the tick thread stops ticking and exits on its
    /// own instead of leaking.
    pub async fn serve(mut self, listener: tokio::net::TcpListener) -> std::io::Result<()> {
        let lifecycle_rx = self
            .lifecycle_rx
            .take()
            .expect("Server::serve called more than once");

        // Spawn the tick thread first, so registrations from the accept loop
        // below have a receiver to land in.
        let config = Arc::clone(&self.config);
        let shutdown = Arc::clone(&self.shutdown);
        let tickables = std::mem::take(&mut self.tickables);
        let stats = Arc::clone(&self.stats);
        let tick_handle = std::thread::Builder::new()
            .name("rivet-tick".into())
            .spawn(move || {
                let time: Arc<dyn TickTime> = Arc::new(RealTime::new(Arc::clone(&shutdown)));
                let scheduler = TickScheduler::new(
                    config.tick_interval.as_nanos(),
                    config.catchup_ticks,
                    time.now_nanos(),
                );
                let loop_ =
                    ServerTickLoop::new(scheduler, time, shutdown, lifecycle_rx, tickables, stats);
                loop_.run();
            })
            .expect("spawn tick thread");
        let tick_thread = TickThread::new(Arc::clone(&self.shutdown), tick_handle);

        // Accept loop until shutdown, then join the tick thread.
        let listener_ = ServerConnectionListener::new(
            self.config.clone(),
            Arc::clone(&self.endpoint),
            Arc::clone(&self.shutdown),
        );
        let result = listener_.serve(listener).await;

        // Normal path: the tick thread sees shutdown too (idempotent) and is
        // joined before serve returns.
        tick_thread.join();
        result
    }

    /// Bind and serve (the binary entry path).
    pub async fn run(self) -> std::io::Result<()> {
        let listener = self.bind().await?;
        self.serve(listener).await
    }
}

/// Owns the spawned tick OS thread for `Server::serve`.
///
/// On the normal path, [`TickThread::join`] requests shutdown and joins the
/// thread before `serve` returns. If the `serve` future is dropped first —
/// cancellation, runtime teardown, a panic in the accept loop — `Drop` requests
/// shutdown and briefly waits for the loop to observe it (its idle sleep wakes
/// on the condvar), joining when it exits; only a thread still running after the
/// grace period is detached (`JoinHandle` dropped). A detached thread always
/// exits on its own once it observes the flag (it cannot loop forever), so the
/// handle is never the thing keeping it alive.
struct TickThread {
    shutdown: Arc<Shutdown>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl TickThread {
    fn new(shutdown: Arc<Shutdown>, handle: std::thread::JoinHandle<()>) -> Self {
        TickThread {
            shutdown,
            handle: Some(handle),
        }
    }

    /// Request shutdown and join the tick thread (the accept loop has returned).
    fn join(mut self) {
        self.shutdown.request();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for TickThread {
    fn drop(&mut self) {
        // Cancelled before `join`: request shutdown so the loop wakes from its
        // idle sleep, then wait briefly for it to exit. The drop may run on an
        // async worker (task cancellation), so the wait is bounded — a short
        // sleep loop is acceptable here because the thread is exiting anyway
        // (the flag is set, so its idle wait wakes immediately and the loop
        // terminates). Joining when it exits reclaims the OS thread rather than
        // leaving a short-lived detached thread behind; anything still running
        // after the grace period finishes independently and detaches cleanly.
        self.shutdown.request();
        if let Some(handle) = self.handle.take() {
            let deadline = Instant::now() + Duration::from_millis(100);
            while !handle.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
            }
            if handle.is_finished() {
                let _ = handle.join();
            }
        }
    }
}
