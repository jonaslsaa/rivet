//! `net.minecraft.server.level` — the server world layer (issue #156, minimal).
//!
//! This module ports the M1 superflat world foundation: the deterministic
//! single-superflat-dimension `ServerLevel` owning a `ChunkMap` with exactly
//! the spawn chunk loaded, plus the `ChunkTrackingView` square the future
//! Moonrise direct-send (#100) and place-player (#101) use. Ownership follows
//! OWNERSHIP §Ownership tree: `Server` → `Vec<Level>`; the `ServerLevel` lives
//! on the tick thread and owns the `ChunkMap` by value (no `Arc<RwLock>`).
//!
//! The manifest split (#227) maps these classes to `rivet-server` units:
//! `ServerLevel`/`ServerPlayer` → `mc.server.level` residual, `ChunkMap` →
//! `mc.server.level.pipeline.chunkmap`, `ChunkTrackingView` →
//! `mc.server.level.pipeline.view`. The full pipeline units land on main later;
//! this slice is the smallest end-to-end world object #100/#101 build on.

mod aquatic_survival;
mod block_shape_update;
pub mod chunk_level;
pub mod chunk_map;
pub mod chunk_result;
pub mod chunk_storage_worker;
pub mod chunk_tracking_view;
#[cfg(unix)]
pub mod directory_lock;
pub mod entity_construction;
pub mod entity_id_allocator;
pub mod entity_lookup;
pub mod entity_post_load;
#[cfg(unix)]
pub mod entity_region_storage;
pub mod entity_save_limits;
pub mod entity_tracker;
pub mod entity_tracking;
pub mod fluid_runtime;
pub mod full_chunk_status;
pub mod generated_boot;
pub mod generated_chunk_owner;
pub mod generated_world;
pub mod generation_creature_runtime;
pub mod generation_environment;
mod holder_readiness;
pub mod initial_spawn;
pub mod level_block_entity_runtime;
pub mod level_chunk;
pub mod level_clock_runtime;
pub mod level_ctx;
pub mod level_debug_synchronizers;
#[cfg(unix)]
pub mod level_storage_access;
pub mod native_world_services;
pub mod player_chunk_loader;
pub mod poi_chunk;
pub mod poi_manager;
#[cfg(unix)]
pub mod poi_storage;
pub mod region_backed;
pub mod server_level;
pub mod server_player_game_mode;
pub mod structure_entity_loading;
pub mod structure_generate_events;
pub mod structure_generation;
pub mod structure_manager;
pub mod structure_placement;
pub mod structure_placement_adapter;
mod structure_snapshot_blocks;
pub mod structure_snapshot_data;
pub mod structure_spawn_events;
pub mod structure_transformer;
pub mod world_clocks;
pub mod world_events;
pub mod world_gen_region;
pub mod world_identity;
pub mod world_runtime_settings;

#[cfg(test)]
mod region_survival_fixture;
#[cfg(test)]
pub(crate) mod test_support;
#[cfg(test)]
mod tree_placement_fixture;

pub use chunk_level::{
    BLOCK_TICKING_LEVEL, ENTITY_TICKING_LEVEL, FULL_CHUNK_LEVEL, MAX_LEVEL,
    RADIUS_AROUND_FULL_CHUNK, by_full_status, by_status, full_status, generation_status,
    get_status_around_full_chunk, get_status_around_full_chunk_with_default, is_block_ticking,
    is_entity_ticking, is_loaded,
};
pub use chunk_map::{ChunkMap, MAX_VIEW_DISTANCE, MIN_VIEW_DISTANCE};
pub use chunk_result::ChunkResult;
pub use chunk_tracking_view::ChunkTrackingView;
pub use entity_id_allocator::EntityIdAllocator;
pub use full_chunk_status::FullChunkStatus;
pub use generated_world::{
    GeneratedChunkError, GenerationChunkHolder, OverworldGenerator, SpawnRegionError,
    SpawnRegionProtos,
};
pub use level_chunk::{BiomeId, LevelChunk, LevelChunkSaveError, StateId};
pub use player_chunk_loader::{
    PlayPacket, PlayerChunkLoader, encode_play_frame, get_client_view_distance,
    get_load_view_distance, get_send_view_distance, get_tick_distance,
};
pub use region_backed::{
    RegionBackedBootError, RegionChunkSource, RegionLevelPreparation, RegionWorldLayout,
};
pub use server_level::{
    MissingChunkPolicy, NormalSaveError, NormalSaveResult, ServerLevel, ServerLevelConfig,
    overworld_dimension,
};
pub use world_gen_region::{GenerationChunkHolderView, UnavailableChunkDiagnostic, WorldGenRegion};
