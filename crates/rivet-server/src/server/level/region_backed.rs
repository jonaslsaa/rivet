//! Existing-only overworld region boot seam for disposable world copies.
//!
//! This module deliberately has no launcher-save discovery, generation, or
//! write API. The caller supplies the already-copied root created by the #316
//! harness. `boot_level` composes the smallest read-only end-to-end boot: it
//! validates `level.dat` (DataVersion 4903), decodes the real spawn through
//! the finalized `RespawnData` codec (#515), reads the real world seed, builds
//! the `ServerLevelConfig`, reconstructs every chunk of the view-distance-4
//! `ChunkTrackingView` (the exact 117-position square centered on the spawn
//! chunk, #100) through the #336/#337/#519 surfaces, and installs the owned
//! `LevelChunk`s into the tick-thread-owned `ChunkMap` under
//! `MissingChunkPolicy::RequireLoaded` (#516). All #519 auxiliary payloads —
//! stored block/fluid ticks, block-entity outcomes + pending block entities,
//! structure references — are carried onto the installed server chunks as
//! owned tick-thread state; nothing is scheduled, spawned, generated, written,
//! or fallen back, and no `Arc<RwLock>` appears.
//!
//! The overworld is advertised through its real login metadata: the generator
//! type read from `world_gen_settings.dat` (`minecraft:noise` → not flat)
//! drives `ServerLevel::is_flat`, which the session wires into the login
//! packet's `is_flat` flag.

use std::io;
use std::path::{Path, PathBuf};

use rivet_nbt::nbt_accounter::NbtAccounter;
use rivet_nbt::nbt_io;
use rivet_nbt::nbt_ops::NbtOps;
use rivet_nbt::tag::Tag;
use rivet_registry::core::ChunkPos;
use rivet_registry::{ResourceKey, registries::Level as LevelKey};
use rivet_serialization::Dynamic;
use rivet_world::chunk::storage::section_reconstruction::SectionCodecDiagnostic;
use rivet_world::chunk::storage::serializable_chunk_data::{
    ChunkParseDiagnostic, SerializableChunkData, SerializableChunkDataError,
};
use rivet_world::chunk::storage::{ChunkReconstructionError, RegionFileStorage, RegionStorageInfo};
use rivet_world::level::height_accessor;
use rivet_world::level::storage::level_data::{RespawnData, respawn_data_codec};
use rivet_world::levelgen::settings::world_gen_settings;

use super::generated_boot::BootSettingsError;
use super::level_chunk::{LevelChunk, LevelChunkBridgeError};
use super::server_level::{
    MissingChunkPolicy, ServerLevel, ServerLevelConfig, overworld_dimension,
};

/// Pure Paper overworld storage layout rooted at the supplied disposable copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegionWorldLayout {
    root: PathBuf,
    level_dat: PathBuf,
    overworld_region: PathBuf,
}

