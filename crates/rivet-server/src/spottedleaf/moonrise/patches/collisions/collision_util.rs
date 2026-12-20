//! Live members of ca.spottedleaf.moonrise.patches.collisions.CollisionUtil.
//! CHECK_BORDER without LOAD_CHUNKS or COLLIDE_WITH_UNLOADED_CHUNKS,
//! as used by Entity.collide. Step-up and experimental cart contexts differ.
use crate::server::level::ServerLevel;
use rivet_registry::{
    block_state::BlockState,
    core::{Axis, BlockPos, ChunkPos},
    world::phys::{AABB, Vec3},
};
use rivet_util::mth::floor_d;
use rivet_world::{
    level::{block_shape_context::collision_geometry, border::world_border},
    phys::shapes::voxel_shape::VoxelShape,
    spottedleaf::moonrise::patches::collisions::collision_util::{
        COLLISION_EPSILON as EPSILON, collide_x, collide_y, collide_z, collide_x_aabb, collide_y_aabb, collide_z_aabb,
        voxel_shape_intersect, voxel_shape_intersect_no_empty,
    },
};

#[derive(Debug, Clone, thiserror::Error)]
pub enum CollisionError {
    #[error("entity collision requires the world's active border")]
    MissingBorder,
    #[error("unavailable entity-context collision shape for {0} at {1:?}")]
    Context(&'static str, BlockPos),
}

pub fn cut_downwards(b: &AABB, dy: f64) -> AABB {
    AABB::new(b.min_x, b.min_y + dy, b.min_z, b.max_x, b.min_y, b.max_z)
}

pub fn cut_upwards(b: &AABB, dy: f64) -> AABB {
    AABB::new(b.min_x, b.max_y, b.min_z, b.max_x, b.max_y + dy, b.max_z)
}

fn is_colliding_with_border(border: &world_border::WorldBorder, b: &AABB) -> bool {
    border.get_min_x().floor() - b.min_x > EPSILON
        || border.get_max_x().ceil() - b.max_x < -EPSILON
        || border.get_min_z().floor() - b.min_z > EPSILON
        || border.get_max_z().ceil() - b.max_z < -EPSILON
}

pub fn get_collisions_for_blocks_or_world_border(
    level: &ServerLevel,
    position: Vec3,
    area: &AABB,
    voxels: &mut Vec<VoxelShape>,
    boxes: &mut Vec<AABB>,
) -> Result<(), CollisionError> {
    let border = level.generation_environment().ok_or(CollisionError::MissingBorder)?.world_border();
    if is_colliding_with_border(border, area)
        && border.is_inside_close_to_border(&world_border::Entity::new(position.x, position.y, position.z), area)
    {
        voxels.push(border.get_collision_shape());
    }
    let x0 = floor_d(area.min_x - EPSILON).wrapping_sub(1);
    let x1 = floor_d(area.max_x + EPSILON).wrapping_add(1);
    let y0 = floor_d(area.min_y - EPSILON).wrapping_sub(1).max(level.get_min_y() - 1);
    let y1 = floor_d(area.max_y + EPSILON).wrapping_add(1).min(level.get_max_y() + 1);
    let z0 = floor_d(area.min_z - EPSILON).wrapping_sub(1);
    let z1 = floor_d(area.max_z + EPSILON).wrapping_add(1);
    for cz in z0 >> 4..=z1 >> 4 {
        for cx in x0 >> 4..=x1 >> 4 {
            let Some(chunk) = level.chunk_map().get_chunk(ChunkPos::new(cx, cz)) else {
                continue;
            };
            for y in y0.max(level.get_min_y())..=y1.min(level.get_max_y()) {
                for z in z0.max(cz << 4)..=z1.min((cz << 4) | 15) {
                    for x in x0.max(cx << 4)..=x1.min((cx << 4) | 15) {
                        let state = BlockState::new(chunk.get_block_state(x, y, z));
                        if state.is_air() {
                            continue;
                        }
                        let edges = u8::from(x == x0 || x == x1) + u8::from(y == y0 || y == y1)
                            + u8::from(z == z0 || z == z1);
                        if edges == 3 || (edges == 2 && state.block().name() != "minecraft:moving_piston")
                            || (edges == 1 && !state.is_special_colliding()) {
                            continue;
                        }
                        let pos = BlockPos::new(x, y, z);
                        let geometry = collision_geometry(&state, &pos)
                            .ok_or(CollisionError::Context(state.block().name(), pos))?;
                        let shape = geometry.to_voxel_shape();
                        if let Some(single) = shape.moonrise_get_single_aabb_representation() {
                            let block = single.move_block_pos(&pos);
                            let full = single.min_x == 0.0 && single.min_y == 0.0 && single.min_z == 0.0
                                && single.max_x == 1.0 && single.max_y == 1.0 && single.max_z == 1.0;
                            if (full && area.intersects(&block)) || (!full && voxel_shape_intersect(area, &block)) {
                                boxes.push(block);
                            }
                        } else if !shape.is_empty() {
                            let shifted = shape.move_xyz(f64::from(x), f64::from(y), f64::from(z));
                            if voxel_shape_intersect_no_empty(&shifted, area) {
                                voxels.push(shifted);
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

/// Clip Y first, then the larger horizontal component. Each component
/// observes the prior clipped offset. Single AABBs precede voxel shapes.
pub fn perform_collisions(delta: Vec3, mut bounds: AABB, voxels: &[VoxelShape], boxes: &[AABB]) -> Vec3 {
    let clip = |axis: Axis, source: &AABB, mut distance: f64| {
        if distance == 0.0 {
            return distance;
        }
        for target in boxes {
            distance = match axis {
                Axis::X => collide_x_aabb(target, source, distance),
                Axis::Y => collide_y_aabb(target, source, distance),
                Axis::Z => collide_z_aabb(target, source, distance),
            };
        }
        for target in voxels {
            distance = match axis {
                Axis::X => collide_x(target, source, distance),
                Axis::Y => collide_y(target, source, distance),
                Axis::Z => collide_z(target, source, distance),
            };
        }
        distance
    };
    let y = clip(Axis::Y, &bounds, delta.y);
    bounds = bounds.move_xyz(0., y, 0.);
    let (x, z) = if delta.x.abs() < delta.z.abs() {
        let z = clip(Axis::Z, &bounds, delta.z);
        (clip(Axis::X, &bounds.move_xyz(0., 0., z), delta.x), z)
    } else {
        let x = clip(Axis::X, &bounds, delta.x);
        (x, clip(Axis::Z, &bounds.move_xyz(x, 0., 0.), delta.z))
    };
    Vec3::new(x, y, z)
}
