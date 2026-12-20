//! Offline whole-server worldgen differential. The calling thread is the only
//! tick thread. One level owns every dependency and every requested chunk for
//! the entire run, including cross-chunk writes and the handoff to FULL.
mod activation;
mod checkpoint;

use super::{
    EntityIdAllocator, ServerLevel, ServerLevelConfig,
    chunk_storage_worker::ChunkStorageWorker,
    entity_construction::{EntityConstructionRuntime, StructureMinecartFactory},
    entity_save_limits::EntitySaveLimits,
    generated_boot::{PendingBootSettings, PinnedBuiltinPackAuthority},
    generated_chunk_owner::{GeneratedChunkOwner, GenerationReadiness},
    generated_world::OverworldGenerator,
    generation_creature_runtime::WorldGenerationCreatureFactory,
    generation_environment::GenerationEnvironment,
    level_storage_access::LevelStorageAccess,
    server_level::MissingChunkPolicy,
    structure_generate_events::StructureGenerateAuthority,
    structure_generation::StructureGenerationRuntime,
    structure_placement_adapter::StructurePlacementRuntime,
    structure_spawn_events::{
        NativeStructureEventRegistry, StructureSpawnAuthority, StructureWorldIdentity,
        TracingStructureEventDiagnostics,
    },
    world_runtime_settings::WorldRuntimeSettings,
};
use rivet_registry::core::ChunkPos;
use rivet_world::{
    chunk::{
        status::ChunkStatus,
        storage::{RegionFileVersion, RegionStorageInfo},
    },
    level::world_data_configuration::WorldDataConfiguration,
    levelgen::structure::placement::PaperStructureSeeds,
};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Debug)]
pub struct StageA {
    seed: i64,
    matrix: Vec<ChunkPos>,
    output: PathBuf,
}

impl StageA {
    pub fn new(seed: i64, matrix: &str, output: PathBuf) -> std::result::Result<Self, String> {
        let mut positions = Vec::new();
        for pair in matrix.split(';') {
            let invalid = || format!("invalid --matrix chunk {pair:?}, expected x,z");
            let (x, z) = pair.split_once(',').ok_or_else(invalid)?;
            let pos = ChunkPos::new(
                x.parse().map_err(|_| invalid())?,
                z.parse().map_err(|_| invalid())?,
            );
            if pos.x() == i32::MIN || pos.z() == i32::MIN || !pos.is_valid() {
                return Err(format!("--matrix chunk {pair} outside world bounds"));
            }
            positions.push(pos);
        }
        positions.sort_unstable_by_key(|pos| (pos.x(), pos.z()));
        if positions.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err("duplicate --matrix chunk".into());
        }
        Ok(Self {
            seed,
            matrix: positions,
            output,
        })
    }

    /// One row per (status, requested chunk), including all refusals. A
    /// nonzero refusal count is distinct from a failed or truncated producer.
    pub fn run(&self) -> Result<usize> {
        let mut rows = BufWriter::new(File::create(&self.output)?);
        let payloads = self
            .output
            .with_file_name("payloads")
            .join("chunk/overworld");
        let root = tempfile::tempdir()?;
        let storage = Arc::new(LevelStorageAccess::open(root.path())?);
        let mut world = World::open(self.seed, root.path(), Arc::clone(&storage))?;
        let dimension = world.level.dimension().clone();
        let mut worker = ChunkStorageWorker::start(
            RegionStorageInfo::new("world".into(), dimension.clone(), "region".into(), true),
            storage.dimension_path(&dimension).join("region"),
            self.matrix.len(),
            RegionFileVersion::VERSION_NONE,
        )?;
        let result = self.generate(&mut world, &worker, &payloads, &mut rows);
        let outcome = ServerLevel::shutdown_chunk_storage(&mut worker);
        if outcome.panicked || outcome.first_error.is_some() || !outcome.recovered_saves.is_empty()
        {
            return Err(format!("chunk storage shutdown failed: {:?}", outcome.first_error).into());
        }
        result
    }

    fn generate(
        &self,
        world: &mut World,
        worker: &ChunkStorageWorker,
        payloads: &Path,
        rows: &mut impl Write,
    ) -> Result<usize> {
        let owner = world
            .level
            .generated_chunk_owner_mut()
            .ok_or("missing generation owner")?;
        let consumer = owner.new_consumer();
        let mut refusals = 0;
        for stage in ChunkStatus::ALL {
            let owner = world
                .level
                .generated_chunk_owner_mut()
                .ok_or("missing generation owner")?;
            if !owner.replace_requests(consumer, self.matrix.iter().map(|&pos| (pos, stage))) {
                return Err("generation consumer lost".into());
            }
            // Drain all runnable dependency work before taking any snapshot.
            // The owner sorts by status, X, Z and retains terminal failures.
            world.level.tick_generation(usize::MAX);
            for &pos in &self.matrix {
                let mut row = json!({
                    "seed": self.seed, "x": pos.x(), "z": pos.z(), "stage": stage.serialization_name()
                });
                let target = if stage == ChunkStatus::Full {
                    ChunkStatus::Spawn
                } else {
                    stage
                };
                match world.owner().readiness(pos, target) {
                    GenerationReadiness::Ready if stage == ChunkStatus::Full => {
                        match world.activate_and_save(pos, worker, payloads) {
                            Ok(fields) => row["fields"] = fields,
                            Err(error) => row["error"] = refusal(pos, stage, error.to_string()),
                        }
                    }
                    GenerationReadiness::Ready => {
                        let state = world.owner().state(pos).ok_or("missing canonical proto")?;
                        if state.status() != stage || state.pos() != pos {
                            return Err(format!(
                                "{pos} expected {stage:?}, got {:?}",
                                state.status()
                            )
                            .into());
                        }
                        row["fields"] = checkpoint::fields(state)?;
                    }
                    GenerationReadiness::Failed { pos, status, error } => {
                        row["error"] = refusal(pos, status, error.to_string());
                    }
                    GenerationReadiness::Pending => {
                        return Err(format!("generation stalled at {target:?} for {pos}").into());
                    }
                }
                if row.get("error").is_some() {
                    refusals += 1;
                }
                writeln!(rows, "{row}")?;
            }
            rows.flush()?;
        }
        Ok(refusals)
    }
}

