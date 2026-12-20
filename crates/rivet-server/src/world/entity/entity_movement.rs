//! Entity.move(MoverType.SELF), for non-living, zero-step-height entities.
//! Position is committed through the lookup before subsequent level effects.
use super::{AABB, BlockPos, Entity, Vec3, mth};
use crate::{
    server::level::{ServerLevel, server_level::LiveEntityError},
    spottedleaf::moonrise::patches::collisions::collision_util::{
        cut_downwards, cut_upwards, get_collisions_for_blocks_or_world_border,
        perform_collisions,
    },
};
use rivet_registry::block_state::BlockState;
use rivet_world::fluid::{FluidKind, FluidState};

impl<R> Entity<R> {
    pub(crate) fn apply_gravity(&mut self, gravity: f64) {
        if gravity != 0.0 {
            self.delta_movement = self.delta_movement.add_xyz(0., -gravity, 0.);
        }
    }

    /// Paper's non-cart context. The currently admitted creatures, chest
    /// minecarts and falling blocks all inherit canBeCollidedWith = false.
    pub(crate) fn collide_no_step(&self, level: &ServerLevel) -> Result<Vec3, LiveEntityError> {
        let delta = self.delta_movement;
        let bounds = self.bounding_box;
        let area = if delta.x == 0.0 && delta.z == 0.0 {
            if delta.y == 0.0 {
                return Ok(delta);
            }
            if delta.y < 0.0 {
                cut_downwards(&bounds, delta.y)
            } else {
                cut_upwards(&bounds, delta.y)
            }
        } else {
            bounds.expand_towards(&delta)
        };
        let mut voxels = Vec::new();
        let mut boxes = Vec::new();
        get_collisions_for_blocks_or_world_border(level, self.pos, &area, &mut voxels, &mut boxes)?;
        Ok(perform_collisions(delta, bounds, &voxels, &boxes))
    }

    /// ClipContext.Block.FALLDAMAGE_RESETTING / Fluid.WATER. Only hit vs
    /// miss is observed. Bound the scan by the source's eight-block ray.
    pub(crate) fn fall_reset_hit(&self, level: &ServerLevel, movement: Vec3) -> Result<bool, LiveEntityError> {
        if self.fall_distance == 0.0 || movement.length_sqr() < 1.0 {
            return Ok(false);
        }
        let from = self.pos;
        let to = from.add(&movement.normalize().scale(movement.length().min(8.0)));
        let inside = from.add(&to.subtract(&from).scale(0.001));
        let area = AABB::new(from.x, from.y, from.z, to.x, to.y, to.z);
        for y in mth::floor_d(area.min_y)..=mth::floor_d(area.max_y) {
            for z in mth::floor_d(area.min_z)..=mth::floor_d(area.max_z) {
                for x in mth::floor_d(area.min_x)..=mth::floor_d(area.max_x) {
                    let pos = BlockPos::new(x, y, z);
                    let state = level.block_state_live(pos)?;
                    let mut target = AABB::from_block_pos(&pos);
                    if !state.is_in_tag("minecraft:fall_damage_resetting") {
                        let fluid = FluidState::from_block(state)?;
                        if fluid.kind() != Some(FluidKind::Water) {
                            continue;
                        }
                        if FluidState::from_block(level.block_state_live(pos.above())?)?.kind() != Some(FluidKind::Water) {
                            target = target.set_max_y(f64::from(y) + f64::from(fluid.own_height()));
                        }
                    }
                    if target.contains(&inside) || target.clip(&from, &to).is_some() {
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }

    pub(crate) fn move_self(&mut self, movement: Vec3, reset: bool) {
        let distance = movement.length_sqr();
        let delta = self.delta_movement;
        if distance > 1.0E-7 || delta.length_sqr() - distance < 1.0E-7 {
            if reset {
                self.fall_distance = 0.;
            }
            let at = self.pos.add(&movement);
            self.set_pos(at.x, at.y, at.z);
        }
        self.on_ground = delta.y != movement.y && delta.y < 0.0;
        if !self.in_water && movement.y < 0.0 {
            // Entity.checkFallDamage narrows the increment, not the sum.
            self.fall_distance -= f64::from(movement.y as f32);
        }
    }

    /// Entity.restituteMovementAfterCollisions. Beds and slime are the two
    /// nonzero block restitution values in Blocks; non-living uses 0.8F.
    pub(crate) fn finish_movement(&mut self, movement: Vec3, effect: BlockState, gravity: f64, speed: f32) {
        let delta = self.delta_movement;
        if self.on_ground {
            self.fall_distance = 0.0;
        }
        let mut after = delta;
        if !mth::equal_d(delta.x, movement.x) {
            after.x = -delta.x * 0.;
        }
        if !mth::equal_d(delta.z, movement.z) {
            after.z = -delta.z * 0.;
        }
        if delta.y != movement.y {
            let bounce = if !self.on_ground || -delta.y < gravity || self.is_shift_key_down()
                || effect.is_in_tag("minecraft:suppresses_bounce") {
                0.0
            } else if effect.block().name() == "minecraft:slime_block" {
                1.0
            } else if effect.is_in_tag("minecraft:beds") {
                0.75
            } else {
                0.0
            };
            let restitution = f64::from(bounce * 0.8_f32);
            let (compensation, drag) = if restitution > 0.0 {
                let portion = movement.y / delta.y;
                (portion * gravity, 1.0 + portion * (f64::from(0.98_f32) - 1.0))
            } else {
                (0.0, 1.0)
            };
            after.y = (compensation - delta.y) * drag * restitution;
        }
        self.delta_movement = after.multiply_xyz(f64::from(speed), 1., f64::from(speed));
    }
}

pub(crate) fn block_speed_factor(level: &ServerLevel, pos: Vec3, state: BlockState) -> Result<f32, LiveEntityError> {
    fn speed(state: BlockState) -> f32 {
        match state.block().name() {
            "minecraft:soul_sand" | "minecraft:honey_block" => 0.4,
            _ => 1.0,
        }
    }
    let here = speed(state);
    if here != 1.0 || matches!(state.block().name(), "minecraft:water" | "minecraft:bubble_column") {
        return Ok(here);
    }
    let below = BlockPos::containing(pos.x, pos.y - f64::from(0.500001_f32), pos.z);
    Ok(speed(level.block_state_live(below)?))
}
