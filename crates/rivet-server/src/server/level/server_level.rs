//! Port of `net.minecraft.server.level.ServerLevel` (MC 26.2, Paper) — the
//! minimal M1 slice (issue #156).
//!
//! Java source: `working/Paper/paper-server/src/minecraft/java/net/minecraft/
//! server/level/ServerLevel.java` (2997 lines).
//!
//! Owned by the `mc.server.level` residual manifest unit (#227). This slice
//! ports only the M1 world object behind the single superflat spawn chunk
//! (issue #156): the dimension key, the respawn data (`LevelData.RespawnData`),
//! the height access (minY/height), the sea level, and the `ChunkMap` owner.
//! The tick method, entity storage, weather, game rules, and the full `Level`
//! base surface are deferred with the owning units. The bounded authoritative
//! game-time accessor needed for explicit chunk-save `LastUpdate` is included.
//!
//! Per OWNERSHIP §Ownership tree the world is tick-thread-owned (the "one
//! owner: the tick thread" rule): the `ServerLevel` lives on the tick thread
//! and is never `Arc<RwLock>`-shared. Cross-thread consumers (network, worker
//! pools) resolve chunk/level data through tick-thread confinement or the
//! immutable config snapshot.
//!
//! `LevelData.RespawnData` is the Java record `(GlobalPos, yaw, pitch)`, ported
//! once in `rivet_world::level` (issue #232) and imported here; the superflat
//! spawn is `BlockPos(0, -63, 0)` — `FlatLevelSource.getSpawnHeight` returns
//! `minY + min(height, layers.size()) = -64 + min(384, 1) = -63`, and the spawn
//! chunk is the chunk containing it, `(0,0)`.
//!
//! RivetTodo(#227): the `Level` base surface (tick, `getBlockState`,
//! entities, time, weather, game rules), the `ServerLevel.tick` phases, and the
//! `ServerLevelData` storage half are deferred with the owning residual unit.
//! The `dimensionType()` holder is not wired yet (`Holder<DimensionType>` needs
//! a runtime `RegistryAccess`; issue #126).

use rivet_registry::Identifier;
use rivet_registry::ResourceKey;
use rivet_registry::core::{BlockPos, ChunkPos};
use rivet_registry::registries::{self, Level};
use rivet_world::level::RespawnData;
use rivet_world::superflat::{SUPERFLAT_HEIGHT, SUPERFLAT_MIN_Y};

use super::chunk_map::ChunkMap;
use super::chunk_storage_worker::{
    ChunkSave, ChunkStorageWorker, StorageWorkerError, StorageWorkerOutcome,
};
use super::chunk_tracking_view::ChunkTrackingView;
use super::generated_chunk_owner::{GeneratedChunkOwner, GenerationReadiness};
use super::generated_world::OverworldGenerator;
#[path = "level_block_entity_backend.rs"]
mod block_entity_backend;
#[path = "level_block_mutation.rs"]
mod block_mutation;
pub use block_mutation::{LiveBlockEffect, LiveBlockMutationError, LiveBlockMutationServices};
#[path = "level_world_time.rs"]
mod world_time;
pub use world_time::{
    FunctionCallback, LevelWorldTime, ScheduledFunctionExecutor, UnavailableScheduledFunctions,
    WorldTimeError,
};
#[path = "level_neighbor_updates.rs"]
mod neighbor_updates;
pub use neighbor_updates::{
    LiveNeighborServices, LiveNeighborUpdater, dispatch_live_block_effect,
    postprocess_fluid_tick_live, postprocess_liquid_tick_live, postprocess_set_block_live,
};
#[path = "level_entity_runtime.rs"]
mod entity_runtime;
#[path = "level_full_activation.rs"]
mod full_activation;
pub use block_entity_backend::BlockEntityWorldServices;
pub use full_activation::{
    FullActivationCause, FullActivationContext, FullActivationError, FullActivationStage,
};
#[cfg(unix)]
#[path = "generated_poi_runtime.rs"]
mod poi_runtime;
#[path = "level_tick_runtime.rs"]
mod tick_runtime;
use super::level_chunk::LevelChunkSaveError;
use super::player_chunk_loader::ChunkSendReadiness;
use super::region_backed::{RegionBackedBootError, RegionChunkSource};
pub use entity_runtime::{EntityChunkUnloadFailure, LevelEntityError};
#[path = "level_environment_runtime.rs"]
mod environment_runtime;
#[path = "level_holder_transitions.rs"]
mod holder_transitions;
#[path = "level_post_process.rs"]
mod post_process;
pub use holder_transitions::{
    HolderTransitionAuthority, HolderTransitionEffect, HolderTransitionError,
};
#[cfg(unix)]
pub use poi_runtime::GeneratedPoiError;
pub use post_process::{GenerationPostProcessError, GenerationPostProcessServices};
use rivet_world::chunk::status::ChunkStatus;
use std::sync::Arc;
pub use tick_runtime::{BlockTickContainers, FluidTickContainers, TickRuntimeError};

/// How the player send path handles a position absent from `ChunkMap`.
/// Repeating spawn content is confined to the legacy no-level fixture;
/// region-backed worlds require an actually loaded coordinate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MissingChunkPolicy {
    RepeatSpawnFixture,
    RequireLoaded,
}

/// Outcome of one explicit tick-thread normal-save attempt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NormalSaveResult {
    /// The canonical chunk was clean and no snapshot or enqueue occurred.
    SkippedClean,
    /// An owned snapshot was accepted by the bounded storage worker.
    Enqueued,
}

