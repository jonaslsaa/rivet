//! ServerLevel.addFreshEntity, tickNonPassenger and entity section callbacks.
//! The canonical native value remains in the lookup across world calls.
use super::{LevelEntityError, LiveBlockMutationError, ServerLevel};
use crate::{
    server::level::{
        entity_construction::EntityConstructionError,
        entity_lookup::{Admission, EntityLookupError, Visibility},
        entity_tracking::TrackingAuthority,
        native_world_services::{NativeWorldEffects, NativeWorldServices},
        world_events::WorldEventData,
    },
    spottedleaf::moonrise::patches::collisions::collision_util::CollisionError,
    world::entity::{item::falling_block_entity::FallingBlockEntity, loaded_entity::NativeLoadedEntity},
};
use rivet_registry::{block_state::BlockState, core::{BlockPos, ChunkPos}};
use rivet_world::{block::blocks::Blocks, fluid::FluidError};

#[derive(Debug, thiserror::Error)]
pub enum LiveEntityError {
    #[error(transparent)]
    Level(#[from] LevelEntityError),
    #[error(transparent)]
    Identity(#[from] EntityConstructionError),
    #[error(transparent)]
    Lookup(#[from] EntityLookupError),
    #[error(transparent)]
    Mutation(#[from] LiveBlockMutationError),
    #[error(transparent)]
    Fluid(#[from] FluidError),
    #[error(transparent)]
    Collision(#[from] CollisionError),
    #[error("native entity {0} is unavailable during its tick")]
    Missing(i32),
    #[error("unported live entity operation: {0}")]
    Unavailable(String),
}

type Result<T> = std::result::Result<T, LiveEntityError>;

impl ServerLevel {
    pub(crate) fn block_state_live(&self, pos: BlockPos) -> Result<BlockState> {
        let key = ChunkPos::containing(&pos);
        if pos.get_y() < self.get_min_y() || pos.get_y() > self.get_max_y() || !key.is_valid() {
            return Ok(Blocks::VOID_AIR.default_block_state());
        }
        let chunk = self.chunk_map.get_chunk(key).ok_or(LiveBlockMutationError::MissingChunk(key))?;
        Ok(BlockState::new(chunk.get_block_state(pos.get_x(), pos.get_y(), pos.get_z())))
    }

    pub(crate) fn create_falling_block(&self) -> Result<FallingBlockEntity> {
        let owner = self.entity_lookup.as_ref().ok_or(LevelEntityError::MissingOwner)?;
        let construction = self.entity_construction.as_ref().ok_or(LevelEntityError::MissingOwner)?;
        let world = self.world_uuid.ok_or(LevelEntityError::MissingWorldIdentity)?;
        self.entity_tracking.as_ref().ok_or(LevelEntityError::TrackingNotInstalled)?;
        Ok(construction.create_falling_block(world, |id| owner.has_entity(id))?)
    }

    pub(crate) fn add_fresh_entity(
        &mut self,
        mut entity: NativeLoadedEntity,
        services: &mut NativeWorldServices<impl NativeWorldEffects>,
        authority: &mut dyn TrackingAuthority,
    ) -> Result<bool> {
        if entity.is_removed() {
            return Ok(false);
        }
        let at = entity.position();
        let event = WorldEventData::EntitySpawn {
            entity: entity.uuid(), entity_type: entity.encode_id(), position: at,
        };
        if services.dispatch(self, event)?.is_cancelled() {
            entity.discard();
            return Ok(false);
        }
        let chunk = ChunkPos::containing(&BlockPos::containing(at.x, at.y, at.z));
        let status = self.chunk_map.get_chunk(chunk).and_then(|c| c.get_full_status());
        let tracker = self.entity_tracking.as_mut().ok_or(LevelEntityError::TrackingNotInstalled)?;
        let owner = self.entity_lookup.as_mut().ok_or(LevelEntityError::MissingOwner)?;
        let result = owner.add_entity_with_initial_status(entity, false, status, &mut tracker.lifecycle(authority))?;
        Ok(matches!(result, Admission::Added(_)))
    }

    pub(crate) fn on_entity_move(&mut self, id: i32, authority: &mut dyn TrackingAuthority) -> Result<()> {
        let tracker = self.entity_tracking.as_mut().ok_or(LevelEntityError::TrackingNotInstalled)?;
        let owner = self.entity_lookup.as_mut().ok_or(LevelEntityError::MissingOwner)?;
        let at = owner.get_raw(id).ok_or(LiveEntityError::Missing(id))?.position();
        let chunk = ChunkPos::containing(&BlockPos::containing(at.x, at.y, at.z));
        let status = self.chunk_map.get_chunk(chunk).and_then(|c| c.get_full_status());
        Ok(owner.on_move(id, status, &mut tracker.lifecycle(authority))?)
    }

    pub(crate) fn falling_block(&self, id: i32) -> Result<&FallingBlockEntity> {
        match self.entity_lookup.as_ref().and_then(|owner| owner.get_raw(id)) {
            Some(NativeLoadedEntity::FallingBlock(value)) => Ok(value),
            _ => Err(LiveEntityError::Missing(id)),
        }
    }

    pub(crate) fn falling_block_mut(&mut self, id: i32) -> Result<&mut FallingBlockEntity> {
        self.entity_lookup.as_mut().and_then(|owner| owner.falling_block_mut(id))
            .ok_or(LiveEntityError::Missing(id))
    }

    pub(crate) fn send_landing_block_update(&self, id: i32, pos: BlockPos, authority: &mut dyn TrackingAuthority) -> Result<()> {
        let tracker = self.entity_tracking.as_ref().ok_or(LevelEntityError::TrackingNotInstalled)?;
        let entity = self.entity_lookup.as_ref().and_then(|owner| owner.get_raw(id)).ok_or(LiveEntityError::Missing(id))?;
        Ok(tracker.send_block_update(entity, pos, self.block_state_live(pos)?, authority)?)
    }

    pub(crate) fn discard_entity(&mut self, id: i32, authority: &mut dyn TrackingAuthority) -> Result<()> {
        let tracker = self.entity_tracking.as_mut().ok_or(LevelEntityError::TrackingNotInstalled)?;
        let owner = self.entity_lookup.as_mut().ok_or(LevelEntityError::MissingOwner)?;
        let before = owner.interrupted_removals().len();
        match owner.remove_with_authority(id, true, &mut tracker.lifecycle(authority), |e| {
            e.discard();
            Ok(())
        }) {
            Ok(Some(_)) => Ok(()),
            Ok(None) => Err(LiveEntityError::Missing(id)),
            Err(failure) => {
                owner.retain_interrupted_removals(before, failure.entity.into_iter().map(|value| *value));
                Err(failure.error.into())
            }
        }
    }

    /// Paper's entity tick list is insertion ordered. The iterator excludes
    /// later additions and skips removals during iteration.
    pub fn tick_native_entities_live(
        &mut self,
        services: &mut NativeWorldServices<impl NativeWorldEffects>,
        authority: &mut dyn TrackingAuthority,
    ) -> Result<()> {
        let ticking = self.entity_tracking.as_ref().ok_or(LevelEntityError::TrackingNotInstalled)?.ticking().to_vec();
        for id in ticking {
            let lookup = self.entity_lookup.as_mut().ok_or(LevelEntityError::MissingOwner)?;
            if lookup.visibility(id) != Some(Visibility::Ticking) {
                continue;
            }
            let value = lookup.ticking_entity_mut(id).ok_or(LiveEntityError::Missing(id))?;
            if value.is_removed() {
                continue;
            }
            match value {
                NativeLoadedEntity::FallingBlock(fall) => {
                    let entity = &mut fall.entity;
                    entity.set_old_pos_and_rot();
                    entity.tick_count = entity.tick_count.wrapping_add(1);
                    entity.total_entity_age = entity.total_entity_age.wrapping_add(1);
                    FallingBlockEntity::tick(self, id, services, authority)?;
                }
                other => return Err(LiveEntityError::Unavailable(format!("{} tick", other.encode_id()))),
            }
        }
        Ok(())
    }
}