impl RegionWorldLayout {
    pub fn resolve(root: impl Into<PathBuf>) -> Result<Self, RegionBackedBootError> {
        let root = root.into();
        if !root.is_dir() {
            return Err(RegionBackedBootError::InvalidLevelRoot(root));
        }
        let level_dat = root.join("level.dat");
        if !level_dat.is_file() {
            return Err(RegionBackedBootError::MissingLevelDat(level_dat));
        }
        let overworld_region = root
            .join("dimensions")
            .join("minecraft")
            .join("overworld")
            .join("region");
        if !overworld_region.is_dir() {
            return Err(RegionBackedBootError::MissingOverworldRegion(
                overworld_region,
            ));
        }
        Ok(Self {
            root,
            level_dat,
            overworld_region,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn level_dat(&self) -> &Path {
        &self.level_dat
    }

    pub fn overworld_region(&self) -> &Path {
        &self.overworld_region
    }
}

/// Existing-only region chunk source. Missing chunks remain missing: this type
/// owns no generator and exposes no store/delete/flush operation.
pub struct RegionChunkSource {
    layout: RegionWorldLayout,
    storage: RegionFileStorage,
}

/// Retained ownership seam between layout/region preparation and the future
/// runtime `ServerLevel` composition. The next slice can adopt the source
/// without changing how the read-only source is owned.
pub struct RegionLevelPreparation {
    source: RegionChunkSource,
}

impl RegionLevelPreparation {
    pub fn prepare(root: &Path) -> Result<Self, RegionBackedBootError> {
        let layout = RegionWorldLayout::resolve(root)?;
        Ok(Self {
            source: RegionChunkSource::open(layout),
        })
    }

    pub fn source(&self) -> &RegionChunkSource {
        &self.source
    }

    pub fn source_mut(&mut self) -> &mut RegionChunkSource {
        &mut self.source
    }

    pub fn into_source(self) -> RegionChunkSource {
        self.source
    }
}

impl RegionChunkSource {
    pub fn open(layout: RegionWorldLayout) -> Self {
        let level_name = layout
            .root()
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("disposable-world")
            .to_owned();
        let info = RegionStorageInfo::new(
            level_name,
            rivet_world::level::overworld(),
            "region".to_owned(),
            true,
        );
        let storage =
            RegionFileStorage::new_read_only(info, layout.overworld_region().to_path_buf());
        Self { layout, storage }
    }

    pub fn layout(&self) -> &RegionWorldLayout {
        &self.layout
    }

    /// Read and extract one serialized chunk. `None` from storage is a typed
    /// no-generation error, never a request for a superflat replacement.
    pub fn read_serializable(
        &mut self,
        pos: ChunkPos,
    ) -> Result<SerializableChunkData, RegionBackedBootError> {
        let tag = self
            .storage
            .read(&pos)
            .map_err(RegionBackedBootError::RegionRead)?
            .ok_or(RegionBackedBootError::MissingChunkNoGeneration(pos))?;
        SerializableChunkData::parse(
            height_accessor::create(OVERWORLD_MIN_Y, OVERWORLD_HEIGHT),
            &tag,
        )
        .map_err(RegionBackedBootError::SerializableChunk)?
        .ok_or(RegionBackedBootError::MissingChunkStatus(pos))
    }

    /// Read, extract, and validate one serialized chunk for runtime
    /// composition. The preflight applies the same capability boundary
    /// `reconstruct_runtime_chunk` uses — `validate_full_for_reconstruction` —
    /// so serialized block entities, stored ticks, and non-empty structure
    /// `starts` are carried (not rejected) and the unsupported surfaces (proto
    /// status, blending, persistent data, non-empty entities) surface their
    /// typed errors here. Section/palette/light decode validation is not part of
    /// this boundary: `reconstruct_runtime_chunk` decodes those inside its
    /// catch-unwound `reconstruct_sections` step, so a chunk that passes the
    /// preflight can still fail reconstruction on a malformed section or light
    /// payload.
    pub fn load_for_composition(
        &mut self,
        pos: ChunkPos,
    ) -> Result<SerializableChunkData, RegionBackedBootError> {
        let data = self.read_serializable(pos)?;
        data.validate_full_for_reconstruction()
            .map_err(RegionBackedBootError::SerializableChunk)?;
        Ok(data)
    }
}

/// The overworld dimension's fixed geometry for the disposable New World
/// (Paper `NoiseBasedChunkGenerator` reads these from `world_gen_settings.dat`,
/// but the data-version/seed/spawn slice only needs the three constants the
/// M1 world pins). RivetTodo(#516): the dimension-type holder and the real
/// noise-settings decode replace these when the worldgen settings slice lands.
pub const OVERWORLD_MIN_Y: i32 = -64;
/// `dimensionType.height` — the overworld dimension height.
pub const OVERWORLD_HEIGHT: i32 = 384;
/// `NoiseGeneratorSettings.seaLevel` — the overworld noise settings' sea level.
pub const OVERWORLD_SEA_LEVEL: i32 = 63;

/// The pinned data version the #371 disposable New World was captured at.
pub(crate) const EXPECTED_DATA_VERSION: i32 = 4903;

/// Read, preflight, reconstruct, and bridge one existing chunk from the
/// read-only region source into an owned server `LevelChunk` — the shared
/// boot/on-demand reconstruction step. Recoverable reconstruction diagnostics
/// fail loudly (the boot and the on-demand recenter both reject a chunk whose
/// content differs from what was stored), and absent/corrupt chunks surface
/// their typed [`RegionBackedBootError`] — never generation, never a superflat
/// fallback.
pub fn load_and_reconstruct_chunk(
    source: &mut RegionChunkSource,
    pos: ChunkPos,
) -> Result<LevelChunk, RegionBackedBootError> {
    let data = source.load_for_composition(pos)?;
    let accessor = height_accessor::create(OVERWORLD_MIN_Y, OVERWORLD_HEIGHT);
    let reconstruction = rivet_world::chunk::storage::reconstruct_runtime_chunk(
        pos, data, accessor, true, // the overworld dimension has skylight.
    )
    .map_err(RegionBackedBootError::ChunkReconstruction)?;
    if !reconstruction.section_diagnostics.is_empty()
        || !reconstruction.parse_diagnostics.is_empty()
    {
        return Err(RegionBackedBootError::ReconstructionDiagnostics {
            section: reconstruction.section_diagnostics,
            parse: reconstruction.parse_diagnostics,
        });
    }
    LevelChunk::from_bridge(reconstruction).map_err(RegionBackedBootError::LevelChunkBridge)
}

/// Compose the read-only region-backed overworld boot: validate `level.dat`
/// (`Data.DataVersion` 4903), decode the real spawn `RespawnData` through the
/// finalized `respawn_data_codec` (#515), read the real world seed and the
/// overworld generator type from Paper's dimension or vanilla's root
/// `data/minecraft/world_gen_settings.dat`, build the
/// `ServerLevelConfig`, reconstruct every chunk of the view-distance-4
/// `ChunkTrackingView` (the exact 117-position square centered on the spawn
/// chunk, #100), and install each owned `LevelChunk` into the
/// tick-thread-owned `ChunkMap` under `MissingChunkPolicy::RequireLoaded`.
///
/// This is the smallest end-to-end read-only boot composition: no generation,
/// no writes, no launcher-save discovery, and no superflat fallback — an
/// absent or corrupt chunk anywhere in the view fails the boot with its typed
/// `RegionBackedBootError` instead of being replaced. The #519 auxiliary
/// payloads (stored block/fluid ticks, block-entity outcomes + pending NBT,
/// structure references) are carried onto each installed server chunk as owned
/// tick-thread state; nothing is scheduled, spawned, generated, written, or
/// fallen back (#370/#341/#369).
///
/// The overworld is advertised through its real login metadata: the generator
/// type read from `world_gen_settings.dat` drives `ServerLevel::is_flat`,
/// which `Server::try_new` wires into the session's login `is_flat` flag.
/// Block-entity packet emission stays an honest remaining boundary: the
/// installed chunks carry the serialized block entities, but the join burst
/// still sends an empty block-entity list (#341 materialization).
pub fn boot_level(root: &Path) -> Result<ServerLevel, RegionBackedBootError> {
    boot_level_with_time_policy(root, false)
}

/// The caller owns the resolved server-global time policy. The default
/// read-only harness uses Paper's per-world default; it does not parse a
/// different server's paper-global.yml from inside the world directory.
pub fn boot_level_with_time_policy(
    root: &Path,
    affects_all_worlds: bool,
) -> Result<ServerLevel, RegionBackedBootError> {
    let mut prepared = RegionLevelPreparation::prepare(root)?;
    let level = read_level_metadata(prepared.source().layout())?;
    let respawn = level.spawn;
    let mut pack_authority =
        super::generated_boot::PinnedBuiltinPackAuthority::for_world_root(root)?;
    let boot_settings = level
        .pending_settings
        .finalize(&mut pack_authority, false, false)?;
    // This boot composes the overworld dimension exclusively: the region
    // layout, the geometry constants, and `ServerLevel::dimension()` are all
    // overworld. A same-version `level.dat` whose spawn anchors another
    // dimension would otherwise boot "successfully" while the login and
    // default-spawn packets advertise different worlds — reject the mismatch
    // before reading the region.
    if respawn.dimension() != &overworld_dimension() {
        return Err(RegionBackedBootError::UnsupportedSpawnDimension {
            actual: Box::new(respawn.dimension().clone()),
            expected: Box::new(overworld_dimension()),
        });
    }
    let spawn_chunk = ChunkPos::containing(&respawn.pos());
    let dimension_path = root.join("dimensions/minecraft/overworld");
    let world_gen = read_world_gen_settings(root, &dimension_path)?;
    let config = ServerLevelConfig {
        dimension: overworld_dimension(),
        seed: world_gen.seed,
        min_y: OVERWORLD_MIN_Y,
        height: OVERWORLD_HEIGHT,
        sea_level: OVERWORLD_SEA_LEVEL,
        spawn_chunk,
        respawn_data: respawn,
        view_distance: 4,
        simulation_distance: 4,
        missing_chunk_policy: MissingChunkPolicy::RequireLoaded,
        is_flat: world_gen.is_flat,
    };
    // The empty `ChunkMap` guarantees `RequireLoaded` fails on any position the
    // boot did not install — never a superflat placeholder.
    let mut world = ServerLevel::new_region_backed(config);
    world.set_game_time(level.game_time);
    world.install_boot_settings(boot_settings);
    world.install_world_time(super::server_level::LevelWorldTime::load(
        &dimension_path,
        true,
    )?);
    let environment = super::generation_environment::GenerationEnvironment::load(
        &dimension_path,
        &world_gen.dimension_type,
        world
            .boot_settings()
            .expect("finalized boot settings")
            .enabled_features(),
        level.game_time,
    )?;
    world.install_clock_runtime(super::level_clock_runtime::LevelClockRuntime::load(
        &dimension_path,
        &world_gen.dimension_type,
        environment.advance_time(),
        affects_all_worlds,
    )?);
    world
        .install_generation_environment(environment)
        .map_err(|error| RegionBackedBootError::GenerationEnvironment(error.error))?;
    if let Some(uuid) = super::world_identity::read_world_uuid(&dimension_path)
        .map_err(|error| RegionBackedBootError::WorldIdentityRead(dimension_path.clone(), error))?
    {
        world.install_world_uuid(uuid);
    }
    // Reconstruct and install every chunk of the exact 117-chunk view square:
    // the join send-set (issue #100) must resolve every position from the
    // read-only region. A missing or corrupt chunk anywhere in the view fails
    // the boot typed (`MissingChunkNoGeneration`/`RegionRead`/
    // `SerializableChunk`/`ChunkReconstruction`), never with generation or a
    // superflat fallback.
    let mut positions = Vec::with_capacity(world.view().chunk_count());
    world.view().for_each(|pos| positions.push(pos));
    for pos in positions {
        let chunk = load_and_reconstruct_chunk(prepared.source_mut(), pos)?;
        assert!(
            world.install_loaded_chunk(chunk).is_ok(),
            "validated boot view contains each coordinate once"
        );
    }
    // The read-only region source moves into the world as its on-demand
    // authority (issue #185): a movement-driven recenter requesting a chunk
    // outside this boot-time view loads it from the same source, validates it
    // through the identical `load_and_reconstruct_chunk` boundary, and installs
    // it into the same `ChunkMap` — one authority, no duplicate cache, no
    // `Arc<RwLock>`, no writes, no generation, no superflat fallback.
    world.set_region_source(prepared.into_source());
    Ok(world)
}

/// The level.dat metadata the boot composes: the validated data version and
/// the decoded spawn.
struct LevelMetadata {
    spawn: RespawnData,
    game_time: i64,
    pending_settings: super::generated_boot::PendingBootSettings,
}

// WorldDataConfiguration's lenient optional field can hide an invalid list of
// custom packs behind the vanilla default. Require unambiguous input for the
// read-only resource authority before applying Paper's normal selection.
fn validate_saved_packs(raw: &Tag) -> Result<(), BootSettingsError> {
    let decoded =
        rivet_world::level::data_pack_config::codec::<NbtOps>().parse(&NbtOps::instance(), raw);
    let packs = decoded.result().ok_or_else(|| {
        BootSettingsError::PackAuthorityUnavailable("malformed level.dat DataPacks".into())
    })?;
    let mut seen = std::collections::BTreeSet::new();
    for id in packs.get_enabled().iter().chain(packs.get_disabled()) {
        if id.is_empty() || !seen.insert(id) {
            return Err(BootSettingsError::PackAuthorityUnavailable(format!(
                "empty or repeated level.dat pack id {id:?}"
            )));
        }
    }
    Ok(())
}

/// Read + decompress `level.dat`, validate `Data.DataVersion` (4903), and
/// decode `Data.spawn` through `LevelData.RespawnData.CODEC` (#515).
fn read_level_metadata(layout: &RegionWorldLayout) -> Result<LevelMetadata, RegionBackedBootError> {
    let bytes = std::fs::read(layout.level_dat())
        .map_err(|e| RegionBackedBootError::LevelDatRead(layout.level_dat().to_path_buf(), e))?;
    let tag = nbt_io::read_compressed(&bytes[..], &mut NbtAccounter::unlimited_heap())
        .map_err(|e| RegionBackedBootError::LevelDatRead(layout.level_dat().to_path_buf(), e))?;
    let data = tag
        .get_compound("Data")
        .ok_or(RegionBackedBootError::MissingLevelDatData)?;
    let data_version = data
        .get_int("DataVersion")
        .ok_or(RegionBackedBootError::MissingDataVersion)?;
    if data_version != EXPECTED_DATA_VERSION {
        return Err(RegionBackedBootError::UnsupportedDataVersion {
            actual: data_version,
            expected: EXPECTED_DATA_VERSION,
        });
    }
    let spawn_compound = data
        .get_compound("spawn")
        .ok_or(RegionBackedBootError::MissingSpawn)?;
    let ops = NbtOps::instance();
    let dynamic = Dynamic::new(&ops, Tag::Compound(spawn_compound.clone()));
    let decode = dynamic.decode(&ops, &*respawn_data_codec::<NbtOps>());
    let spawn = decode
        .result()
        .ok_or_else(|| {
            // Preserve the codec's own diagnostic (which field the
            // `RespawnData` decode rejected) instead of a static placeholder,
            // so a hostile `level.dat` reports the real cause.
            let message = decode
                .error_ref()
                .map(|error| error.message().to_string())
                .unwrap_or_else(|| "unknown RespawnData codec error".to_string());
            RegionBackedBootError::SpawnDecode { message }
        })?
        .0
        .clone();
    if let Some(packs) = data.get("DataPacks") {
        validate_saved_packs(packs)?;
    }
    Ok(LevelMetadata {
        spawn,
        game_time: data.get_long_or("Time", 0),
        pending_settings: super::generated_boot::PendingBootSettings::from_level_data(data),
    })
}

/// The world-gen metadata the boot composes: the real seed and the overworld
/// generator shape.
struct WorldGenSettings {
    seed: i64,
    dimension_type: rivet_registry::Identifier,
    /// `ServerLevel.isFlat()` — the overworld generator is a `FlatLevelSource`
    /// (`generator.type == "minecraft:flat"`). The real save uses
    /// `minecraft:noise` (not flat).
    is_flat: bool,
}

/// Read the real world seed and the overworld generator type from
/// `data/minecraft/world_gen_settings.dat` — the modern (26.2) home of the
/// seed (`WorldOptions.CODEC`'s `"seed"` long under the `data` compound;
/// `level.dat` no longer carries it) and of the generator shape Paper's
/// `ServerLevel.isFlat()` reads (`dimensions().get(typeKey).generator()
/// instanceof FlatLevelSource`). Missing fields are typed errors, never a
/// silent flat/seed default.
fn read_world_gen_settings(
    root: &Path,
    dimension: &Path,
) -> Result<WorldGenSettings, RegionBackedBootError> {
    // VanillaWorldMigration.migrateSavedData checks the overworld before the
    // root. Read the winning file in place, without copying or deleting it.
    // A present but broken dimension file must never expose a stale root seed.
    let file = world_gen_settings::TYPE.id().with_suffix(".dat");
    let mut path = file.resolve_against(&dimension.join("data"));
    let metadata = match path.symlink_metadata() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            path = file.resolve_against(&root.join("data"));
            path.symlink_metadata()
        }
        result => result,
    }
    .map_err(|error| RegionBackedBootError::WorldGenSettingsRead(path.clone(), error))?;
    if !metadata.is_file() {
        return Err(RegionBackedBootError::WorldGenSettingsRead(
            path,
            io::Error::new(
                io::ErrorKind::InvalidData,
                "expected a regular saved data file",
            ),
        ));
    }
    let bytes = std::fs::read(&path)
        .map_err(|e| RegionBackedBootError::WorldGenSettingsRead(path.clone(), e))?;
    let tag = nbt_io::read_compressed(&bytes[..], &mut NbtAccounter::unlimited_heap())
        .map_err(|e| RegionBackedBootError::WorldGenSettingsRead(path.clone(), e))?;
    let data = tag
        .get_compound("data")
        .ok_or(RegionBackedBootError::MissingWorldGenSettingsData)?;
    let seed = data
        .get_long("seed")
        .ok_or(RegionBackedBootError::MissingSeed)?;
    let dimensions = data
        .get_compound("dimensions")
        .ok_or(RegionBackedBootError::MissingWorldGenSettingsDimensions)?;
    let overworld = dimensions
        .get_compound("minecraft:overworld")
        .ok_or(RegionBackedBootError::MissingOverworldDimension)?;
    let generator = overworld
        .get_compound("generator")
        .ok_or(RegionBackedBootError::MissingOverworldGenerator)?;
    let generator_type = generator
        .get_string("type")
        .ok_or(RegionBackedBootError::MissingGeneratorType)?;
    let dimension_type = overworld
        .get_string("type")
        .and_then(|key| {
            rivet_registry::Identifier::try_parse_result(key)
                .ok()
                .flatten()
        })
        .ok_or(RegionBackedBootError::UnsupportedDimensionType)?;
    Ok(WorldGenSettings {
        seed,
        dimension_type,
        is_flat: generator_type == "minecraft:flat",
    })
}

#[derive(Debug, thiserror::Error)]
pub enum RegionBackedBootError {
    #[error(transparent)]
    WorldTime(#[from] super::server_level::WorldTimeError),
    #[error(transparent)]
    Clock(#[from] super::level_clock_runtime::LevelClockError),
    #[error(transparent)]
    GenerationEnvironment(#[from] super::generation_environment::GenerationEnvironmentError),
    #[error(transparent)]
    BootSettings(#[from] BootSettingsError),
    #[error("could not read Paper world identity under {0}: {1}")]
    WorldIdentityRead(PathBuf, #[source] io::Error),
    #[error("UNVERIFIED invalid disposable level root: {0}")]
    InvalidLevelRoot(PathBuf),
    #[error("UNVERIFIED disposable level is missing level.dat: {0}")]
    MissingLevelDat(PathBuf),
    #[error("UNVERIFIED disposable level is missing overworld region layout: {0}")]
    MissingOverworldRegion(PathBuf),
    #[error("UNVERIFIED level.dat could not be read: {0}: {1}")]
    LevelDatRead(PathBuf, #[source] io::Error),
    #[error("UNVERIFIED level.dat has no Data compound")]
    MissingLevelDatData,
    #[error("UNVERIFIED level.dat has no DataVersion")]
    MissingDataVersion,
    #[error("UNVERIFIED level.dat DataVersion {actual} != pinned {expected} (dependency #323)")]
    UnsupportedDataVersion { actual: i32, expected: i32 },
    #[error("UNVERIFIED level.dat has no spawn compound")]
    MissingSpawn,
    #[error("UNVERIFIED level.dat spawn failed to decode: {message}")]
    SpawnDecode { message: String },
    #[error("UNVERIFIED world_gen_settings.dat could not be read: {0}: {1}")]
    WorldGenSettingsRead(PathBuf, #[source] io::Error),
    #[error("UNVERIFIED world_gen_settings.dat has no data compound")]
    MissingWorldGenSettingsData,
    #[error("UNVERIFIED world_gen_settings.dat has no seed")]
    MissingSeed,
    #[error("UNVERIFIED world_gen_settings.dat has no dimensions compound")]
    MissingWorldGenSettingsDimensions,
    #[error("UNVERIFIED world_gen_settings.dat has no minecraft:overworld dimension")]
    MissingOverworldDimension,
    #[error("UNVERIFIED world_gen_settings.dat overworld has no generator")]
    MissingOverworldGenerator,
    #[error("UNVERIFIED world_gen_settings.dat overworld generator has no type")]
    MissingGeneratorType,
    #[error(
        "UNVERIFIED world_gen_settings.dat overworld type is not a registered dimension identifier"
    )]
    UnsupportedDimensionType,
    #[error("UNVERIFIED read-only region read failed: {0}")]
    RegionRead(#[source] io::Error),
    #[error("UNVERIFIED chunk {0} is absent; generation and superflat fallback are disabled")]
    MissingChunkNoGeneration(ChunkPos),
    #[error("UNVERIFIED chunk {0} has no usable Status")]
    MissingChunkStatus(ChunkPos),
    #[error("UNVERIFIED serialized chunk is unsupported: {0}")]
    SerializableChunk(#[source] SerializableChunkDataError),
    #[error("UNVERIFIED chunk reconstruction failed: {0}")]
    ChunkReconstruction(#[source] ChunkReconstructionError),
    #[error(
        "UNVERIFIED level.dat spawn dimension {actual} is not the composed overworld {expected}"
    )]
    UnsupportedSpawnDimension {
        actual: Box<ResourceKey<LevelKey>>,
        expected: Box<ResourceKey<LevelKey>>,
    },
    #[error(
        "UNVERIFIED chunk reconstruction surfaced recoverable diagnostics (section: {section:?}, parse: {parse:?})"
    )]
    ReconstructionDiagnostics {
        section: Vec<SectionCodecDiagnostic>,
        parse: Vec<ChunkParseDiagnostic>,
    },
    #[error("UNVERIFIED reconstructed chunk could not be bridged into the server level chunk: {0}")]
    LevelChunkBridge(#[source] LevelChunkBridgeError),
}

#[cfg(test)]
#[path = "paper_save_boot_tests.rs"]
mod paper_save_boot_tests;

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use rivet_nbt::compound_tag::CompoundTag;
    use rivet_nbt::nbt_io;
    use rivet_nbt::string_tag::StringTag;
    use rivet_registry::core::BlockPos;
    use rivet_util::data_io::DataOutputStream;
    use rivet_world::chunk::status::ChunkStatus;
    use rivet_world::chunk::storage::serializable_chunk_data::parse_section_lights;

    use super::*;
    use crate::server::level::chunk_tracking_view::ChunkTrackingView;
    use crate::server::level::player_chunk_loader::PlayerChunkLoader;
    use crate::server::level::test_support::{
        ChunkPayload, REAL_SEED, REAL_SPAWN, load_fixture, loaded_world_fixture, loaded_world_root,
        relocate_ticks, spawn_east_move_enter, write_entered_cells, write_level_dat,
        write_region_chunks, write_view_chunks, write_world_gen_settings,
        write_world_gen_settings_type,
    };

    // Fixtures here hand-craft minimal region buffers (a single version-3
    // chunk). Exercising real launcher-created overworld regions — Spigot
    // sentinel 255, external `.mcc`, oversized supplements, full header
    // validation — belongs to the #316 harness once this branch can boot past
    // the #323 `level.dat` boundary.

    fn layout() -> (tempfile::TempDir, RegionWorldLayout) {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("level.dat"), b"copied-level").unwrap();
        fs::create_dir_all(temp.path().join("dimensions/minecraft/overworld/region")).unwrap();
        let layout = RegionWorldLayout::resolve(temp.path()).unwrap();
        (temp, layout)
    }

    fn write_chunk(layout: &RegionWorldLayout, mut chunk: CompoundTag) {
        chunk.put_int("xPos", 0);
        chunk.put_int("zPos", 0);
        let mut nbt = Vec::new();
        nbt_io::write(&chunk, &mut DataOutputStream::new(&mut nbt)).unwrap();
        let sectors = (nbt.len() + 5).div_ceil(4096);
        let mut region = vec![0u8; 8192 + sectors * 4096];
        region[..4].copy_from_slice(&((2i32 << 8) | sectors as i32).to_be_bytes());
        region[8192..8196].copy_from_slice(&((nbt.len() as i32) + 1).to_be_bytes());
        region[8196] = 3;
        region[8197..8197 + nbt.len()].copy_from_slice(&nbt);
        fs::write(layout.overworld_region().join("r.0.0.mca"), region).unwrap();
    }

    fn full_chunk() -> CompoundTag {
        let mut chunk = CompoundTag::new();
        chunk.put_string("Status", "minecraft:full");
        chunk
    }

    #[test]
    fn resolves_only_the_overworld_layout_below_supplied_root() {
        let (temp, layout) = layout();
        assert_eq!(layout.root(), temp.path());
        assert_eq!(layout.level_dat(), temp.path().join("level.dat"));
        assert_eq!(
            layout.overworld_region(),
            temp.path().join("dimensions/minecraft/overworld/region")
        );
    }

    #[test]
    fn layout_reports_metadata_and_region_prerequisites_separately() {
        let temp = tempfile::tempdir().unwrap();
        assert!(matches!(
            RegionWorldLayout::resolve(temp.path()),
            Err(RegionBackedBootError::MissingLevelDat(_))
        ));

        fs::write(temp.path().join("level.dat"), b"copied-level").unwrap();
        assert!(matches!(
            RegionWorldLayout::resolve(temp.path()),
            Err(RegionBackedBootError::MissingOverworldRegion(_))
        ));
    }

    #[test]
    fn missing_chunk_never_creates_region_or_falls_back() {
        let (_temp, layout) = layout();
        let region = layout.overworld_region().to_path_buf();
        let mut source = RegionChunkSource::open(layout);
        assert!(matches!(
            source.read_serializable(ChunkPos::ZERO),
            Err(RegionBackedBootError::MissingChunkNoGeneration(pos)) if pos == ChunkPos::ZERO
        ));
        assert!(fs::read_dir(region).unwrap().next().is_none());
    }

    #[test]
    fn allocated_corrupt_chunk_is_a_read_error_not_absence() {
        let (_temp, layout) = layout();
        let path = layout.overworld_region().join("r.0.0.mca");
        let mut bytes = vec![0u8; 3 * 4096];
        bytes[..4].copy_from_slice(&((2i32 << 8) | 1).to_be_bytes());
        fs::write(&path, &bytes).unwrap();

        let mut source = RegionChunkSource::open(layout);
        assert!(matches!(
            source.read_serializable(ChunkPos::ZERO),
            Err(RegionBackedBootError::RegionRead(ref error))
                if error.kind() == io::ErrorKind::InvalidData
        ));
        drop(source);
        assert_eq!(fs::read(path).unwrap(), bytes);
    }

    #[test]
    fn boot_stops_at_the_level_dat_metadata_boundary() {
        // A hand-crafted temp level's `level.dat` is not gzip NBT, so the boot
        // stops at the typed metadata boundary instead of silently replacing the
        // world with superflat defaults. Metadata must come from the real
        // `level.dat`, never from the superflat config.
        let (_temp, layout) = layout();
        assert!(matches!(
            boot_level(layout.root()),
            Err(RegionBackedBootError::LevelDatRead(_, _))
        ));
    }

    #[test]
    fn configured_level_is_not_ignored_when_join_is_disabled() {
        let (_temp, layout) = layout();
        let error = crate::server::Server::try_new(crate::server::ServerConfig {
            enable_join: false,
            level_path: Some(layout.root().to_path_buf()),
            ..Default::default()
        })
        .err()
        .expect("configured level must fail at its current typed boundary");
        assert!(matches!(error, RegionBackedBootError::LevelDatRead(_, _)));
    }

    #[test]
    fn region_boot_owns_saved_clocks_and_respects_the_saved_time_rule() {
        use super::super::world_clocks::ClockState;
        use rivet_nbt::tag_parser::parse_compound_fully;
        use rivet_registry::Identifier;

        let temp = tempfile::tempdir().unwrap();
        loaded_world_root(&temp);
        let level_path = temp.path().join("level.dat");
        let mut metadata = nbt_io::read_compressed(
            &fs::read(&level_path).unwrap()[..],
            &mut NbtAccounter::unlimited_heap(),
        )
        .unwrap();
        metadata
            .get_compound_or_empty_mut("Data")
            .put_long("Time", 42000);
        nbt_io::write_compressed(&metadata, fs::File::create(&level_path).unwrap()).unwrap();

        let saved_dir = temp
            .path()
            .join("dimensions/minecraft/overworld/data/minecraft");
        fs::create_dir_all(&saved_dir).unwrap();
        let clock_path = saved_dir.join("world_clocks.dat");
        let rules_path = saved_dir.join("game_rules.dat");
        for (path, data) in [
            (
                &clock_path,
                r#"{"minecraft:overworld":{total_ticks:13000L,partial_tick:0.5f,rate:0.25f,paused:false}}"#,
            ),
            (&rules_path, r#"{"minecraft:advance_time":false}"#),
        ] {
            let mut root = CompoundTag::new();
            root.put_int("DataVersion", EXPECTED_DATA_VERSION);
            root.put(
                "data".into(),
                Tag::Compound(parse_compound_fully(data).unwrap()),
            );
            nbt_io::write_compressed(&root, fs::File::create(path).unwrap()).unwrap();
        }
        let inputs = [&level_path, &clock_path, &rules_path].map(|path| fs::read(path).unwrap());
        let mut world = boot_level(temp.path()).expect("saved clocks compose through region boot");
        assert_eq!(
            world.game_time(),
            42000,
            "game time is not the named clock's time"
        );
        let clocks = world
            .clock_runtime_mut()
            .expect("boot installs the clock owner");
        let overworld = Identifier::with_default_namespace("overworld");
        let expected = ClockState {
            total_ticks: 13000,
            partial_tick: 0.5,
            rate: 0.25,
            paused: false,
        };
        assert_eq!(clocks.clocks().state(&overworld).unwrap(), expected);
        assert!(
            !clocks.advance_time(),
            "the actual SavedData rule reaches the clock owner"
        );
        assert!(!clocks.clocks().is_dirty(), "loading is not a mutation");
        clocks.tick();
        assert_eq!(clocks.clocks().state(&overworld).unwrap(), expected);
        assert!(
            !clocks.clocks().is_dirty(),
            "disabled advancement does not mark dirty"
        );
        assert_eq!(world.game_time(), 42000);
        drop(world);
        for (path, original) in [&level_path, &clock_path, &rules_path]
            .into_iter()
            .zip(inputs)
        {
            assert_eq!(
                fs::read(path).unwrap(),
                original,
                "read-only boot rewrote {}",
                path.display()
            );
        }
    }

    /// The real boot: `boot_level` on the pinned-loaded-world temp world
    /// reconstructs and installs every chunk of the exact 117-chunk view square
    /// (issue #100), decodes the real spawn, reads the real seed and the real
    /// generator shape, and installs the owned `LevelChunk`s into the
    /// tick-thread-owned `ChunkMap` under `RequireLoaded`. The empty map is
    /// guaranteed by the exact preload: every position in the view resolves and
    /// nothing outside it is installed.
    #[test]
    fn real_loaded_world_boots_the_exact_117_chunk_view() {
        let temp = tempfile::tempdir().unwrap();
        loaded_world_root(&temp);
        let world = boot_level(temp.path()).expect("the pinned loaded world boots");

        // Every position of the view-distance-4 square is installed (117
        // chunks), and per-coordinate lookup resolves each one.
        assert_eq!(world.view().chunk_count(), 117);
        assert_eq!(world.chunk_map().len(), 117);
        let mut installed = 0;
        world.view().for_each(|pos| {
            let chunk = world
                .chunk_map()
                .get_chunk(pos)
                .expect("every view position is installed");
            assert_eq!(chunk.pos(), pos);
            installed += 1;
        });
        assert_eq!(installed, 117);

        // The spawn chunk is installed at its position, not a superflat
        // placeholder.
        let chunk = world
            .chunk_map()
            .get_chunk(ChunkPos::new(-1, -3))
            .expect("the reconstructed spawn chunk is installed at its position");
        assert_eq!(chunk.pos(), ChunkPos::new(-1, -3));
        assert_eq!(chunk.get_min_y(), -64);
        assert_eq!(chunk.get_height(), 384);
        assert_eq!(chunk.get_sections().len(), 24);

        // The real metadata is composed, not the superflat defaults: spawn
        // (-16,68,-48) from level.dat and seed 9110734097863663269 from
        // world_gen_settings.dat.
        assert_eq!(world.get_respawn_data().pos(), BlockPos::new(-16, 68, -48));
        assert_eq!(world.seed(), REAL_SEED);
        assert_eq!(
            world.missing_chunk_policy(),
            MissingChunkPolicy::RequireLoaded
        );
        assert_eq!(world.get_sea_level(), OVERWORLD_SEA_LEVEL);

        // The real generator shape (minecraft:noise) drives `is_flat` false —
        // the login flag the region-backed overworld advertises.
        assert!(
            !world.is_flat(),
            "the noise overworld must not advertise flat"
        );

        // The content is real overworld terrain (distinct surface vs deep
        // blocks, not the superflat single-stone column): block (0,68,-48) at
        // the spawn is sky (air) while deep underground (0,-60,-48) is a dense
        // block. `BlockState::new` reads the same behavior tables the server
        // `state_flags` resolver uses.
        let surface =
            rivet_registry::block_state::BlockState::new(chunk.get_block_state(0, 68, -48));
        let deep = rivet_registry::block_state::BlockState::new(chunk.get_block_state(0, -60, -48));
        assert!(
            surface.is_air(),
            "spawn air block expected, got {:?}",
            surface
        );
        assert!(
            deep.blocks_motion(),
            "deep underground must be a dense block"
        );

        // The packet light payload is derived once through the #184 send seam
        // and carries the loaded save's real light (issue #531): the spawn
        // fixture is a vanilla-format save whose plain `SkyLight` arrays at
        // Y=4 and Y=5 are installed at light-section indices 9 and 10
        // (minLightSection -5), so the sky update mask has bits 9|10 set and
        // the two 2048-byte layers travel in ascending section order. Block
        // light, the empty masks, and the trust-edges byte (26.2 has none) stay
        // empty — the same payload Paper's `prepareSectionData` emits for these
        // sections.
        let light = chunk.light_data();
        assert_eq!(light.sky_y_mask(), &[0x600]);
        assert!(light.block_y_mask().is_empty());
        assert!(light.empty_sky_y_mask().is_empty());
        assert!(light.empty_block_y_mask().is_empty());
        assert_eq!(light.sky_updates().len(), 2);
        assert!(light.block_updates().is_empty());
        assert!(light.sky_updates().iter().all(|layer| layer.len() == 2048));

        // The two sky layers travel byte-for-byte from the fixture's plain
        // `SkyLight` arrays (no transposition or corruption at the
        // `from_bridge`/`light_data` seam): re-parse the fixture and pin the
        // exact arrays the send carries.
        let fixture = load_fixture(&loaded_world_fixture());
        let fixture_sections = parse_section_lights(&fixture);
        let sky_at = |y: i32| {
            fixture_sections
                .iter()
                .find(|s| s.y == y)
                .unwrap_or_else(|| panic!("stored sky at Y={y}"))
                .sky_light
                .clone()
                .expect("plain sky array")
        };
        assert_eq!(light.sky_updates(), &[sky_at(4), sky_at(5)]);
    }

    /// A hostile `level.dat` spawn compound that decodes to a typed
    /// `RespawnData` failure surfaces the codec's own diagnostic in the
    /// `SpawnDecode` error (which field the decode rejected), not a static
    /// placeholder. Dropping `dimension` is the canonical field-absent case
    /// (`"No key dimension in MapLike[...]"`).
    #[test]
    fn spawn_decode_error_preserves_the_codec_diagnostic() {
        let temp = tempfile::tempdir().unwrap();
        write_level_dat(temp.path(), REAL_SPAWN);
        let mut level = read_level_dat_for_patch(temp.path());
        level
            .get_compound_or_empty_mut("Data")
            .get_compound_or_empty_mut("spawn")
            .remove("dimension");
        let mut bytes = Vec::new();
        nbt_io::write_compressed(&level, &mut bytes).unwrap();
        fs::write(temp.path().join("level.dat"), bytes).unwrap();
        fs::create_dir_all(temp.path().join("dimensions/minecraft/overworld/region")).unwrap();

        match boot_level(temp.path()) {
            Err(RegionBackedBootError::SpawnDecode { message }) => {
                assert!(
                    message.contains("dimension"),
                    "the codec diagnostic must name the missing field, got: {message}"
                );
            }
            _ => panic!("expected SpawnDecode, got a different boot outcome"),
        }
    }

    #[test]
    fn boot_rejects_a_mismatched_data_version() {
        let temp = tempfile::tempdir().unwrap();
        write_level_dat(temp.path(), REAL_SPAWN);
        // Patch the DataVersion to something older.
        let mut level = read_level_dat_for_patch(temp.path());
        level
            .get_compound_or_empty_mut("Data")
            .put_int("DataVersion", 4902);
        let mut bytes = Vec::new();
        nbt_io::write_compressed(&level, &mut bytes).unwrap();
        fs::write(temp.path().join("level.dat"), bytes).unwrap();
        fs::create_dir_all(temp.path().join("dimensions/minecraft/overworld/region")).unwrap();

        assert!(matches!(
            boot_level(temp.path()),
            Err(RegionBackedBootError::UnsupportedDataVersion {
                actual: 4902,
                expected: 4903
            })
        ));
    }

    #[test]
    fn boot_rejects_a_missing_seed() {
        let temp = tempfile::tempdir().unwrap();
        write_level_dat(temp.path(), REAL_SPAWN);
        let mut settings = CompoundTag::new();
        settings.put("data".to_string(), Tag::Compound(CompoundTag::new()));
        let mut bytes = Vec::new();
        nbt_io::write_compressed(&settings, &mut bytes).unwrap();
        fs::create_dir_all(temp.path().join("data/minecraft")).unwrap();
        fs::write(
            temp.path().join("data/minecraft/world_gen_settings.dat"),
            bytes,
        )
        .unwrap();
        fs::create_dir_all(temp.path().join("dimensions/minecraft/overworld/region")).unwrap();

        assert!(matches!(
            boot_level(temp.path()),
            Err(RegionBackedBootError::MissingSeed)
        ));
    }

    /// The #519 auxiliary payloads are carried onto the installed server
    /// chunks as owned tick-thread state — never scheduled, spawned, generated,
    /// or written. Each aux fixture is installed at a view position: stored
    /// block/fluid ticks (relocated into the target chunk's bounds so the parse
    /// filter keeps them), a serialized block entity, and a structure reference.
    #[test]
    fn boot_carries_ticks_block_entities_and_structure_references_onto_installed_chunks() {
        let aux_fixture = |name: &str| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../tools/rivet-oracle/fixtures/loaded-world/chunk")
                .join(name)
        };

        // 1. Stored block ticks (the -17.-19 sand tick) carried at (-4,-4),
        //    relocated into that chunk's bounds.
        let block_ticks_pos = ChunkPos::new(-4, -4);
        let mut block_ticks = load_fixture(&aux_fixture("-17.-19.nbt"));
        relocate_ticks(&mut block_ticks, "block_ticks", block_ticks_pos);

        // 2. Stored fluid ticks (the -2.-2 fixture) at its natural view
        //    position (-2,-2): the tick coordinates are already inside the
        //    chunk, so the parse filter keeps them without relocation.
        let fluid_ticks_pos = ChunkPos::new(-2, -2);

        // 3. A serialized block entity (the -19.-21 chest) carried at (-3,-5);
        //    the entry position is re-anchored to the chunk by `getPosFromTag`.
        let block_entity_pos = ChunkPos::new(-3, -5);

        // 4. A structure reference (the 0.-4 mineshaft) at its natural view
        //    position (0,-4): the reference (5,-6) is 5 chunks away, within the
        //    >8 chessboard filter, so it is kept.
        let reference_pos = ChunkPos::new(0, -4);

        let temp = tempfile::tempdir().unwrap();
        write_level_dat(temp.path(), REAL_SPAWN);
        write_world_gen_settings(temp.path(), REAL_SEED);
        let region_dir = temp.path().join("dimensions/minecraft/overworld/region");
        fs::create_dir_all(&region_dir).unwrap();

        // Write the clean spawn chunk at every view position except the four
        // aux positions, which carry their fixture instead.
        let view = ChunkTrackingView::of(ChunkPos::new(-1, -3), 4);
        let mut chunks: Vec<(ChunkPos, ChunkPayload)> = Vec::with_capacity(view.chunk_count());
        view.for_each(|pos| {
            let fixture = if pos == block_ticks_pos {
                let tag = block_ticks.clone();
                Some(tag)
            } else if pos == fluid_ticks_pos {
                Some(load_fixture(&aux_fixture("-2.-2.nbt")))
            } else if pos == block_entity_pos {
                Some(load_fixture(&aux_fixture("-19.-21.nbt")))
            } else if pos == reference_pos {
                Some(load_fixture(&aux_fixture("0.-4.nbt")))
            } else {
                None
            };
            let mut chunk = fixture.unwrap_or_else(|| load_fixture(&loaded_world_fixture()));
            chunk.put_int("xPos", pos.x());
            chunk.put_int("zPos", pos.z());
            chunks.push((pos, ChunkPayload::Valid(chunk)));
        });
        write_region_chunks(&region_dir, &chunks);

        let world = boot_level(temp.path()).expect("the aux-bearing view boots");

        // Stored block ticks carried as owned tick-thread state.
        let block_ticks_chunk = world.chunk_map().get_chunk(block_ticks_pos).unwrap();
        let carried = block_ticks_chunk.block_ticks().pack(world.game_time());
        assert_eq!(carried.len(), 1, "the relocated sand tick is carried");
        assert_eq!(
            carried[0].pos,
            BlockPos::new(block_ticks_pos.x() * 16, 61, block_ticks_pos.z() * 16)
        );
        assert_eq!(
            carried[0].r#type,
            rivet_world::block::Block::from_name("minecraft:sand").expect("sand is a block")
        );

        // Stored fluid ticks carried (no relocation needed — natural position).
        let fluid_ticks_chunk = world.chunk_map().get_chunk(fluid_ticks_pos).unwrap();
        let carried_fluid = fluid_ticks_chunk.fluid_ticks().pack(world.game_time());
        assert_eq!(carried_fluid.len(), 1, "the fluid tick is carried");
        assert_ne!(
            carried_fluid[0].r#type,
            rivet_registry::fluid_id::FluidId::EMPTY,
            "the carried fluid is a real fluid"
        );

        // The serialized block entity is installed into the chunk's pending
        // authority (one position-keyed entry; outcomes derive from it in
        // source order); materialization stays the #341/#520 boundary.
        let be_chunk = world.chunk_map().get_chunk(block_entity_pos).unwrap();
        assert_eq!(be_chunk.pending_block_entities().len(), 1);
        assert_eq!(be_chunk.block_entity_outcomes().len(), 1);

        // The structure reference is installed into the chunk's `StructureAccess`
        // authority; the derived references reflect it.
        let ref_chunk = world.chunk_map().get_chunk(reference_pos).unwrap();
        let references = ref_chunk.structures_references();
        assert_eq!(references.len(), 1);
        assert_eq!(references[0].identifier.to_string(), "minecraft:mineshaft");
        assert_eq!(references[0].references.len(), 1);
    }

    /// A missing chunk anywhere in the 117-chunk view fails the boot typed with
    /// `MissingChunkNoGeneration` — never generation and never a superflat
    /// fallback. The first view position (the (-6,-7) non-corner after the
    /// raster's leading corner cut) is removed.
    #[test]
    fn boot_fails_typed_on_a_missing_view_chunk() {
        let missing_pos = ChunkPos::new(-6, -7);
        let temp = tempfile::tempdir().unwrap();
        write_level_dat(temp.path(), REAL_SPAWN);
        write_world_gen_settings(temp.path(), REAL_SEED);
        let region_dir = temp.path().join("dimensions/minecraft/overworld/region");
        fs::create_dir_all(&region_dir).unwrap();

        let view = ChunkTrackingView::of(ChunkPos::new(-1, -3), 4);
        let mut chunks: Vec<(ChunkPos, ChunkPayload)> = Vec::with_capacity(view.chunk_count() - 1);
        view.for_each(|pos| {
            if pos == missing_pos {
                return;
            }
            let mut chunk = load_fixture(&loaded_world_fixture());
            chunk.put_int("xPos", pos.x());
            chunk.put_int("zPos", pos.z());
            chunks.push((pos, ChunkPayload::Valid(chunk)));
        });
        write_region_chunks(&region_dir, &chunks);

        assert!(matches!(
            boot_level(temp.path()),
            Err(RegionBackedBootError::MissingChunkNoGeneration(pos)) if pos == missing_pos
        ));
    }

    /// A corrupt chunk anywhere in the view fails the boot typed with the
    /// region read error — the NBT decode fails at the storage boundary, never
    /// a fallback. The corrupt entry is placed at the first view position the
    /// boot walks.
    #[test]
    fn boot_fails_typed_on_a_corrupt_view_chunk() {
        let corrupt_pos = ChunkPos::new(-6, -7);
        let temp = tempfile::tempdir().unwrap();
        write_level_dat(temp.path(), REAL_SPAWN);
        write_world_gen_settings(temp.path(), REAL_SEED);
        let region_dir = temp.path().join("dimensions/minecraft/overworld/region");
        fs::create_dir_all(&region_dir).unwrap();

        let view = ChunkTrackingView::of(ChunkPos::new(-1, -3), 4);
        let mut chunks: Vec<(ChunkPos, ChunkPayload)> = Vec::with_capacity(view.chunk_count());
        view.for_each(|pos| {
            if pos == corrupt_pos {
                // Garbage NBT bytes: the storage's `read_unlimited` fails with
                // a typed read error instead of decoding a phantom chunk.
                chunks.push((
                    pos,
                    ChunkPayload::Raw(vec![0x7f, 0x45, 0x4c, 0x46, 0xff, 0x00]),
                ));
                return;
            }
            let mut chunk = load_fixture(&loaded_world_fixture());
            chunk.put_int("xPos", pos.x());
            chunk.put_int("zPos", pos.z());
            chunks.push((pos, ChunkPayload::Valid(chunk)));
        });
        write_region_chunks(&region_dir, &chunks);

        assert!(matches!(
            boot_level(temp.path()),
            Err(RegionBackedBootError::RegionRead(ref error))
                if error.kind() == io::ErrorKind::InvalidData
        ));
    }

    /// The boot rejects a same-version `level.dat` whose spawn anchors another
    /// dimension before it reads the region: the overworld-only composition
    /// would otherwise boot "successfully" while login and default-spawn
    /// advertise different worlds.
    #[test]
    fn boot_rejects_a_spawn_dimension_other_than_overworld() {
        let temp = tempfile::tempdir().unwrap();
        write_level_dat(temp.path(), REAL_SPAWN);
        let mut level = read_level_dat_for_patch(temp.path());
        level
            .get_compound_or_empty_mut("Data")
            .get_compound_or_empty_mut("spawn")
            .put(
                "dimension".to_string(),
                Tag::String(StringTag::value_of("minecraft:the_nether".to_string())),
            );
        let mut bytes = Vec::new();
        nbt_io::write_compressed(&level, &mut bytes).unwrap();
        fs::write(temp.path().join("level.dat"), bytes).unwrap();
        fs::create_dir_all(temp.path().join("dimensions/minecraft/overworld/region")).unwrap();

        let error = boot_level(temp.path())
            .err()
            .expect("a nether spawn must not boot the overworld composition");
        match error {
            RegionBackedBootError::UnsupportedSpawnDimension { actual, expected } => {
                assert_eq!(actual.identifier().to_string(), "minecraft:the_nether");
                assert_eq!(expected.identifier().to_string(), "minecraft:overworld");
            }
            other => panic!("expected UnsupportedSpawnDimension, got {other:?}"),
        }
    }

    /// A section carrying a persisted Starlight initialisation state outside
    /// `0..=3` survives reconstruction as `InitState::Other`, which the #184
    /// send seam (`to_vanilla_nibble`) cannot represent and would panic on. The
    /// boot rejects the chunk with the typed `LevelChunkBridgeError`
    /// `UnsupportedLightState` boundary instead of aborting the process.
    #[test]
    fn boot_rejects_an_unsupported_persisted_starlight_state() {
        let temp = tempfile::tempdir().unwrap();
        write_level_dat(temp.path(), REAL_SPAWN);
        write_world_gen_settings(temp.path(), REAL_SEED);
        let region_dir = temp.path().join("dimensions/minecraft/overworld/region");
        fs::create_dir_all(&region_dir).unwrap();
        let view = ChunkTrackingView::of(ChunkPos::new(-1, -3), 4);
        let mut chunks: Vec<(ChunkPos, ChunkPayload)> = Vec::with_capacity(view.chunk_count());
        view.for_each(|pos| {
            let mut chunk = load_fixture(&loaded_world_fixture());
            if pos == ChunkPos::new(-1, -3) {
                // Mark the chunk light-correct so `reconstruct_lights` actually
                // carries section light (the fixture itself is not
                // light-correct), then give section 0 a hostile
                // `starlight.skylight_state` outside `0..=3`.
                chunk.put_int("isLightOn", 1);
                chunk.put_int("starlight.light_version", 10);
                chunk
                    .get_list_or_empty_mut("sections")
                    .get_compound_or_empty_mut(0)
                    .put_int("starlight.skylight_state", 4);
            }
            chunk.put_int("xPos", pos.x());
            chunk.put_int("zPos", pos.z());
            chunks.push((pos, ChunkPayload::Valid(chunk)));
        });
        write_region_chunks(&region_dir, &chunks);

        assert!(matches!(
            boot_level(temp.path()),
            Err(RegionBackedBootError::LevelChunkBridge(
                LevelChunkBridgeError::UnsupportedLightState(_)
            ))
        ));
    }

    /// A `world_gen_settings.dat` whose overworld generator is a
    /// `FlatLevelSource` (`type: minecraft:flat`) keeps the booted world flat —
    /// the same `ServerLevel.isFlat()` semantics Paper derives from the real
    /// generator. The superflat login flag stays `true`, while the noise
    /// overworld (the real save) advertises `false`.
    #[test]
    fn boot_keeps_a_flat_generator_flat() {
        let temp = tempfile::tempdir().unwrap();
        write_level_dat(temp.path(), REAL_SPAWN);
        write_world_gen_settings_type(temp.path(), REAL_SEED, "minecraft:flat");
        let region_dir = temp.path().join("dimensions/minecraft/overworld/region");
        fs::create_dir_all(&region_dir).unwrap();
        write_view_chunks(&region_dir, &[]);

        let world = boot_level(temp.path()).expect("a flat-generator world boots");
        assert!(
            world.is_flat(),
            "minecraft:flat must advertise a flat world"
        );
    }

    fn read_level_dat_for_patch(root: &Path) -> CompoundTag {
        let bytes = fs::read(root.join("level.dat")).unwrap();
        nbt_io::read_compressed(
            &bytes[..],
            &mut rivet_nbt::nbt_accounter::NbtAccounter::unlimited_heap(),
        )
        .expect("level.dat readable for patching")
    }

    #[test]
    fn full_region_chunk_validates_for_runtime_composition() {
        let (_temp, layout) = layout();
        write_chunk(&layout, full_chunk());
        let mut source = RegionChunkSource::open(layout);
        let data = source
            .load_for_composition(ChunkPos::ZERO)
            .expect("a full region chunk must validate for composition");
        assert_eq!(data.status(), ChunkStatus::Full);
    }

    #[test]
    fn proto_and_blending_boundaries_remain_typed() {
        let (_temp, proto_layout) = layout();
        let mut proto = CompoundTag::new();
        proto.put_string("Status", "minecraft:noise");
        write_chunk(&proto_layout, proto);
        let mut source = RegionChunkSource::open(proto_layout);
        assert!(matches!(
            source.load_for_composition(ChunkPos::ZERO),
            Err(RegionBackedBootError::SerializableChunk(
                SerializableChunkDataError::UnsupportedChunkStatus {
                    status: ChunkStatus::Noise
                }
            ))
        ));

        let (_temp, blending_layout) = layout();
        let mut blending = full_chunk();
        let mut data = CompoundTag::new();
        data.put_int("min_section", -4);
        data.put_int("max_section", 20);
        blending.put("blending_data".to_owned(), Tag::Compound(data));
        write_chunk(&blending_layout, blending);
        let mut source = RegionChunkSource::open(blending_layout);
        assert!(matches!(
            source.load_for_composition(ChunkPos::ZERO),
            Err(RegionBackedBootError::SerializableChunk(
                SerializableChunkDataError::UnsupportedBlendingData
            ))
        ));
    }

    /// The `Server::try_new` login `is_flat` integration: a real region-backed
    /// overworld (`minecraft:noise` generator) advertises not-flat through the
    /// session's `JoinConfig.is_flat`, which drives the login packet's `is_flat`
    /// flag. The world must be bootable end-to-end first (`enable_join` on a
    /// noise generator), so this exercises the full composition, not just the
    /// `boot_level` half.
    #[test]
    fn try_new_wires_region_backed_login_is_flat_false() {
        let temp = tempfile::tempdir().unwrap();
        loaded_world_root(&temp);

        let server = crate::server::Server::try_new(crate::server::ServerConfig {
            enable_join: true,
            level_path: Some(temp.path().to_path_buf()),
            ..Default::default()
        })
        .expect("a real region-backed world boots the server");
        assert!(
            !server.join_is_flat(),
            "the noise overworld must advertise not-flat in the login"
        );
        // The region-backed boot reads the real seed from world_gen_settings.dat
        // — the config's generated-world seed must not leak into a loaded world.
        assert_eq!(
            server.join_seed(),
            REAL_SEED,
            "the loaded world keeps its real seed, not the config default"
        );
    }

    #[test]
    fn loaded_world_features_reach_server_config_and_custom_resources_refuse() {
        use rivet_nbt::{list_tag::ListTag, string_tag::StringTag};
        use rivet_world::flag::feature_flags;
        let temp = tempfile::tempdir().unwrap();
        loaded_world_root(&temp);
        let path = temp.path().join("level.dat");
        let mut tag = nbt_io::read_compressed(
            &std::fs::read(&path).unwrap()[..],
            &mut NbtAccounter::unlimited_heap(),
        )
        .unwrap();
        tag.get_compound_or_empty_mut("Data").put(
            "enabled_features".into(),
            Tag::List(ListTag::with_list(
                ["vanilla", "minecart_improvements", "redstone_experiments"]
                    .into_iter()
                    .map(|name| Tag::String(StringTag::value_of(name.into())))
                    .collect(),
            )),
        );
        let mut bytes = Vec::new();
        nbt_io::write_compressed(&tag, &mut bytes).unwrap();
        std::fs::write(&path, bytes).unwrap();
        let server = crate::server::Server::try_new(crate::server::ServerConfig {
            level_path: Some(temp.path().to_path_buf()),
            ..Default::default()
        })
        .unwrap();
        let flags = &server.config().enabled_features;
        assert!(flags.contains(&feature_flags::VANILLA));
        assert!(flags.contains(&feature_flags::MINECART_IMPROVEMENTS));
        assert!(flags.contains(&feature_flags::REDSTONE_EXPERIMENTS));
        std::fs::create_dir_all(temp.path().join("datapacks/custom")).unwrap();
        std::fs::write(temp.path().join("datapacks/custom/pack.mcmeta"), "{}").unwrap();
        assert!(matches!(
            boot_level(temp.path()),
            Err(RegionBackedBootError::BootSettings(
                super::super::generated_boot::BootSettingsError::PackAuthorityUnavailable(_)
            ))
        ));
    }

    /// The `enable_join: false` mirror branch: `Server::try_new` with no live
    /// session manager still advertises the booted region-backed world's real
    /// seed (the recomputed `region_level` path), so the `join_seed` accessor is
    /// identical whether or not a session manager is installed.
    #[test]
    fn try_new_wires_region_backed_seed_without_join() {
        let temp = tempfile::tempdir().unwrap();
        loaded_world_root(&temp);

        let server = crate::server::Server::try_new(crate::server::ServerConfig {
            enable_join: false,
            level_path: Some(temp.path().to_path_buf()),
            ..Default::default()
        })
        .expect("a real region-backed world boots the server");
        assert!(
            !server.join_is_flat(),
            "the noise overworld must advertise not-flat in the login"
        );
        assert_eq!(
            server.join_seed(),
            REAL_SEED,
            "the loaded world keeps its real seed without a session manager"
        );
    }

    /// The `Server::try_new` login `is_flat` integration for a flat generator:
    /// a `minecraft:flat` overworld keeps the login flag true, the same
    /// `ServerLevel.isFlat()` semantics as the superflat default.
    #[test]
    fn try_new_wires_flat_generator_login_is_flat_true() {
        let temp = tempfile::tempdir().unwrap();
        write_level_dat(temp.path(), REAL_SPAWN);
        write_world_gen_settings_type(temp.path(), REAL_SEED, "minecraft:flat");
        let region_dir = temp.path().join("dimensions/minecraft/overworld/region");
        fs::create_dir_all(&region_dir).unwrap();
        write_view_chunks(&region_dir, &[]);

        let server = crate::server::Server::try_new(crate::server::ServerConfig {
            enable_join: true,
            level_path: Some(temp.path().to_path_buf()),
            ..Default::default()
        })
        .expect("a flat-generator world boots the server");
        assert!(
            server.join_is_flat(),
            "minecraft:flat must keep the login is_flat flag true"
        );
        // A flat generator still carries the persisted seed from
        // world_gen_settings.dat, not the config's generated-world seed.
        assert_eq!(
            server.join_seed(),
            REAL_SEED,
            "the loaded flat world keeps its real seed"
        );
    }

    /// The superflat default: `Server::try_new` with no `level_path` advertises
    /// a flat login (the deterministic no-level superflat boot).
    #[test]
    fn try_new_defaults_to_flat_login_without_a_level() {
        let server = crate::server::Server::try_new(crate::server::ServerConfig {
            enable_join: true,
            ..Default::default()
        })
        .expect("the no-level superflat boot succeeds");
        assert!(
            server.join_is_flat(),
            "the no-level superflat boot must advertise flat"
        );
        // The no-level superflat boot carries the config's generated-world seed
        // into the world and login; the default stays the M1 fixture seed.
        assert_eq!(
            server.join_seed(),
            ServerLevelConfig::M1_FIXTURE_SEED,
            "the superflat default seed is the M1 fixture"
        );
    }

    /// `Server::try_new` with an explicit generated-world seed: the no-level
    /// superflat world and login advertise it (the `generated-world` contract's
    /// `rivet-server --seed 42`). A non-default seed proves the config value is
    /// carried, not the M1 fixture default.
    #[test]
    fn try_new_carries_the_config_seed_into_the_superflat_world() {
        let server = crate::server::Server::try_new(crate::server::ServerConfig {
            enable_join: true,
            seed: 7,
            ..Default::default()
        })
        .expect("the no-level superflat boot succeeds");
        assert_eq!(
            server.join_seed(),
            7,
            "the superflat world must carry the --seed value"
        );
    }

    fn assert_spawn_east_unload_packets(packets: &[crate::server::level::PlayPacket]) {
        use rivet_protocol::generated::packets::play::clientbound::PacketType;
        let old = ChunkTrackingView::of(ChunkPos::new(-1, -3), 4);
        let next = ChunkTrackingView::of(ChunkPos::new(0, -3), 4);
        let mut departed = Vec::new();
        old.for_each(|pos| {
            if !next.contains_pos(&pos) {
                departed.push(pos)
            }
        });
        let actual: Vec<_> = packets[..departed.len()]
            .iter()
            .map(|packet| {
                assert_eq!(packet.id, PacketType::ForgetLevelChunk.id());
                ChunkPos::unpack(i64::from_be_bytes(
                    packet
                        .body
                        .as_slice()
                        .try_into()
                        .expect("one packed chunk long"),
                ))
            })
            .collect();
        assert_eq!(
            actual, departed,
            "real negative-coordinate unloads precede the cache-center packet"
        );
        assert_eq!(
            packets[departed.len()].id,
            PacketType::SetChunkCacheCenter.id()
        );
        assert!(
            packets[departed.len() + 1..]
                .iter()
                .all(|p| p.id == PacketType::LevelChunkWithLight.id())
        );
    }

    /// A movement-driven recenter (issue #521) east from the spawn chunk
    /// resolves every entered cell from the read-only region on demand (issue
    /// #185) and installs it into the `ChunkMap` — no disconnect, no generation,
    /// no superflat fallback. The entered set is entirely beyond the boot-time
    /// view, so each packet is the freshly-loaded real chunk, and the map grows
    /// by exactly the 11 entered cells (the single authority).
    #[test]
    fn movement_recenter_loads_on_demand_chunk_from_region_outside_boot_view() {
        let temp = tempfile::tempdir().unwrap();
        loaded_world_root(&temp);
        let region_dir = temp.path().join("dimensions/minecraft/overworld/region");
        let enter = spawn_east_move_enter();
        write_entered_cells(&region_dir, &enter);

        let mut world = boot_level(temp.path()).expect("the loaded world boots");
        assert_eq!(world.chunk_map().len(), 117);
        assert!(
            world.is_region_backed(),
            "the boot installs the read-only source"
        );

        let mut loader = PlayerChunkLoader::new(ChunkPos::new(-1, -3));
        loader
            .add_and_send_chunks(&mut world, None)
            .expect("the spawn send-set encodes (all boot cells loaded)");
        let packets = loader
            .update(&mut world, ChunkPos::new(0, -3), None)
            .expect("the recenter loads the entered cells on demand");
        assert_spawn_east_unload_packets(&packets);

        // The cache-center packet then exactly the 11 entered chunks.
        let chunk_packets: Vec<&crate::server::level::PlayPacket> = packets
            .iter()
            .filter(|p| {
                p.id
                    == rivet_protocol::generated::packets::play::clientbound::PacketType::LevelChunkWithLight
                        .id()
            })
            .collect();
        assert_eq!(
            chunk_packets.len(),
            enter.len(),
            "the east move sends exactly the entered cells"
        );

        // Every entered cell is installed into the world's ChunkMap (one
        // authority) and its packet carries the real coordinate header — the
        // freshly loaded chunk, not a substituted placeholder.
        for pos in &enter {
            let chunk = world
                .chunk_map()
                .get_chunk(*pos)
                .unwrap_or_else(|| panic!("entered cell {pos} installed on demand"));
            assert_eq!(chunk.pos(), *pos);
        }
        assert_eq!(world.chunk_map().len(), 117 + enter.len());
        assert!(world.is_region_backed());
    }

    /// A recenter whose entered cells are absent from the region fails typed
    /// `UNVERIFIED` (the source's `MissingChunkNoGeneration` boundary) instead
    /// of disconnecting silently or substituting superflat content, and the
    /// failed recenter installs nothing.
    #[test]
    fn movement_recenter_fails_typed_when_on_demand_chunk_is_missing_from_region() {
        let temp = tempfile::tempdir().unwrap();
        loaded_world_root(&temp);
        let mut world = boot_level(temp.path()).expect("the loaded world boots");
        assert_eq!(world.chunk_map().len(), 117);

        let mut loader = PlayerChunkLoader::new(ChunkPos::new(-1, -3));
        loader
            .add_and_send_chunks(&mut world, None)
            .expect("the spawn send-set encodes");
        let err = loader
            .update(&mut world, ChunkPos::new(0, -3), None)
            .unwrap_err();
        assert!(
            err.contains("UNVERIFIED"),
            "a missing beyond-view chunk fails typed UNVERIFIED: {err}"
        );
        // The failed recenter installed nothing: the map is still the boot view.
        assert_eq!(world.chunk_map().len(), 117);
    }

    /// A recenter whose entered cell carries corrupt NBT fails typed with the
    /// source's region-read error — the storage's decode fails, never a
    /// superflat fallback. The corrupt entry is the first entered cell the
    /// walker resolves.
    #[test]
    fn movement_recenter_fails_typed_on_a_corrupt_on_demand_chunk() {
        let temp = tempfile::tempdir().unwrap();
        loaded_world_root(&temp);
        let region_dir = temp.path().join("dimensions/minecraft/overworld/region");
        let enter = spawn_east_move_enter();
        // Write every entered cell except the first as valid; the first carries
        // garbage NBT so the on-demand read fails at the storage boundary.
        let mut extras = Vec::with_capacity(enter.len());
        for (index, pos) in enter.iter().enumerate() {
            let payload = if index == 0 {
                ChunkPayload::Raw(vec![0x7f, 0x45, 0x4c, 0x46, 0xff, 0x00])
            } else {
                let mut chunk = load_fixture(&loaded_world_fixture());
                chunk.put_int("xPos", pos.x());
                chunk.put_int("zPos", pos.z());
                ChunkPayload::Valid(chunk)
            };
            extras.push((*pos, payload));
        }
        write_region_chunks(&region_dir, &extras);

        let mut world = boot_level(temp.path()).expect("the loaded world boots");
        let mut loader = PlayerChunkLoader::new(ChunkPos::new(-1, -3));
        loader
            .add_and_send_chunks(&mut world, None)
            .expect("the spawn send-set encodes");
        let err = loader
            .update(&mut world, ChunkPos::new(0, -3), None)
            .unwrap_err();
        assert!(
            err.contains("UNVERIFIED"),
            "a corrupt beyond-view chunk fails typed UNVERIFIED: {err}"
        );
        // The corrupt cell itself is never installed: the on-demand load fails
        // at the storage boundary before any install. The walk continues (each
        // entered cell is an independent `sendChunk`, like Java), so the other
        // entered cells load and install into the single `ChunkMap` authority;
        // the whole send-set still returns `Err`, so no partial set is emitted.
        assert!(
            world.chunk_map().get_chunk(enter[0]).is_none(),
            "the corrupt cell was never installed"
        );
        assert_eq!(
            world.chunk_map().len(),
            117 + enter.len() - 1,
            "the other entered cells loaded before the failed cell are installed"
        );
    }

    /// A movement-driven recenter (issue #521) onto a beyond-view chunk that
    /// carries non-empty `structures.starts` — the REAL New World case the
    /// Azalea acceptance surfaced: real chunks further from spawn carry
    /// structure starts, which the #519 reconstruction used to reject as
    /// `UnsupportedStructures`, disconnecting the session. The on-demand load
    /// must carry the starts verbatim (the `StructureStart` load path is not
    /// ported, #369) and keep the client connected — no UNVERIFIED failure, no
    /// fabricated starts.
    #[test]
    fn movement_recenter_loads_on_demand_chunk_with_structure_starts() {
        let temp = tempfile::tempdir().unwrap();
        loaded_world_root(&temp);
        let region_dir = temp.path().join("dimensions/minecraft/overworld/region");
        let enter = spawn_east_move_enter();
        // Write every entered cell carrying a non-empty `structures.starts`
        // compound, exactly as a real launcher-created chunk beyond spawn does.
        let mut extras = Vec::with_capacity(enter.len());
        for pos in &enter {
            let mut chunk = load_fixture(&loaded_world_fixture());
            chunk.put_int("xPos", pos.x());
            chunk.put_int("zPos", pos.z());
            let mut starts = CompoundTag::new();
            starts.put_string("minecraft:village", "pending");
            let mut structures = CompoundTag::new();
            structures.put("starts".into(), Tag::Compound(starts));
            chunk.put("structures".into(), Tag::Compound(structures));
            extras.push((*pos, ChunkPayload::Valid(chunk)));
        }
        write_region_chunks(&region_dir, &extras);

        let mut world = boot_level(temp.path()).expect("the loaded world boots");
        let mut loader = PlayerChunkLoader::new(ChunkPos::new(-1, -3));
        loader
            .add_and_send_chunks(&mut world, None)
            .expect("the spawn send-set encodes");
        let packets = loader
            .update(&mut world, ChunkPos::new(0, -3), None)
            .expect("the recenter loads starts-bearing entered cells on demand");
        assert_spawn_east_unload_packets(&packets);
        let chunk_packets: Vec<&crate::server::level::PlayPacket> = packets
            .iter()
            .filter(|p| {
                p.id
                    == rivet_protocol::generated::packets::play::clientbound::PacketType::LevelChunkWithLight
                        .id()
            })
            .collect();
        assert_eq!(
            chunk_packets.len(),
            enter.len(),
            "the east move sends exactly the entered cells (plus the cache-center packet)"
        );

        // Each installed entered cell carries the raw starts compound verbatim
        // — the data is preserved for the future #369 installer, never dropped.
        for pos in &enter {
            let chunk = world
                .chunk_map()
                .get_chunk(*pos)
                .unwrap_or_else(|| panic!("entered cell {pos} installed on demand"));
            let carried = chunk
                .structure_starts()
                .expect("the starts-bearing chunk carries its starts");
            assert!(
                carried.get("minecraft:village").is_some(),
                "the carried starts preserve the structure start: {pos}"
            );
        }
    }
}