/// Why an explicit normal save did not enqueue its owned request.
#[derive(Debug, thiserror::Error)]
pub enum NormalSaveError {
    #[error("chunk {0:?} is not loaded")]
    MissingChunk(ChunkPos),
    #[error(transparent)]
    Snapshot(#[from] LevelChunkSaveError),
    #[error("chunk save enqueue was rejected after dirty recovery")]
    EnqueueRejected(ChunkSave),
}

/// `Level.OVERWORLD` — `ResourceKey.create(Registries.DIMENSION,
/// Identifier.withDefaultNamespace("overworld"))`.
pub fn overworld_dimension() -> ResourceKey<Level> {
    ResourceKey::create(
        &*registries::DIMENSION,
        Identifier::with_default_namespace("overworld"),
    )
}

/// The config that builds the M1 superflat world (issue #156). Immutable after
/// construction — the world's constants and spawn geometry are fixed so the
/// M1 `chunk_count` and spawn chunk are deterministic across boots.
#[derive(Clone, Debug)]
pub struct ServerLevelConfig {
    /// The dimension key (`Level.OVERWORLD` for the M1 world).
    pub dimension: ResourceKey<Level>,
    /// The world seed. The default is the M1 superflat fixture 42 (the #153
    /// capture's `level-seed=42` flat world, which the byte-exact join-burst
    /// fixtures pin); the server boot path supplies the generated-world seed
    /// from `ServerConfig.seed` (the `--seed` CLI argument) instead, and the
    /// region-backed boot reads the real seed from `world_gen_settings.dat`.
    pub seed: i64,
    /// The superflat world's min Y (`min_y=-64`).
    pub min_y: i32,
    /// The superflat world's height (`height=384`).
    pub height: i32,
    /// The superflat sea level (`FlatLevelSource.getSeaLevel()` returns -63).
    pub sea_level: i32,
    /// The spawn chunk (`(0,0)`, the chunk containing the `(0, -63, 0)` spawn).
    pub spawn_chunk: ChunkPos,
    /// The respawn data (spawn position + angles).
    pub respawn_data: RespawnData,
    /// The view distance (the `view-distance=4` fixture).
    pub view_distance: i32,
    /// The simulation distance (the `simulation-distance=4` fixture) — the
    /// tick-thread driver of `ClientboundSetSimulationDistancePacket` and the
    /// Moonrise `tickViewDistance` (issue #100).
    pub simulation_distance: i32,
    /// Policy for absent view chunks. The legacy no-level fixture repeats
    /// spawn content; region-backed composition requires loaded coordinates.
    pub missing_chunk_policy: MissingChunkPolicy,
    /// `ServerLevel.isFlat()` — `generator instanceof FlatLevelSource`. True
    /// for the deterministic superflat world; the region-backed boot derives it
    /// from the real generator type in `world_gen_settings.dat`
    /// (`minecraft:noise` → not flat), which the session wires into the login
    /// packet's `is_flat` flag.
    pub is_flat: bool,
}

impl ServerLevelConfig {
    /// The M1 superflat fixture seed — the #153 capture's `level-seed=42` flat
    /// world, which the byte-exact join-burst fixtures pin (`obfuscate_seed(42)`).
    /// Single source of truth for the fixture value so a recapture changes one
    /// constant instead of stale literals at every test call site.
    pub const M1_FIXTURE_SEED: i64 = 42;
}

impl Default for ServerLevelConfig {
    fn default() -> Self {
        let dimension = overworld_dimension();
        let spawn_pos = BlockPos::new(0, SUPERFLAT_MIN_Y + 1, 0); // y = -63
        ServerLevelConfig {
            dimension: dimension.clone(),
            // The M1 superflat fixture seed (see
            // [`ServerLevelConfig::M1_FIXTURE_SEED`]). The server boot path
            // overrides it from `ServerConfig.seed`; loaded worlds use their
            // real seed from `world_gen_settings.dat`.
            seed: Self::M1_FIXTURE_SEED,
            min_y: SUPERFLAT_MIN_Y,
            height: SUPERFLAT_HEIGHT,
            sea_level: -63,
            spawn_chunk: ChunkPos::containing(&spawn_pos),
            respawn_data: RespawnData::of(dimension.clone(), spawn_pos, 0.0, 0.0),
            view_distance: 4,
            simulation_distance: 4,
            missing_chunk_policy: MissingChunkPolicy::RepeatSpawnFixture,
            is_flat: true,
        }
    }
}

/// `net.minecraft.server.level.ServerLevel` — the world object behind the one
/// superflat spawn chunk.
///
/// `PhantomData<Cell<()>>` (in `_confinement`) makes the world `Send` but not
/// `Sync`: it can be moved onto the tick thread, but a shared `&ServerLevel`
/// cannot cross threads — the OWNERSHIP "one owner: the tick thread" rule,
/// encoded at the type level. `ChunkMap` is owned by value (no `Arc<RwLock>`).
pub struct ServerLevel {
    dimension: ResourceKey<Level>,
    world_uuid: Option<rivet_util::mth::Uuid>,
    #[cfg(unix)]
    writable_storage: Option<Arc<super::level_storage_access::LevelStorageAccess>>,
    #[cfg(unix)]
    poi_storage: Option<super::poi_storage::StoredPoiManager>,
    #[cfg(unix)]
    entity_storage: Option<super::entity_region_storage::StoredEntityRegion>,
    boot_settings: Option<super::generated_boot::GeneratedBootSettings>,
    runtime_settings: Option<super::world_runtime_settings::WorldRuntimeSettings>,
    seed: i64,
    /// Level.random: one unique-seeded stream, independent of terrain and
    /// entity-constructor randomness, retained for the world's lifetime.
    world_random: rivet_util::random::ThreadUnsafeRandom,
    /// Rebindable tick handles only; live payloads remain in canonical chunks.
    block_entity_runtime: super::level_block_entity_runtime::LevelBlockEntityRuntime,
    min_y: i32,
    height: i32,
    sea_level: i32,
    respawn_data: RespawnData,
    chunk_map: ChunkMap,
    /// The world's view — the view-distance-4 square centered on the spawn
    /// chunk (the 117-chunk `Event::ReceiveChunk` shape, issue #100).
    view: ChunkTrackingView,
    /// The simulation distance (the Moonrise world `tickViewDistance` driver;
    /// the M1 world pins it to the `simulation-distance=4` fixture).
    simulation_distance: i32,
    missing_chunk_policy: MissingChunkPolicy,
    is_flat: bool,
    /// Authoritative `ServerLevel.getGameTime()` for current-version chunk
    /// `LastUpdate`. This is world time, not a future autosave-aging clock.
    game_time: i64,
    sub_tick_count: i64,
    clock_runtime: Option<super::level_clock_runtime::LevelClockRuntime>,
    world_time: Option<LevelWorldTime>,
    live_light: Option<crate::server::lighting::LiveLightRuntime>,
    pub(super) debug_synchronizers: super::level_debug_synchronizers::LevelDebugSynchronizers,
    /// The read-only region chunk source (issue #185): `Some` only for the
    /// region-backed boot, which moves its prepared source in after installing
    /// the boot-time view square. The `PlayerChunkLoader` recenter resolves a
    /// chunk outside that view on demand through this source (existing-only
    /// read + preflight + reconstruct + bridge, then install into `ChunkMap`).
    /// The superflat M1 world keeps `None` and never takes the on-demand path.
    /// Tick-thread-owned like the `ChunkMap`; `RegionChunkSource` is `Send`
    /// (the region `fs::File` handles are owned, not shared), so the world
    /// stays `Send + !Sync` under the confinement marker.
    region_source: Option<RegionChunkSource>,
    /// Canonical in-progress generation state, confined to the world tick
    /// thread. Saved-world loading never implicitly enables generation.
    generated_chunk_owner: Option<GeneratedChunkOwner>,
    /// Native entity values share ID occupancy with session-owned players.
    /// The session owner binds this once; no per-world ID sequence is created.
    entity_lookup: Option<super::entity_lookup::EntityLookup>,
    entity_tracking: Option<super::entity_tracking::EntityTrackingRuntime>,
    block_ticks: rivet_world::ticks::LevelTicks<rivet_world::block::Block>,
    fluid_ticks: rivet_world::ticks::LevelTicks<rivet_registry::fluid_id::FluidId>,
    generation_environment: Option<super::generation_environment::GenerationEnvironment>,
    /// Tick-thread confinement marker (OWNERSHIP §Ownership tree): `Cell` is
    /// `Send + !Sync`, so a `&ServerLevel` is rejected at compile time when it
    /// would cross threads.
    _confinement: std::marker::PhantomData<std::cell::Cell<()>>,
}

impl ServerLevel {
    /// Build a generated level with actual writable root ownership. Identity
    /// is chosen once and retained; saving it is a separate durability step.
    /// This does not fabricate level.dat, initial spawn, or FULL chunks.
    #[cfg(unix)]
    pub fn new_generated_with_storage(
        config: ServerLevelConfig,
        generator: Arc<OverworldGenerator>,
        storage: Arc<super::level_storage_access::LevelStorageAccess>,
    ) -> std::io::Result<Self> {
        let mut level = Self::new_generated(config, generator)
            .map_err(|message| std::io::Error::new(std::io::ErrorKind::InvalidInput, message))?;
        let uuid = storage.load_world_uuid(level.dimension())?;
        level.install_world_uuid(uuid);
        level.install_world_time(
            LevelWorldTime::load(&storage.dimension_path(level.dimension()), true)
                .map_err(std::io::Error::other)?,
        );
        level.writable_storage = Some(storage);
        Ok(level)
    }