fn refusal(pos: ChunkPos, stage: ChunkStatus, message: String) -> Value {
    json!({"x": pos.x(), "z": pos.z(), "stage": stage.serialization_name(), "message": message})
}

struct World {
    level: ServerLevel,
    generator: Arc<OverworldGenerator>,
    carts: Arc<StructureMinecartFactory>,
    creatures: Arc<WorldGenerationCreatureFactory>,
    limits: EntitySaveLimits,
}

impl World {
    fn owner(&self) -> &GeneratedChunkOwner {
        self.level.generated_chunk_owner().expect("generated level")
    }

    fn open(seed: i64, root: &Path, storage: Arc<LevelStorageAccess>) -> Result<Self> {
        let generator = Arc::new(OverworldGenerator::new(seed));
        let config = ServerLevelConfig {
            seed,
            is_flat: false,
            sea_level: generator.generator().get_sea_level(),
            height: generator.generator().get_gen_depth(),
            min_y: generator.generator().get_min_y(),
            view_distance: 2,
            simulation_distance: 2,
            missing_chunk_policy: MissingChunkPolicy::RequireLoaded,
            ..ServerLevelConfig::default()
        };
        let dimension = config.dimension.identifier().clone();
        let dimension_path = storage.dimension_path(&config.dimension);
        let mut level =
            ServerLevel::new_generated_with_storage(config, Arc::clone(&generator), storage)?;
        let uuid = level.world_uuid().ok_or("missing world UUID")?;
        let boot = PendingBootSettings::fresh(WorldDataConfiguration::default_config()).finalize(
            &mut PinnedBuiltinPackAuthority::for_world_root(root)?,
            true,
            false,
        )?;
        let features = boot.enabled_features().clone();
        level.install_boot_settings(boot);
        let environment =
            GenerationEnvironment::load(&dimension_path, &dimension, &features, level.game_time())?;
        level
            .install_generation_environment(environment)
            .map_err(|err| err.error)?;

        let ids = EntityIdAllocator::new();
        level.bind_entity_occupancy(ids.occupancy());
        let settings = WorldRuntimeSettings::from_yaml("", "", "", "world")?;
        let limits = EntitySaveLimits::from_entries(settings.entity_save_limits.clone())?;
        level.install_runtime_settings(generator.registry_access().clone(), settings)?;
        level.open_poi_storage(true)?;
        level.open_entity_storage(true, limits.clone())?;

        let construction = EntityConstructionRuntime::new(ids.sequence());
        let cart_ids = ids.occupancy();
        let carts = Arc::new(StructureMinecartFactory::new(
            construction.clone(),
            uuid,
            features.clone(),
            Arc::new(move |id| cart_ids.contains(id)),
        ));
        let creature_ids = ids.occupancy();
        let creatures = Arc::new(WorldGenerationCreatureFactory::new(
            construction,
            uuid,
            features,
            generator.registry_access(),
            Arc::new(move |id| creature_ids.contains(id)),
        ));
        level
            .install_generation_creature_factory(creatures.clone())
            .map_err(|_| "creature factory installation failed")?;

        // Like the Paper probe there are no structure listeners in this world.
        let events = Arc::new(NativeStructureEventRegistry::new(
            std::thread::current().id(),
            Arc::new(TracingStructureEventDiagnostics),
        ));
        events.finish_loading();
        let world = StructureWorldIdentity::new(seed, dimension);
        let starts = StructureGenerationRuntime::new(
            Arc::clone(&generator),
            world.clone(),
            PaperStructureSeeds::default(),
            StructureSpawnAuthority::registered_native(Arc::clone(&events)),
        )?;
        let placement = StructurePlacementRuntime::new(
            Arc::clone(&generator),
            world,
            StructureGenerateAuthority::registered_native(events),
            carts.clone(),
        )?;
        let owner = level
            .generated_chunk_owner_mut()
            .ok_or("missing generation owner")?;
        owner
            .install_structure_runtime(starts)
            .map_err(|_| "structure generation installation failed")?;
        owner
            .install_structure_placement(Arc::new(placement))
            .map_err(|_| "structure placement installation failed")?;
        Ok(Self {
            level,
            generator,
            carts,
            creatures,
            limits,
        })
    }
}
