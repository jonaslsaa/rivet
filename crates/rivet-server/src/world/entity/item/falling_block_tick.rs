//! FallingBlockEntity.fall and tick for blocks inheriting Fallable's
//! empty damage/landing hooks. Live world effects use the registered ID.
use super::FallingBlockEntity;
use crate::{
    server::level::{
        ServerLevel, entity_tracking::TrackingAuthority,
        native_world_services::{NativeWorldEffects, NativeWorldServices},
        server_level::{LiveBlockMutationError, LiveBlockMutationServices, LiveEntityError},
        world_events::WorldEventData,
    },
    world::{entity::{entity::block_speed_factor, loaded_entity::NativeLoadedEntity}, level::block::falling_block},
};
use rivet_registry::{
    block_state::BlockState, block_state_properties::BlockStateProperties as P,
    block_state_property::PropertyValue, core::BlockPos,
};
use rivet_world::fluid::{FluidKind, FluidState};

type Result<T> = std::result::Result<T, LiveEntityError>;
const UPDATE_ALL: u32 = 3;
const UPDATE_LIMIT: i32 = 512;

impl FallingBlockEntity {
    pub(crate) fn fall(
        level: &mut ServerLevel,
        pos: BlockPos,
        state: BlockState,
        services: &mut NativeWorldServices<impl NativeWorldEffects>,
        tracking: &mut dyn TrackingAuthority,
    ) -> Result<()> {
        services.check_block_place_thread()?;
        let mut value = level.create_falling_block()?;
        value.initialize_fall(pos, state.try_set_value(P::WATERLOGGED, false).expect("boolean property"));
        let to = FluidState::from_block(state)?.legacy_block();
        let event = WorldEventData::EntityChangeBlock { entity: value.entity.uuid, position: pos, to };
        if services.dispatch(level, event)?.is_cancelled() {
            return Ok(());
        }
        level.set_block_live(pos, to, UPDATE_ALL, UPDATE_LIMIT, services)?;
        level.add_fresh_entity(NativeLoadedEntity::FallingBlock(Box::new(value)), services, tracking)?;
        Ok(())
    }

    pub(crate) fn tick(
        level: &mut ServerLevel,
        id: i32,
        services: &mut NativeWorldServices<impl NativeWorldEffects>,
        tracking: &mut dyn TrackingAuthority,
    ) -> Result<()> {
        let value = level.falling_block_mut(id)?;
        if value.block_state.is_air() {
            return level.discard_entity(id, tracking);
        }
        value.time = value.time.wrapping_add(1);
        let gravity = if value.no_gravity { 0.0 } else { 0.04 };
        value.entity.apply_gravity(gravity);
        let entity = &level.falling_block(id)?.entity;
        let movement = entity.collide_no_step(level)?;
        let reset = entity.fall_reset_hit(level, movement)?;
        level.falling_block_mut(id)?.entity.move_self(movement, reset);
        level.on_entity_move(id, tracking)?;

        let value = level.falling_block(id)?;
        let entity = &value.entity;
        let at = entity.pos;
        let pos = entity.block_pos;
        let state = level.block_state_live(pos)?;
        let below = level.block_state_live(BlockPos::containing(at.x, at.y - f64::from(0.2_f32), at.z))?;
        if entity.on_ground && entity.fall_distance > 0. && value.hurt_entities {
            return Err(LiveEntityError::Unavailable("FallingBlockEntity.causeFallDamage with HurtEntities".into()));
        }
        let speed = block_speed_factor(level, at, state)?;
        level.falling_block_mut(id)?.entity.finish_movement(movement, below, gravity, speed);
        Self::apply_effects_from_blocks(level, id)?;

        let value = level.falling_block(id)?;
        let height = level.runtime_settings().ok_or(LiveBlockMutationError::MissingSettings)?.falling_block_height_nerf;
        if height.is_some_and(|limit| at.y > f64::from(limit)) {
            return Self::expire(level, id, tracking);
        }
        if !value.entity.on_ground {
            let outside = pos.get_y() <= level.get_min_y() || pos.get_y() > level.get_max_y();
            if value.auto_expire && (value.time > 600 || (value.time > 100 && outside)) {
                return Self::expire(level, id, tracking);
            }
        } else {
            let entity = &mut level.falling_block_mut(id)?.entity;
            entity.delta_movement = entity.delta_movement.multiply_xyz(0.7, -0.5, 0.7);
            if state.block().name() != "minecraft:moving_piston"
                && Self::land(level, id, pos, state, services, tracking)?
            {
                return Ok(());
            }
        }
        let entity = &mut level.falling_block_mut(id)?.entity;
        entity.delta_movement = entity.delta_movement.scale(f64::from(0.98_f32));
        Ok(())
    }