    /// Persist this level's already-selected identity under its retained root
    /// lock. Retrying a failed save never allocates a replacement identity.
    #[cfg(unix)]
    pub fn save_world_metadata(
        &mut self,
    ) -> std::io::Result<super::level_storage_access::LevelDataTimeSave> {
        let storage = self.writable_storage.as_ref().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "level has no writable world storage",
            )
        })?;
        let uuid = self
            .world_uuid
            .expect("writable generated level selects its identity at construction");
        storage.save_world_uuid(self.dimension(), uuid)?;
        self.save_world_saved_data_and_time()
    }

    /// Construct an explicitly generated world without installing placeholder
    /// terrain. The supplied respawn position is not a generated spawn search;
    /// joining must wait for its real runtime chunk to become available.
    pub fn new_generated(
        config: ServerLevelConfig,
        generator: Arc<OverworldGenerator>,
    ) -> Result<Self, &'static str> {
        let settings = generator.generator();
        if config.seed != generator.seed()
            || config.min_y != settings.get_min_y()
            || config.height != settings.get_gen_depth()
            || config.sea_level != settings.get_sea_level()
            || config.is_flat
            || config.missing_chunk_policy != MissingChunkPolicy::RequireLoaded
            || config.dimension != overworld_dimension()
            || config.respawn_data.global_pos().dimension() != &config.dimension
            || config.spawn_chunk != ChunkPos::containing(&config.respawn_data.pos())
        {
            return Err("generated world configuration does not match its overworld generator");
        }
        let chunk_map = ChunkMap::empty(config.view_distance);
        let mut level = Self::with_chunk_map(config, chunk_map);
        level.generated_chunk_owner = Some(GeneratedChunkOwner::new(generator));
        Ok(level)
    }

    /// `new ServerLevel(...)` — a deterministic single-superflat-dimension
    /// world owning a `ChunkMap` with the spawn chunk loaded.
    pub fn new(config: ServerLevelConfig) -> Self {
        let spawn_chunk = config.spawn_chunk;
        let chunk_map = ChunkMap::new(spawn_chunk, config.view_distance);
        let mut level = Self::with_chunk_map(config, chunk_map);
        level.install_clock_runtime(
            super::level_clock_runtime::LevelClockRuntime::new(
                &Identifier::with_default_namespace("overworld"),
                true,
            )
            .expect("pinned synthetic overworld clock registry"),
        );
        level.install_world_time(LevelWorldTime::new(true));
        level
    }

    /// The region-backed world constructor: an empty `ChunkMap` the #516 boot
    /// installs every reconstructed view chunk into. `ServerLevel::new` (the
    /// M1 superflat world) seeds the spawn chunk; this constructor seeds
    /// nothing, so `MissingChunkPolicy::RequireLoaded` fails on any position
    /// the boot did not install instead of silently serving a superflat
    /// placeholder.
    pub fn new_region_backed(config: ServerLevelConfig) -> Self {
        let chunk_map = ChunkMap::empty(config.view_distance);
        Self::with_chunk_map(config, chunk_map)
    }

    /// The shared construction: a `ChunkMap` (seeded or empty) plus the world
    /// fields from the immutable config. The view radius comes from the
    /// *clamped* server view distance so the send square never exceeds it
    /// (Java invariant: the send radius is bounded by `serverViewDistance`;
    /// `setLoadDistance(serverViewDistance + 1)` derives from the same clamped
    /// value).
    fn with_chunk_map(config: ServerLevelConfig, chunk_map: ChunkMap) -> Self {
        let spawn_chunk = config.spawn_chunk;
        let view = ChunkTrackingView::of(spawn_chunk, chunk_map.server_view_distance());
        ServerLevel {
            dimension: config.dimension,
            world_uuid: None,
            #[cfg(unix)]
            writable_storage: None,
            #[cfg(unix)]
            poi_storage: None,
            #[cfg(unix)]
            entity_storage: None,
            boot_settings: None,
            runtime_settings: None,
            seed: config.seed,
            world_random: rivet_util::random::ThreadUnsafeRandom::new(
                rivet_util::random::random_support::generate_unique_seed(),
            ),
            block_entity_runtime: super::level_block_entity_runtime::LevelBlockEntityRuntime::new(),
            min_y: config.min_y,
            height: config.height,
            sea_level: config.sea_level,
            respawn_data: config.respawn_data,
            chunk_map,
            view,
            simulation_distance: config.simulation_distance,
            missing_chunk_policy: config.missing_chunk_policy,
            is_flat: config.is_flat,
            game_time: 0,
            sub_tick_count: 0,
            clock_runtime: None,
            world_time: None,
            live_light: None,
            debug_synchronizers: super::level_debug_synchronizers::LevelDebugSynchronizers::new(),
            region_source: None,
            generated_chunk_owner: None,
            entity_lookup: None,
            entity_tracking: None,
            block_ticks: rivet_world::ticks::LevelTicks::new(),
            fluid_ticks: rivet_world::ticks::LevelTicks::new(),
            generation_environment: None,
            _confinement: std::marker::PhantomData,
        }
    }

    /// `ServerLevel.dimension()`.
    pub fn dimension(&self) -> &ResourceKey<Level> {
        &self.dimension
    }

    /// `Level.getRandom()`. Borrow the owning stream; never seed it from the
    /// terrain seed or substitute an entity-construction RNG.
    pub fn random_mut(&mut self) -> &mut rivet_util::random::ThreadUnsafeRandom {
        &mut self.world_random
    }

    pub fn runtime_settings(&self) -> Option<&super::world_runtime_settings::WorldRuntimeSettings> {
        self.runtime_settings.as_ref()
    }

    /// Install one resolved configuration and its actual world-bound tracker.
    /// Parsing alone never publishes a runtime configuration for another world.
    pub fn install_runtime_settings(
        &mut self,
        access: rivet_registry::RegistryAccess,
        settings: super::world_runtime_settings::WorldRuntimeSettings,
    ) -> Result<(), LevelEntityError> {
        let uuid = self
            .world_uuid
            .ok_or(LevelEntityError::MissingWorldIdentity)?;
        self.install_entity_tracking(access, settings.tracking_config(uuid))?;
        self.runtime_settings = Some(settings);
        Ok(())
    }

    #[cfg(unix)]
    pub fn load_runtime_settings_from_files(
        &mut self,
        paper_defaults: &std::path::Path,
        spigot: &std::path::Path,
    ) -> Result<(), super::world_runtime_settings::RuntimeSettingsInstallError> {
        use super::world_runtime_settings::{RuntimeSettingsInstallError, WorldRuntimeSettings};
        let storage = self
            .writable_storage
            .as_ref()
            .ok_or(RuntimeSettingsInstallError::MissingWorldOwner)?;
        let generator = self
            .generated_chunk_owner
            .as_ref()
            .ok_or(RuntimeSettingsInstallError::MissingWorldOwner)?
            .generator();
        let access = generator.registry_access().clone();
        let world_config = storage
            .dimension_path(&self.dimension)
            .join("paper-world.yml");
        let settings = WorldRuntimeSettings::load(
            paper_defaults,
            &world_config,
            spigot,
            &self.dimension.identifier().to_string(),
        )?;
        self.install_runtime_settings(access, settings)?;
        Ok(())
    }

    pub fn block_entity_runtime(
        &self,
    ) -> &super::level_block_entity_runtime::LevelBlockEntityRuntime {
        &self.block_entity_runtime
    }

    /// Actual Paper saved world identity. Legacy fixtures without metadata do
    /// not acquire a synthetic UUID and cannot supply entity construction.
    pub fn world_uuid(&self) -> Option<rivet_util::mth::Uuid> {
        self.world_uuid
    }

    /// Actual finalized pack settings; None is an unavailable authority, not
    /// permission to substitute vanilla flags for a generated/loaded world.
    pub fn boot_settings(&self) -> Option<&super::generated_boot::GeneratedBootSettings> {
        self.boot_settings.as_ref()
    }

    pub fn install_boot_settings(
        &mut self,
        settings: super::generated_boot::GeneratedBootSettings,
    ) {
        assert!(
            self.boot_settings.is_none(),
            "world boot settings already installed"
        );
        self.boot_settings = Some(settings);
    }

    pub fn install_world_uuid(&mut self, uuid: rivet_util::mth::Uuid) {
        assert!(
            self.world_uuid.is_none_or(|existing| existing == uuid),
            "world identity cannot change after installation"
        );
        self.world_uuid = Some(uuid);
    }

    /// `ServerLevel.getSeed()`.
    pub fn seed(&self) -> i64 {
        self.seed
    }

    /// `ServerLevel.getGameTime()` — the explicit world time used by normal
    /// chunk save `LastUpdate`. No autosave-aging semantics are attached.
    pub fn game_time(&self) -> i64 {
        self.game_time
    }

    /// Level.nextSubTickCount: one ordering sequence shared by all scheduled
    /// block/fluid ticks in this live world, including chunk post-processing.
    pub fn next_sub_tick_count(&mut self) -> i64 {
        let current = self.sub_tick_count;
        self.sub_tick_count = current.wrapping_add(1);
        current
    }

    pub fn install_live_light(&mut self, runtime: crate::server::lighting::LiveLightRuntime) {
        assert!(
            self.live_light.is_none(),
            "live light runtime already initialized"
        );
        self.live_light = Some(runtime);
    }

    /// LevelReader.getRawBrightness(pos, 0) on the canonical live chunk.
    pub(super) fn raw_brightness(&self, pos: &BlockPos) -> Option<i32> {
        use super::world_gen_region::GenerationChunkView;
        let chunk = self.chunk_map.get_chunk(ChunkPos::containing(pos))?;
        let has_sky = self.generation_environment().map_or_else(
            || self.dimension() == &overworld_dimension(),
            |environment| environment.has_skylight(),
        );
        if has_sky {
            chunk.raw_brightness(pos)
        } else {
            Some(chunk.get_block_light_at(pos.get_x(), pos.get_y(), pos.get_z()))
        }
    }

    pub fn queue_light_block_change(
        &mut self,
        pos: BlockPos,
    ) -> Result<(), crate::server::lighting::LiveLightError> {
        self.live_light
            .as_mut()
            .ok_or(crate::server::lighting::LiveLightError::NotInstalled)?
            .block_change(pos);
        Ok(())
    }

    pub fn queue_light_section_change(
        &mut self,
        pos: rivet_registry::core::SectionPos,
        empty: bool,
    ) -> Result<(), crate::server::lighting::LiveLightError> {
        self.live_light
            .as_mut()
            .ok_or(crate::server::lighting::LiveLightError::NotInstalled)?
            .section_change(pos, empty);
        Ok(())
    }

    pub fn run_live_light_updates(
        &mut self,
    ) -> Result<Vec<ChunkPos>, crate::server::lighting::LiveLightError> {
        self.live_light
            .as_mut()
            .ok_or(crate::server::lighting::LiveLightError::NotInstalled)?
            .run_updates(&mut self.chunk_map)
    }

    pub fn clock_runtime(&self) -> Option<&super::level_clock_runtime::LevelClockRuntime> {
        self.clock_runtime.as_ref()
    }

    pub fn clock_runtime_mut(
        &mut self,
    ) -> Option<&mut super::level_clock_runtime::LevelClockRuntime> {
        self.clock_runtime.as_mut()
    }

    pub fn install_clock_runtime(
        &mut self,
        runtime: super::level_clock_runtime::LevelClockRuntime,
    ) {
        assert!(
            self.clock_runtime.is_none(),
            "world clock manager already initialized"
        );
        self.clock_runtime = Some(runtime);
    }

    /// Tick-thread setter used by the future authoritative tick driver and by
    /// focused save tests; it does not advance or coalesce any autosave clock.
    pub fn set_game_time(&mut self, game_time: i64) {
        self.game_time = game_time;
    }

    /// `LevelHeightAccessor.getMinY()`.
    pub fn get_min_y(&self) -> i32 {
        self.min_y
    }

    /// `LevelHeightAccessor.getHeight()`.
    pub fn get_height(&self) -> i32 {
        self.height
    }

    /// `LevelHeightAccessor.getMaxY()` — `getMinY() + getHeight() - 1`.
    pub fn get_max_y(&self) -> i32 {
        self.min_y + self.height - 1
    }

    /// `ServerLevel.getSeaLevel()` — `chunkSource.getGenerator().getSeaLevel()`,
    /// which for `FlatLevelSource` returns the literal `-63` (the superflat sea
    /// level).
    pub fn get_sea_level(&self) -> i32 {
        self.sea_level
    }

    /// `ServerLevel.getRespawnData()`.
    pub fn get_respawn_data(&self) -> &RespawnData {
        &self.respawn_data
    }

    /// Native GLOBAL spawn search during bootstrap, using canonical already
    /// loaded FULL chunks. No implicit chunk generation or player-respawn
    /// randomization. Call before player admission; unavailable chunks/shapes
    /// return errors, retaining the source's already-written fallback spawn.
    pub fn initialize_spawn_from_loaded_chunks<'context>(
        &mut self,
        generator: &dyn rivet_world::chunk::chunk_generator::ChunkGenerator,
        sampler: &rivet_world::biome::climate::Sampler,
        shape_context: Option<
            &mut (dyn rivet_world::level::block_shape_context::BlockShapeContext + Send + 'context),
        >,
    ) -> Result<super::initial_spawn::InitialSpawnOutcome, super::initial_spawn::InitialSpawnError>
    {
        let environment = self
            .generation_environment
            .as_ref()
            .ok_or(super::initial_spawn::InitialSpawnError::EnvironmentUnavailable)?;
        let result = {
            let mut terrain = super::initial_spawn::LoadedSpawnTerrain::new(
                &mut self.chunk_map,
                &mut self.respawn_data,
                self.dimension.clone(),
                self.seed,
                environment,
                generator,
                shape_context,
            );
            super::initial_spawn::set_initial_spawn(&mut terrain, sampler)
        };
        self.view = ChunkTrackingView::of(
            ChunkPos::containing(&self.respawn_data.pos()),
            self.chunk_map.server_view_distance(),
        );
        result
    }

    /// `ServerLevel.getChunkSource().getChunk` — the `ChunkMap`.
    pub fn chunk_map(&self) -> &ChunkMap {
        &self.chunk_map
    }

    /// `ServerLevel.getChunkMap()` — the mutable owner (tick-thread).
    pub fn chunk_map_mut(&mut self) -> &mut ChunkMap {
        &mut self.chunk_map
    }

    /// The world's view-distance square (the M1 117-chunk shape).
    pub fn view(&self) -> &ChunkTrackingView {
        &self.view
    }

    /// `Level.getSimulationDistance()` — the world's simulation distance (the
    /// Moonrise world `tickViewDistance` driver; the M1 world pins 4). Java's
    /// `DistanceManager.updateSimulationDistance` clamps to
    /// `[0, MoonriseConstants.MAX_VIEW_DISTANCE]` before `setTickDistance`; the
    /// M1 fixture value 4 is in range, so the clamp is deferred to the config
    /// wiring.
    pub fn get_simulation_distance(&self) -> i32 {
        self.simulation_distance
    }

    /// `ChunkMap.setServerViewDistance` → Moonrise `setLoadDistance(view+1)` —
    /// the world's Moonrise load view distance (api view distance + 1).
    pub fn load_view_distance(&self) -> i32 {
        self.view.view_distance() + 1
    }

    /// The world's Moonrise `sendViewDistance` holder value. Paper leaves it
    /// `-1` (unset) until a `World#setSendViewDistance` Bukkit call (the
    /// `ViewDistances` record default `(-1, -1, -1)`); each player's send
    /// distance is auto-configured per-player (`auto-config-send-distance`), so
    /// the world value stays `-1` on the M1 boot path.
    ///
    /// RivetTodo(#236): the Bukkit `World#setSendViewDistance` world-config
    /// wiring that sets this holder; until then it is hardcoded to the Paper
    /// unset default.
    pub fn send_view_distance(&self) -> i32 {
        -1
    }

    /// The explicit absent-chunk policy consumed by the player send path.
    pub fn missing_chunk_policy(&self) -> MissingChunkPolicy {
        self.missing_chunk_policy
    }

    /// `ServerLevel.isFlat()` — `worldGenSettings.dimensions().get(typeKey)
    /// .map(stem -> stem.generator() instanceof FlatLevelSource)`. The
    /// region-backed boot reads the generator type from `world_gen_settings.dat`
    /// (`minecraft:noise` → not flat); the superflat M1 world stays flat.
    pub fn is_flat(&self) -> bool {
        self.is_flat
    }

    /// Whether this world is backed by a read-only region source (issue #185):
    /// only the region-backed boot installs one. The superflat M1 world has
    /// none, so its recenter path never takes the on-demand load branch.
    pub fn is_region_backed(&self) -> bool {
        self.region_source.is_some()
    }

    pub fn generated_chunk_owner(&self) -> Option<&GeneratedChunkOwner> {
        self.generated_chunk_owner.as_ref()
    }

    pub(crate) fn bind_entity_occupancy(
        &mut self,
        occupancy: super::entity_id_allocator::EntityIdOccupancy,
    ) {
        assert!(
            self.entity_lookup.is_none(),
            "entity owner is already bound"
        );
        self.entity_lookup = Some(super::entity_lookup::EntityLookup::new(
            self.min_y >> 4,
            (self.min_y + self.height - 1) >> 4,
            occupancy,
        ));
    }

    pub fn entity_lookup(&self) -> Option<&super::entity_lookup::EntityLookup> {
        self.entity_lookup.as_ref()
    }

    pub fn entity_lookup_mut(&mut self) -> Option<&mut super::entity_lookup::EntityLookup> {
        self.entity_lookup.as_mut()
    }

    pub fn generated_chunk_owner_mut(&mut self) -> Option<&mut GeneratedChunkOwner> {
        self.generated_chunk_owner.as_mut()
    }

    /// A factory for another world must not consume this world's generation
    /// task or write foreign WorldUUID metadata into its canonical protos.
    pub fn install_generation_creature_factory(
        &mut self,
        factory: Arc<dyn super::generation_creature_runtime::GenerationCreatureFactory>,
    ) -> Result<(), Arc<dyn super::generation_creature_runtime::GenerationCreatureFactory>> {
        let Some(uuid) = self.world_uuid else {
            return Err(factory);
        };
        if factory.world_uuid() != uuid {
            return Err(factory);
        }
        let Some(owner) = self.generated_chunk_owner.as_mut() else {
            return Err(factory);
        };
        owner.install_generation_creature_factory(uuid, factory)
    }

    /// Install actual dimension/SavedData generation settings. Refusal returns
    /// the entire environment, including a moving border, to its caller.
    pub fn install_generation_environment(
        &mut self,
        environment: super::generation_environment::GenerationEnvironment,
    ) -> Result<(), Box<super::generation_environment::GenerationEnvironmentInstallError>> {
        use super::generation_environment::{
            GenerationEnvironmentError, GenerationEnvironmentInstallError,
        };
        if self.generation_environment.is_some() {
            return Err(Box::new(GenerationEnvironmentInstallError {
                error: GenerationEnvironmentError::AlreadyInstalled,
                environment,
            }));
        }
        if environment.height_range() != (self.min_y, self.height) {
            return Err(Box::new(GenerationEnvironmentInstallError {
                error: GenerationEnvironmentError::DimensionHeightMismatch,
                environment,
            }));
        }
        if let Some(owner) = self.generated_chunk_owner.as_mut()
            && let Err(error) = environment.bind_owner(owner)
        {
            return Err(Box::new(GenerationEnvironmentInstallError {
                error,
                environment,
            }));
        }
        self.generation_environment = Some(environment);
        Ok(())
    }

    pub fn generation_environment(
        &self,
    ) -> Option<&super::generation_environment::GenerationEnvironment> {
        self.generation_environment.as_ref()
    }

    pub fn generation_environment_mut(
        &mut self,
    ) -> Option<&mut super::generation_environment::GenerationEnvironment> {
        self.generation_environment.as_mut()
    }

    /// ServerLevel's normal-tick border phase precedes game time and chunks.
    pub fn tick_world_border(&mut self) {
        if let Some(environment) = self.generation_environment.as_mut() {
            environment.tick();
            if let Some(owner) = self.generated_chunk_owner.as_mut() {
                environment
                    .bind_owner(owner)
                    .expect("installed world environment matches its canonical generator");
            }
        }
    }

    pub fn tick_generation(
        &mut self,
        max_jobs: usize,
    ) -> super::generated_chunk_owner::GenerationJobReport {
        self.generated_chunk_owner
            .as_mut()
            .map_or_else(Default::default, |owner| {
                owner.run_jobs_with_runtime(max_jobs, &mut self.chunk_map)
            })
    }

    /// Move a completed generated proto into canonical runtime ownership after
    /// actual POI preparation. This begins, but does not complete, FULL activation.
    #[cfg(unix)]
    pub fn promote_generated_chunk(&mut self, pos: ChunkPos) -> Result<(), String> {
        if self.chunk_map.get_chunk(pos).is_some() {
            return Err(format!("runtime chunk {pos} already has a canonical owner"));
        }
        // Source FULL first loads/repairs POI, then consumes the proto. Any
        // subsequent lifecycle error retains the resulting canonical runtime.
        self.prepare_generated_poi(pos)
            .map_err(|error| error.to_string())?;
        let owner = self
            .generated_chunk_owner
            .as_mut()
            .ok_or_else(|| "level has no generated chunk owner".to_owned())?;
        let runtime = owner
            .promote_spawn(pos)
            .map_err(|error| error.to_string())?;
        self.chunk_map.install(pos, runtime);
        Ok(())
    }

    /// Resolve readiness before encoding. Promotion alone is not FULL readiness.
    pub fn prepare_chunk_for_send(&mut self, pos: ChunkPos) -> Result<ChunkSendReadiness, String> {
        if self.chunk_map.get_chunk(pos).is_some() {
            // Promotion installs canonical storage before post-load entities,
            // block-entity registration and tick registration finish. Storage
            // presence alone must not publish a partially activated chunk.
            if let Some(owner) = &self.generated_chunk_owner
                && owner.is_promoted(pos)
            {
                return match owner.readiness(pos, ChunkStatus::Full) {
                    GenerationReadiness::Ready
                        if owner
                            .current_full_status(pos)
                            .is_or_after(super::FullChunkStatus::Full) =>
                    {
                        Ok(ChunkSendReadiness::Ready)
                    }
                    GenerationReadiness::Ready => Ok(ChunkSendReadiness::Pending),
                    GenerationReadiness::Pending => Ok(ChunkSendReadiness::Pending),
                    GenerationReadiness::Failed { error, .. } => Err(error.to_string()),
                };
            }
            return Ok(ChunkSendReadiness::Ready);
        }
        // The first FULL operation reads the real POI store and repairs it
        // against the canonical proto. These source effects precede runtime
        // promotion and remain owned if a later activation step refuses.
        #[cfg(unix)]
        if self.generated_chunk_owner.as_ref().is_some_and(|owner| {
            owner
                .state(pos)
                .is_some_and(|state| state.status() == ChunkStatus::Spawn)
        }) {
            self.prepare_generated_poi(pos)
                .map_err(|error| error.to_string())?;
        }
        if let Some(owner) = &self.generated_chunk_owner {
            return match owner.readiness(pos, ChunkStatus::Full) {
                GenerationReadiness::Failed { error, .. } => Err(error.to_string()),
                GenerationReadiness::Ready | GenerationReadiness::Pending => {
                    Ok(ChunkSendReadiness::Pending)
                }
            };
        }
        match self.missing_chunk_policy {
            MissingChunkPolicy::RepeatSpawnFixture => Ok(ChunkSendReadiness::Ready),
            MissingChunkPolicy::RequireLoaded if self.region_source.is_some() => {
                self.load_chunk_from_region(pos)
                    .map_err(|error| error.to_string())?;
                Ok(ChunkSendReadiness::Ready)
            }
            MissingChunkPolicy::RequireLoaded => Err(format!(
                "UNVERIFIED region-backed chunk {pos} is not loaded; generation and superflat fallback are disabled"
            )),
        }
    }

    /// Install the read-only region chunk source the boot prepared — the world's
    /// on-demand authority for chunks outside the boot-time view (issue #185).
    /// The boot calls this only after installing the full 117-chunk view square,
    /// so `RequireLoaded` still governs every boot-time position while the
    /// source resolves the beyond-view positions.
    pub fn set_region_source(&mut self, source: RegionChunkSource) {
        self.region_source = Some(source);
    }

    /// Load one chunk on demand from the read-only region source (issue #185):
    /// read + preflight + reconstruct + bridge the existing current-version
    /// chunk, then install it into the `ChunkMap` so the send path resolves it
    /// from the single authority. Synchronous tick-thread work, existing-only —
    /// no writes, no generation, no superflat fallback. A missing or corrupt
    /// chunk fails typed with the [`RegionBackedBootError`] the source
    /// surfaces. `Err` leaves the map unchanged (the chunk was never
    /// installed), so a later retry re-reads the region.
    pub fn load_chunk_from_region(&mut self, pos: ChunkPos) -> Result<(), RegionBackedBootError> {
        if self.chunk_map.get_chunk(pos).is_some() {
            return Ok(());
        }
        let source = self
            .region_source
            .as_mut()
            .expect("region-backed world carries its read-only source");
        let chunk = super::region_backed::load_and_reconstruct_chunk(source, pos)?;
        assert!(
            self.install_loaded_chunk(chunk).is_ok(),
            "existing-only load cannot race the tick owner"
        );
        Ok(())
    }

    /// Perform one explicit normal save on the tick thread.
    ///
    /// Paper's ordering is preserved: clean chunks are skipped; the canonical
    /// `LevelChunk` is snapshotted first; only a successful snapshot then calls
    /// `tryMarkSaved`; only then is the owned `ChunkSave` handed to the bounded
    /// worker. If the worker has closed, the owned request is returned and the
    /// chunk is marked dirty again, so no save is lost. Worker shutdown/drain/
    /// flush/close/join remains the durability boundary.
    pub fn save_chunk(
        &mut self,
        pos: ChunkPos,
        worker: &ChunkStorageWorker,
    ) -> Result<NormalSaveResult, NormalSaveError> {
        let game_time = self.game_time;
        let save = {
            let chunk = self
                .chunk_map_mut()
                .get_chunk_mut(pos)
                .ok_or(NormalSaveError::MissingChunk(pos))?;
            if !chunk.is_unsaved(game_time) {
                return Ok(NormalSaveResult::SkippedClean);
            }
            let tag = chunk.snapshot_for_save(game_time)?;
            let save = ChunkSave::new(pos, tag);
            // Source ignores this return value: packing ticks above records
            // lastSaved and may already have cleared time-only dirtiness.
            chunk.try_mark_saved(game_time);
            save
        };

        match worker.enqueue(save) {
            Ok(()) => Ok(NormalSaveResult::Enqueued),
            Err(StorageWorkerError::SendClosed(save)) => {
                if let Some(chunk) = self.chunk_map_mut().get_chunk_mut(pos) {
                    chunk.mark_unsaved();
                }
                Err(NormalSaveError::EnqueueRejected(save))
            }
        }
    }

    /// Reach the storage worker's graceful durability boundary explicitly.
    pub fn shutdown_chunk_storage(worker: &mut ChunkStorageWorker) -> StorageWorkerOutcome {
        worker.shutdown()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivet_nbt::compound_tag::CompoundTag;
    use rivet_nbt::tag::Tag;
    use rivet_world::chunk::status::ChunkStatus;
    use rivet_world::chunk::storage::serializable_chunk_data::SerializableChunkData;
    use rivet_world::chunk::storage::{
        RegionFileStorage, RegionFileVersion, RegionStorageInfo, reconstruct_runtime_chunk,
    };
    use rivet_world::level::height_accessor;

    fn overworld() -> ServerLevel {
        ServerLevel::new(ServerLevelConfig::default())
    }

    #[test]
    fn promoted_storage_is_not_sendable_before_full_activation() {
        let generator = Arc::new(OverworldGenerator::new(42));
        let config = ServerLevelConfig {
            is_flat: false,
            sea_level: generator.generator().get_sea_level(),
            missing_chunk_policy: MissingChunkPolicy::RequireLoaded,
            ..ServerLevelConfig::default()
        };
        let mut level = ServerLevel::new_generated(config, Arc::clone(&generator)).unwrap();
        let pos = ChunkPos::ZERO;
        let owner = level.generated_chunk_owner.as_mut().unwrap();
        assert!(
            owner
                .admit(generator.create_holder(pos).into_state())
                .is_ok()
        );
        // Lifecycle-boundary fixture, not evidence of completed generation.
        owner
            .state_mut(pos)
            .unwrap()
            .chunk_mut()
            .set_persisted_status(ChunkStatus::Spawn);
        let runtime = owner.promote_spawn(pos).unwrap();
        level.chunk_map.install(pos, runtime);
        assert!(matches!(
            level.prepare_chunk_for_send(pos),
            Ok(ChunkSendReadiness::Pending)
        ));
        // Simulate the completion notification to isolate the publication gate.
        level
            .generated_chunk_owner
            .as_mut()
            .unwrap()
            .complete_full_activation(pos, &level.chunk_map)
            .unwrap();
        assert!(matches!(
            level.prepare_chunk_for_send(pos),
            Ok(ChunkSendReadiness::Pending)
        ));
    }

    #[test]
    fn generated_world_waits_for_canonical_runtime_terrain() {
        let generator = Arc::new(OverworldGenerator::new(42));
        let config = ServerLevelConfig {
            is_flat: false,
            sea_level: generator.generator().get_sea_level(),
            missing_chunk_policy: MissingChunkPolicy::RequireLoaded,
            ..ServerLevelConfig::default()
        };
        let mut wrong_seed = config.clone();
        wrong_seed.seed = 43;
        assert!(ServerLevel::new_generated(wrong_seed, Arc::clone(&generator)).is_err());
        let mut wrong_spawn = config.clone();
        wrong_spawn.spawn_chunk = ChunkPos::new(1, 0);
        assert!(ServerLevel::new_generated(wrong_spawn, Arc::clone(&generator)).is_err());
        let mut level = ServerLevel::new_generated(config, generator).unwrap();
        assert!(level.chunk_map().is_empty());
        assert!(matches!(
            level.prepare_chunk_for_send(ChunkPos::ZERO),
            Ok(ChunkSendReadiness::Pending)
        ));
        let owner = level.generated_chunk_owner_mut().unwrap();
        let consumer = owner.new_consumer();
        owner.replace_requests(consumer, [(ChunkPos::ZERO, ChunkStatus::Full)]);
        owner.run_jobs(1);
        assert!(
            level.chunk_map().is_empty(),
            "a failed stage must not publish terrain"
        );
        // A queued request is neither a loaded chunk nor a fixture fallback.
        assert!(!matches!(
            level.prepare_chunk_for_send(ChunkPos::ZERO),
            Ok(ChunkSendReadiness::Ready)
        ));
    }

    #[test]
    fn overworld_geometry_is_superflat() {
        let world = overworld();
        assert_eq!(world.get_min_y(), -64);
        assert_eq!(world.get_height(), 384);
        assert_eq!(world.get_max_y(), 319);
        assert_eq!(world.get_sea_level(), -63);
    }

    #[test]
    fn overworld_dimension_key() {
        let world = overworld();
        assert_eq!(world.dimension(), &overworld_dimension());
        // The spawn chunk is the chunk containing the spawn pos (0,-63,0) = (0,0).
        assert_eq!(
            world.get_respawn_data().global_pos().dimension(),
            &overworld_dimension()
        );
        let spawn = world.get_respawn_data().pos();
        assert_eq!(spawn, BlockPos::new(0, -63, 0));
    }

    #[test]
    fn spawn_chunk_is_zero_and_loaded() {
        let world = overworld();
        let chunk = world
            .chunk_map()
            .get_chunk(ChunkPos::ZERO)
            .expect("spawn chunk loaded");
        assert_eq!(chunk.pos(), ChunkPos::ZERO);
        assert_eq!(world.chunk_map().len(), 1);
    }

    #[test]
    fn respawn_data_of_clamps_pitch_and_wraps_yaw() {
        // `LevelData.RespawnData.of` normalizes: yaw wraps, pitch clamps.
        let pos = BlockPos::new(1, 2, 3);
        let r = RespawnData::of(overworld_dimension(), pos, 370.0, 100.0);
        assert_eq!(r.yaw(), 10.0); // wrapDegrees(370) = 10
        assert_eq!(r.pitch(), 90.0); // clamp(100, -90, 90)
        assert_eq!(r.pos(), pos);
    }

    #[test]
    fn moonrise_view_distances_from_the_m1_fixture() {
        // `view-distance=4` → the Moonrise world distances the chunk loader
        // derives from: load = 5 (api view + 1), send = -1 (the unset world
        // holder — Paper auto-configures each player), simulation = 4.
        let world = overworld();
        assert_eq!(world.get_simulation_distance(), 4);
        assert_eq!(world.load_view_distance(), 5);
        assert_eq!(world.send_view_distance(), -1);
    }

    #[test]
    fn view_distance_4_shape_has_117_chunks() {
        let world = overworld();
        let mut count = 0;
        world.view().for_each(|_| count += 1);
        assert_eq!(count, 117);
        // Center is the spawn chunk (0,0).
        assert_eq!(world.view().center(), ChunkPos::ZERO);
        assert_eq!(world.view().view_distance(), 4);
    }

    #[test]
    fn world_owns_chunk_map_by_value_no_arc_rwlock() {
        // OWNERSHIP §Chunks & blocks: `ServerLevel` owns its `ChunkMap` by
        // value — there is no `Arc`/`RwLock` in the world. The spawn chunk is
        // reached through the owned map, not a shared handle.
        let mut world = overworld();
        assert_eq!(world.chunk_map().len(), 1);
        assert_eq!(world.chunk_map().server_view_distance(), 4);
        // `chunk_map_mut` is the tick-thread mutator (`&mut self`).
        let chunk_map = world.chunk_map_mut();
        assert_eq!(chunk_map.get_chunk(ChunkPos::ZERO).unwrap().get_x(), 0);
    }

    #[test]
    fn game_time_is_authoritative_save_time_not_an_aging_clock() {
        let mut world = overworld();
        assert_eq!(world.game_time(), 0);
        world.set_game_time(i64::MAX);
        assert_eq!(world.game_time(), i64::MAX);
    }

    fn storage_info() -> RegionStorageInfo {
        RegionStorageInfo::new(
            "normal-save-test".to_string(),
            rivet_world::level::overworld(),
            "region".to_string(),
            true,
        )
    }

    fn start_storage_worker(folder: &std::path::Path) -> ChunkStorageWorker {
        ChunkStorageWorker::start(
            storage_info(),
            folder.to_path_buf(),
            1,
            RegionFileVersion::VERSION_NONE,
        )
        .expect("storage worker starts")
    }

    fn block_entity(id: &str, x: i32, y: i32, z: i32) -> CompoundTag {
        let mut tag = CompoundTag::new();
        tag.put_string("id", id);
        tag.put_int("x", x);
        tag.put_int("y", y);
        tag.put_int("z", z);
        tag
    }

    #[test]
    fn clean_normal_save_skips_without_enqueue() {
        let temp = tempfile::tempdir().unwrap();
        let mut worker = start_storage_worker(temp.path());
        let mut world = overworld();
        assert_eq!(
            world.save_chunk(ChunkPos::ZERO, &worker).unwrap(),
            NormalSaveResult::SkippedClean
        );
        let outcome = ServerLevel::shutdown_chunk_storage(&mut worker);
        assert!(outcome.first_error.is_none());
        let mut reader = RegionFileStorage::new_read_only_with_version(
            storage_info(),
            temp.path().to_path_buf(),
            RegionFileVersion::VERSION_NONE,
        );
        assert!(reader.read(&ChunkPos::ZERO).unwrap().is_none());
        reader.close().unwrap();
    }

    #[test]
    fn time_only_tick_dirtiness_still_enqueues_after_snapshot_pack() {
        use rivet_world::{
            block::Block,
            ticks::{LevelChunkTicks, SavedTick, TickPriority},
        };
        let temp = tempfile::tempdir().unwrap();
        let mut worker = start_storage_worker(temp.path());
        let mut world = overworld();
        let pos = ChunkPos::ZERO;
        *world
            .chunk_map_mut()
            .get_chunk_mut(pos)
            .unwrap()
            .block_ticks_mut() = LevelChunkTicks::new_with_pending(vec![SavedTick::new(
            Block::from_name("minecraft:sand").unwrap(),
            rivet_registry::core::BlockPos::new(1, 64, 1),
            5,
            TickPriority::Normal,
        )]);
        world.set_game_time(100);
        world.register_chunk_ticks(pos).unwrap();
        world.activate_chunk_ticks(pos).unwrap();
        assert!(!world.chunk_map().get_chunk(pos).unwrap().is_unsaved(100));
        world.set_game_time(101);
        assert!(world.chunk_map().get_chunk(pos).unwrap().is_unsaved(101));
        // Actual Java lifecycle fixture proves pack changes time-only dirty to
        // clean. Source still enqueues this already-created snapshot.
        assert_eq!(
            world.save_chunk(pos, &worker).unwrap(),
            NormalSaveResult::Enqueued
        );
        assert!(!world.chunk_map().get_chunk(pos).unwrap().is_unsaved(101));
        assert!(
            ServerLevel::shutdown_chunk_storage(&mut worker)
                .first_error
                .is_none()
        );
        let mut reader = RegionFileStorage::new_read_only_with_version(
            storage_info(),
            temp.path().to_path_buf(),
            RegionFileVersion::VERSION_NONE,
        );
        let root = reader
            .read(&pos)
            .unwrap()
            .expect("time-only tick save reached actual storage");
        let parsed = SerializableChunkData::parse(height_accessor::create(-64, 384), &root)
            .unwrap()
            .unwrap();
        assert_eq!(parsed.stored_block_ticks().len(), 1);
        assert_eq!(parsed.stored_block_ticks()[0].delay, 4);
        reader.close().unwrap();
    }

    #[test]
    fn normal_save_roundtrips_canonical_chunk_through_storage_and_reconstruction() {
        let temp = tempfile::tempdir().unwrap();
        let mut worker = start_storage_worker(temp.path());
        let mut world = overworld();
        world.set_game_time(17_001);
        let pos = ChunkPos::ZERO;
        {
            let chunk = world.chunk_map_mut().get_chunk_mut(pos).unwrap();
            chunk.set_inhabited_time(731);
            chunk.set_light_correct(true);
            chunk.add_packed_post_process(&[0x0523], 4);
            chunk.set_block_entity_nbt(block_entity("minecraft:chest", 1, -63, 1));
            chunk.set_all_references(vec![(
                rivet_registry::Identifier::parse("minecraft:village"),
                vec![pos.pack() as u64],
            )]);
            chunk.mark_unsaved();
        }

        assert_eq!(
            world.save_chunk(pos, &worker).unwrap(),
            NormalSaveResult::Enqueued
        );
        assert!(
            !world
                .chunk_map()
                .get_chunk(pos)
                .unwrap()
                .is_unsaved(world.game_time())
        );
        // Pending live tags remain the authority and are not mutated by the
        // save-time `keepPacked=true` copy.
        assert!(
            world
                .chunk_map()
                .get_chunk(pos)
                .unwrap()
                .pending_block_entities()
                .values()
                .next()
                .unwrap()
                .get_boolean("keepPacked")
                .is_none()
        );
        // The queued ChunkSave owns its NBT. A later live mutation cannot alter
        // the request already accepted by the worker.
        {
            let chunk = world.chunk_map_mut().get_chunk_mut(pos).unwrap();
            chunk.set_block_entity_nbt(block_entity("minecraft:furnace", 1, -63, 1));
            chunk.mark_unsaved();
        }
        let outcome = ServerLevel::shutdown_chunk_storage(&mut worker);
        assert!(!outcome.panicked);
        assert!(outcome.first_error.is_none());

        let mut reader = RegionFileStorage::new_read_only_with_version(
            storage_info(),
            temp.path().to_path_buf(),
            RegionFileVersion::VERSION_NONE,
        );
        let root = reader
            .read(&pos)
            .unwrap()
            .expect("accepted normal save is durable after graceful shutdown");
        assert_eq!(root.get_long("LastUpdate"), Some(17_001));
        assert_eq!(root.get_long("InhabitedTime"), Some(731));
        assert_eq!(
            root.get_string("Status").map(String::as_str),
            Some("minecraft:full")
        );
        assert_eq!(root.get_boolean("isLightOn"), Some(false));
        assert_eq!(root.get_int("starlight.light_version"), Some(10));
        let structures = root
            .get_compound("structures")
            .expect("structures compound");
        assert!(structures.get_compound("starts").is_some());
        assert!(structures.get_compound("References").is_some());
        assert_eq!(
            structures
                .get_compound("References")
                .unwrap()
                .get_long_array("minecraft:village"),
            Some(&vec![pos.pack()])
        );
        let Tag::List(block_entities) = root.get("block_entities").unwrap() else {
            panic!("block_entities must be a list");
        };
        let Tag::Compound(saved_entity) = &block_entities.list[0] else {
            panic!("saved block entity must be a compound");
        };
        assert_eq!(saved_entity.get_boolean("keepPacked"), Some(true));

        let accessor = height_accessor::create(-64, 384);
        let parsed = SerializableChunkData::parse(accessor, &root)
            .unwrap()
            .expect("saved FULL chunk carries a status");
        assert_eq!(parsed.status(), ChunkStatus::Full);
        assert_eq!(parsed.inhabited_time(), 731);
        assert!(parsed.validate_full_for_reconstruction().is_ok());
        let reconstruction = reconstruct_runtime_chunk(pos, parsed, accessor, true)
            .expect("saved FULL chunk reconstructs without generation or fallback");
        assert_eq!(
            reconstruction.chunk.get_persisted_status(),
            ChunkStatus::Full
        );
        assert_eq!(
            reconstruction
                .chunk
                .get_block_state(0, -64, 0)
                .block()
                .name(),
            "minecraft:stone"
        );
        assert_eq!(reconstruction.chunk.pending_block_entities().len(), 1);
        assert_eq!(
            reconstruction
                .chunk
                .pending_block_entities()
                .values()
                .next()
                .and_then(|tag| tag.get_string("id"))
                .map(String::as_str),
            Some("minecraft:chest")
        );
        // `install_lights` may dirty a reloaded chunk while restoring the
        // represented light state. That is not a generation/fallback signal;
        // Status, terrain, and metadata above came from the saved payload.
        assert!(!reconstruction.chunk.get_sections().is_empty());
        reader.close().unwrap();
    }

    #[test]
    fn rejected_normal_save_returns_owned_request_and_keeps_chunk_dirty() {
        let temp = tempfile::tempdir().unwrap();
        let mut worker = start_storage_worker(temp.path());
        let mut world = overworld();
        world.set_game_time(99);
        world
            .chunk_map_mut()
            .get_chunk_mut(ChunkPos::ZERO)
            .unwrap()
            .mark_unsaved();
        worker.shutdown();

        let error = world
            .save_chunk(ChunkPos::ZERO, &worker)
            .expect_err("closed worker rejects without dropping the request");
        let NormalSaveError::EnqueueRejected(save) = error else {
            panic!("expected owned enqueue rejection");
        };
        assert_eq!(save.pos, ChunkPos::ZERO);
        assert_eq!(save.tag.get_long("LastUpdate"), Some(99));
        assert!(
            world
                .chunk_map()
                .get_chunk(ChunkPos::ZERO)
                .unwrap()
                .is_unsaved(world.game_time())
        );
    }

    #[test]
    fn tampered_saved_status_is_rejected_without_generation_fallback() {
        let temp = tempfile::tempdir().unwrap();
        let mut worker = start_storage_worker(temp.path());
        let mut world = overworld();
        world
            .chunk_map_mut()
            .get_chunk_mut(ChunkPos::ZERO)
            .unwrap()
            .mark_unsaved();
        world.save_chunk(ChunkPos::ZERO, &worker).unwrap();
        worker.shutdown();
        let mut reader = RegionFileStorage::new_read_only_with_version(
            storage_info(),
            temp.path().to_path_buf(),
            RegionFileVersion::VERSION_NONE,
        );
        let mut root = reader.read(&ChunkPos::ZERO).unwrap().unwrap();
        root.put_string("Status", "minecraft:noise");
        let parsed = SerializableChunkData::parse(height_accessor::create(-64, 384), &root)
            .unwrap()
            .unwrap();
        assert!(matches!(
            parsed.validate_full_for_reconstruction(),
            Err(rivet_world::chunk::storage::serializable_chunk_data::SerializableChunkDataError::UnsupportedChunkStatus {
                status: ChunkStatus::Noise
            })
        ));
        reader.close().unwrap();
    }

    #[test]
    fn corrupt_saved_light_payload_is_rejected_without_fallback() {
        let temp = tempfile::tempdir().unwrap();
        let mut worker = start_storage_worker(temp.path());
        let mut world = overworld();
        world
            .chunk_map_mut()
            .get_chunk_mut(ChunkPos::ZERO)
            .unwrap()
            .mark_unsaved();
        world.save_chunk(ChunkPos::ZERO, &worker).unwrap();
        worker.shutdown();

        let mut reader = RegionFileStorage::new_read_only_with_version(
            storage_info(),
            temp.path().to_path_buf(),
            RegionFileVersion::VERSION_NONE,
        );
        let mut root = reader.read(&ChunkPos::ZERO).unwrap().unwrap();
        let sections = root.get_list_or_empty_mut("sections");
        let Tag::Compound(section) = &mut sections.list[0] else {
            panic!("saved section must be a compound");
        };
        section.put_byte_array("BlockLight", vec![0; 1]);
        let accessor = height_accessor::create(-64, 384);
        let parsed = SerializableChunkData::parse(accessor, &root)
            .unwrap()
            .unwrap();
        let error = match reconstruct_runtime_chunk(ChunkPos::ZERO, parsed, accessor, true) {
            Ok(_) => panic!("malformed light must not silently regenerate or fallback"),
            Err(error) => error,
        };
        assert!(matches!(
            error,
            rivet_world::chunk::storage::ChunkReconstructionError::SectionPanic(_)
        ));
        reader.close().unwrap();
    }

    #[test]
    fn world_is_send_but_not_sync_tick_thread_confinement() {
        // OWNERSHIP "one owner: the tick thread": the world may move onto the
        // tick thread (Send) but a shared `&ServerLevel` must never cross
        // threads (!Sync), so `ServerLevel` can never be placed behind
        // `Arc<RwLock>`-style shared state. Both assertions live in `mod tests`
        // (`#[cfg(test)]`), so they are enforced in test builds (the merge gate
        // runs tests) rather than in `cargo build`.
        fn assert_send<T: Send>() {}
        assert_send::<ServerLevel>();
        // The !Sync assertion below is a compile-time check (ambiguity trick
        // from `static_assertions::assert_not_impl_any`): it fails to compile if
        // `ServerLevel` ever becomes Sync.
        const _: fn() = || {
            trait AmbiguousIfImpl<A> {
                fn some_item() {}
            }
            impl<T: ?Sized> AmbiguousIfImpl<()> for T {}
            struct Invalid;
            impl<T: ?Sized + Sync> AmbiguousIfImpl<Invalid> for T {}
            // Resolves only if `ServerLevel` does NOT implement Sync.
            let _ = <ServerLevel as AmbiguousIfImpl<_>>::some_item;
        };
    }
}
