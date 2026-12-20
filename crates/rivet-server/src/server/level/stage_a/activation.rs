//! The offline server has no network players, debug subscribers, inventory
//! viewers or plugin listeners. It still uses the level's entity tracker and
//! block entity registration. Anything requiring a player or tick body fails.
use super::super::{
    ChunkMap, ServerLevel,
    chunk_storage_worker::ChunkStorageWorker,
    entity_lookup::EntityLookupError,
    entity_post_load::{DetachedAnimalRemoval, EntityPostLoadContext},
    entity_tracking::{TrackingAuthority, TrackingPacket, TrackingPlayer, TrackingWorldEvent},
    level_block_entity_runtime::{
        BlockEntityTickerError, LevelBlockEntityRuntime, NativeTickerKind,
    },
    server_level::{BlockEntityWorldServices, FullActivationContext, NormalSaveResult},
    world_identity,
};
use super::{Result, World};
use rivet_nbt::nbt_io;
use rivet_registry::core::{BlockPos, ChunkPos};
use rivet_util::{DataOutputStream, mth::Uuid, random::ThreadUnsafeRandom};
use rivet_world::{chunk::status::ChunkStatus, entity::loaded_entity::NativeLoadedEntity};
use serde_json::{Value, json};
use std::path::Path;

impl World {
    pub(super) fn activate_and_save(
        &mut self,
        pos: ChunkPos,
        worker: &ChunkStorageWorker,
        payloads: &Path,
    ) -> Result<Value> {
        let mut context = FullActivationContext {
            entities: EntityPostLoadContext {
                cart_factory: self.carts.as_ref(),
                creature_factory: self.creatures.as_ref(),
                registries: self.generator.registry_access(),
                settings: self
                    .level
                    .runtime_settings()
                    .ok_or("missing world settings")?
                    .duplicate_uuid,
                save_limits: &self.limits,
                removal: &mut DetachedAnimalRemoval,
            },
            players: &|_| None,
            secure_uuid: &mut world_identity::random_uuid,
            tracking: &mut OfflineTracking,
            block_entities: &mut GenerationServices,
        };
        // activate_generated_chunk owns POI preparation, SPAWN promotion
        // and the entire ChunkFullTask lifecycle through readiness publication.
        self.level.activate_generated_chunk(pos, &mut context)?;
        let chunk = self
            .level
            .chunk_map()
            .get_chunk(pos)
            .ok_or("missing runtime chunk")?;
        if !self.owner().is_activated(pos) || chunk.get_persisted_status() != ChunkStatus::Full {
            return Err("FULL activation did not publish readiness".into());
        }
        let fields = json!({"min_y": chunk.get_min_y(), "height": chunk.get_height()});
        save(&mut self.level, pos, worker, payloads)?;
        Ok(fields)
    }
}

fn save(
    level: &mut ServerLevel,
    pos: ChunkPos,
    worker: &ChunkStorageWorker,
    payloads: &Path,
) -> Result<()> {
    if !matches!(level.save_chunk(pos, worker)?, NormalSaveResult::Enqueued) {
        return Err("FULL save skipped a clean chunk in a fresh world".into());
    }
    // Reads can otherwise see the worker's pending map instead of disk.
    worker.flush()?;
    let tag = worker.read(pos)?.ok_or("missing saved FULL region entry")?;
    if tag.get_string("Status").map(String::as_str) != Some(ChunkStatus::Full.serialization_name())
        || tag.get_int("xPos") != Some(pos.x())
        || tag.get_int("zPos") != Some(pos.z())
    {
        return Err("unexpected FULL status or coordinates in saved region".into());
    }
    let region = payloads.join(format!("{}.{}", pos.get_region_x(), pos.get_region_z()));
    std::fs::create_dir_all(&region)?;
    let mut output = tempfile::NamedTempFile::new_in(&region)?;
    nbt_io::write(&tag, &mut DataOutputStream::new(output.as_file_mut()))?;
    output.persist(region.join(format!("{}.{}.nbt", pos.x(), pos.z())))?;
    Ok(())
}

struct OfflineTracking;

fn no_player() -> EntityLookupError {
    EntityLookupError::LifecycleUnavailable("Stage A has no connected players".into())
}

impl TrackingAuthority for OfflineTracking {
    fn external_uuid_in_use(&self, _: &Uuid) -> bool {
        false
    }

    fn players(
        &mut self,
        _: &NativeLoadedEntity,
    ) -> std::result::Result<Vec<TrackingPlayer>, EntityLookupError> {
        Ok(Vec::new())
    }

    fn observer_order(
        &mut self,
        _: &NativeLoadedEntity,
        players: &[i32],
    ) -> std::result::Result<Vec<i32>, EntityLookupError> {
        if !players.is_empty() {
            return Err(no_player());
        }
        Ok(Vec::new())
    }

    fn event(
        &mut self,
        event: TrackingWorldEvent,
        _: &NativeLoadedEntity,
        player: Option<i32>,
    ) -> std::result::Result<bool, EntityLookupError> {
        if player.is_some()
            || matches!(
                event,
                TrackingWorldEvent::TrackPlayer | TrackingWorldEvent::UntrackPlayer
            )
        {
            return Err(no_player());
        }
        Ok(true)
    }

    fn send_bundle(
        &mut self,
        _: i32,
        _: &[TrackingPacket],
    ) -> std::result::Result<(), EntityLookupError> {
        Err(no_player())
    }

    fn send(&mut self, _: i32, _: &TrackingPacket) -> std::result::Result<(), EntityLookupError> {
        Err(no_player())
    }

    fn debug_tracking(
        &mut self,
        _: &NativeLoadedEntity,
        player: Option<i32>,
        _: bool,
    ) -> std::result::Result<(), EntityLookupError> {
        if player.is_some() {
            return Err(no_player());
        }
        Ok(())
    }

    fn close_inventory_viewers(
        &mut self,
        _: &NativeLoadedEntity,
    ) -> std::result::Result<(), EntityLookupError> {
        Ok(())
    }
}

struct GenerationServices;

type TickResult = std::result::Result<(), BlockEntityTickerError>;

impl BlockEntityWorldServices for GenerationServices {
    fn on_block_entity_added(&mut self, _: BlockPos) -> TickResult {
        // Optional observer after the canonical ServerLevel hook.
        Ok(())
    }

    fn require_ticker_body(&self, kind: NativeTickerKind) -> TickResult {
        Err(BlockEntityTickerError::Unavailable(format!(
            "Stage A has no {kind:?} ticker body"
        )))
    }

    fn tick_body(
        &mut self,
        _: &mut LevelBlockEntityRuntime,
        _: &mut ChunkMap,
        _: &mut ThreadUnsafeRandom,
        _: BlockPos,
        kind: NativeTickerKind,
    ) -> TickResult {
        self.require_ticker_body(kind)
    }

    fn report_tick_exception(&mut self, _: BlockPos, message: &str) -> TickResult {
        Err(BlockEntityTickerError::Body(message.into()))
    }

    fn mid_tick_tasks(&mut self) -> TickResult {
        Err(BlockEntityTickerError::Unavailable(
            "Stage A has no block tick batch".into(),
        ))
    }
}