    fn apply_effects_from_blocks(level: &mut ServerLevel, id: i32) -> Result<()> {
        use rivet_util::mth::floor_d;
        let bounds = level.falling_block(id)?.entity.bounding_box.deflate(1.0e-5);
        let mut extinguish = false;
        let mut lava = false;
        for y in floor_d(bounds.min_y)..=floor_d(bounds.max_y) {
            for z in floor_d(bounds.min_z)..=floor_d(bounds.max_z) {
                for x in floor_d(bounds.min_x)..=floor_d(bounds.max_x) {
                    let pos = BlockPos::new(x, y, z);
                    let state = level.block_state_live(pos)?;
                    match state.block().name() {
                        "minecraft:nether_portal" | "minecraft:end_portal" | "minecraft:end_gateway"
                        | "minecraft:fire" | "minecraft:soul_fire" | "minecraft:cobweb"
                        | "minecraft:powder_snow" | "minecraft:bubble_column" => {
                            return Err(LiveEntityError::Unavailable(format!("{} entityInside at {pos:?}", state.block().name())));
                        }
                        _ => {}
                    }
                    let fluid = FluidState::from_block(state)?;
                    if fluid.is_empty() {
                        continue;
                    }
                    if bounds.min_y >= f64::from(y) + f64::from(fluid.own_height())
                        && FluidState::from_block(level.block_state_live(pos.above())?)?.kind() != fluid.kind() {
                        continue;
                    }
                    match fluid.kind() {
                        Some(FluidKind::Water) => extinguish = true,
                        Some(FluidKind::Lava) => lava = true,
                        None => {}
                    }
                }
            }
        }
        let entity = &mut level.falling_block_mut(id)?.entity;
        let previous_fire = entity.remaining_fire_ticks;
        if lava {
            entity.ignite_for_ticks(15 * 20);
        }
        if extinguish {
            entity.clear_fire();
        }
        if !entity.is_on_fire() && entity.remaining_fire_ticks <= previous_fire {
            entity.remaining_fire_ticks = 0;
        }
        Ok(())
    }

    fn should_drop(&self, level: &ServerLevel) -> Result<bool> {
        Ok(self.drop_item && level.generation_environment()
            .ok_or_else(|| LiveEntityError::Unavailable("ENTITY_DROPS game rule owner".into()))?.entity_drops())
    }

    fn expire(level: &mut ServerLevel, id: i32, tracking: &mut dyn TrackingAuthority) -> Result<()> {
        let value = level.falling_block(id)?;
        if value.should_drop(level)? {
            return Err(value.item_drop_unavailable());
        }
        level.discard_entity(id, tracking)
    }

    fn item_drop_unavailable(&self) -> LiveEntityError {
        LiveEntityError::Unavailable(format!("Entity.spawnAtLocation needs a native ItemEntity for {} at {:?}",
            self.block_state.block().name(), self.entity.pos))
    }

    /// True means the entity was discarded. A failed setBlock with drops
    /// disabled continues to the drag calculation, per FallingBlockEntity.
    fn land(
        level: &mut ServerLevel,
        id: i32,
        pos: BlockPos,
        current: BlockState,
        services: &mut NativeWorldServices<impl NativeWorldEffects>,
        tracking: &mut dyn TrackingAuthority,
    ) -> Result<bool> {
        let value = level.falling_block(id)?;
        if value.cancel_drop {
            level.discard_entity(id, tracking)?;
            return Ok(true);
        }
        // DirectionalPlaceContext(DOWN, EMPTY, UP). SnowLayerBlock overrides
        // BlockBehaviour's replaceable flag for an empty hand.
        let may_replace = match current.block().name() {
            "minecraft:snow" => current.get_value(P::LAYERS) == Some(PropertyValue::Int(1)),
            _ => current.can_be_replaced(),
        };
        // SandBlock / ColoredFallingBlock inherit canSurvive = true.
        let would_continue = falling_block::is_free(level.block_state_live(pos.below())?);
        let drop_item = value.should_drop(level)?;
        if may_replace && !would_continue {
            let to = value.block_state;
            let event = WorldEventData::EntityChangeBlock { entity: value.entity.uuid, position: pos, to };
            if services.dispatch(level, event)?.is_cancelled() {
                level.discard_entity(id, tracking)?;
                return Ok(true);
            }
            if level.set_block_live(pos, to, UPDATE_ALL, UPDATE_LIMIT, services)? {
                level.send_landing_block_update(id, pos, tracking)?;
                level.discard_entity(id, tracking)?;
                // Fallable.onLand is empty. None of the admitted states
                // carry a block entity, so the TileEntityData guard is false.
                return Ok(true);
            }
            if !drop_item {
                return Ok(false);
            }
        }
        let drop = drop_item.then(|| level.falling_block(id).map(Self::item_drop_unavailable)).transpose()?;
        level.discard_entity(id, tracking)?;
        if let Some(unavailable) = drop {
            return Err(unavailable);
        }
        Ok(true)
    }
}
