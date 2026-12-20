//! Context-aware support, collision, and occlusion queries for dynamic blocks.

use std::collections::HashMap;
use std::fmt;
use std::sync::{LazyLock, OnceLock};

use rivet_registry::block_state::BlockState;
use rivet_registry::block_state_properties::BlockStateProperties;
use rivet_registry::block_state_property::PropertyValue;
use rivet_registry::core::{BlockPos, Direction};
use rivet_registry::generated::block_behaviors::{
    STATIC_COLLISION_SHAPE_IDS, STATIC_COLLISION_SHAPES, StaticCollisionBox,
    static_collision_shape_of,
};
use rivet_registry::world::phys::AABB;

use crate::block::Block;
use crate::phys::shapes::{boolean_op::BooleanOp, shapes, voxel_shape::VoxelShape};

// The arena's fluid-service implementation imports this name. It is the
// canonical VoxelShape, including its identity and face caches.
pub use crate::phys::shapes::voxel_shape::VoxelShape as ShapeGeometry;

/// The three `net.minecraft.world.level.block.SupportType` predicates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SupportType {
    Full,
    Center,
    Rigid,
}

// SupportType.CENTER and RIGID compare the entire face against these shapes,
// regardless of the direction of the slice.
static CENTER_SUPPORT_SHAPE: LazyLock<VoxelShape> = LazyLock::new(|| Block::column(2.0, 0.0, 10.0));
static RIGID_SUPPORT_SHAPE: LazyLock<VoxelShape> = LazyLock::new(|| {
    shapes::join(
        &shapes::block(),
        &Block::column(12.0, 0.0, 16.0),
        BooleanOp::ONLY_FIRST,
    )
});

/// The three block-state shape queries have distinct answers, e.g. an open
/// shulker's thin support face, expanded collision box and empty occlusion.
#[derive(Clone, Debug)]
pub struct BlockShapes {
    pub support: VoxelShape,
    pub collision: VoxelShape,
    pub occlusion: VoxelShape,
}

impl BlockShapes {
    fn query(&self) -> ShapeQuery {
        ShapeQuery::from_geometries(&self.support, &self.collision, &self.occlusion)
    }
}

/// The six face predicates used by support, multiface attachment, and face
/// occlusion. Masks use `Direction::VALUES` order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShapeQuery {
    support_full: u8,
    support_center: u8,
    support_rigid: u8,
    collision_full: u8,
    collision_nonempty: u8,
    occlusion_full: u8,
}

impl ShapeQuery {
    pub const fn from_masks(
        support_full: u8,
        support_center: u8,
        support_rigid: u8,
        collision_full: u8,
        collision_nonempty: u8,
        occlusion_full: u8,
    ) -> Self {
        Self {
            support_full,
            support_center,
            support_rigid,
            collision_full,
            collision_nonempty,
            occlusion_full,
        }
    }

    pub fn from_geometries(
        support: &VoxelShape,
        collision: &VoxelShape,
        occlusion: &VoxelShape,
    ) -> Self {
        let mut query = Self::from_masks(0, 0, 0, 0, 0, 0);
        for direction in Direction::VALUES {
            let bit = Self::bit(direction);
            let support_face = support.get_face_shape(direction);
            if support_face.moonrise_is_full_block() {
                query.support_full |= bit;
            }
            if !shapes::join_is_not_empty(
                &support_face,
                &CENTER_SUPPORT_SHAPE,
                BooleanOp::ONLY_SECOND,
            ) {
                query.support_center |= bit;
            }
            if !shapes::join_is_not_empty(
                &support_face,
                &RIGID_SUPPORT_SHAPE,
                BooleanOp::ONLY_SECOND,
            ) {
                query.support_rigid |= bit;
            }
            let collision_face = collision.get_face_shape(direction);
            if collision_face.moonrise_is_full_block() {
                query.collision_full |= bit;
            }
            if !collision_face.is_empty() {
                query.collision_nonempty |= bit;
            }
            if occlusion.get_face_shape(direction).moonrise_is_full_block() {
                query.occlusion_full |= bit;
            }
        }
        query
    }

    pub fn from_static_state(state: BlockState) -> Self {
        let (_, collision_nonempty) = static_collision(state)
            .expect("static ShapeQuery requires generated non-dynamic collision geometry");
        Self::from_masks(
            state.face_sturdy_mask(),
            state.center_support_mask(),
            state.rigid_support_mask(),
            state.collision_face_mask(),
            *collision_nonempty,
            state.occlusion_face_mask(),
        )
    }

    fn bit(direction: Direction) -> u8 {
        1u8 << (direction.get_3d_data_value() as u32)
    }

    pub fn is_supporting(self, support_type: SupportType, direction: Direction) -> bool {
        let mask = match support_type {
            SupportType::Full => self.support_full,
            SupportType::Center => self.support_center,
            SupportType::Rigid => self.support_rigid,
        };
        mask & Self::bit(direction) != 0
    }

    pub fn is_collision_face_full(self, direction: Direction) -> bool {
        self.collision_full & Self::bit(direction) != 0
    }

    pub fn is_collision_face_empty(self, direction: Direction) -> bool {
        self.collision_nonempty & Self::bit(direction) == 0
    }

    pub fn is_occlusion_face_full(self, direction: Direction) -> bool {
        self.occlusion_full & Self::bit(direction) != 0
    }

    pub const fn support_full_mask(self) -> u8 {
        self.support_full
    }

    pub const fn support_center_mask(self) -> u8 {
        self.support_center
    }

    pub const fn support_rigid_mask(self) -> u8 {
        self.support_rigid
    }

    pub const fn collision_full_mask(self) -> u8 {
        self.collision_full
    }

    pub const fn occlusion_full_mask(self) -> u8 {
        self.occlusion_full
    }
}

/// Failure to answer a context-sensitive shape query.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShapeQueryError {
    DynamicShapeContextUnavailable,
    DynamicShapeContextMissing { pos: BlockPos },
    DynamicShapeContextStateMismatch,
    DynamicShapeUnsupported,
}

impl fmt::Display for ShapeQueryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DynamicShapeContextUnavailable => {
                write!(f, "dynamic block shape requires a live or detached context")
            }
            Self::DynamicShapeContextMissing { pos } => {
                write!(f, "dynamic block shape context has no entity at {pos:?}")
            }
            Self::DynamicShapeContextStateMismatch => {
                write!(
                    f,
                    "dynamic block shape context does not match the block state"
                )
            }
            Self::DynamicShapeUnsupported => {
                write!(
                    f,
                    "dynamic block shape family is not supported in this slice"
                )
            }
        }
    }
}

impl std::error::Error for ShapeQueryError {}

/// Context queried by `WorldGenLevel` for states whose Paper shape is dynamic.
pub trait BlockShapeContext {
    fn shapes(&self, state: &BlockState, pos: &BlockPos) -> Result<BlockShapes, ShapeQueryError>;

    fn shape_query(
        &self,
        state: &BlockState,
        pos: &BlockPos,
    ) -> Result<ShapeQuery, ShapeQueryError> {
        Ok(self.shapes(state, pos)?.query())
    }
}

/// Detached block-entity shape inputs for exact unit and oracle tests. This is
/// deliberately separate from the production region: #185/#341 own the typed
/// WorldGenRegion block-entity bridge.
#[derive(Clone, Debug, Default)]
pub struct DetachedShapeContext {
    entries: HashMap<BlockPos, DetachedShape>,
}

#[derive(Clone, Debug)]
enum DetachedShape {
    Shulker(ShulkerBoxShape),
    MovingPiston(MovingPistonShape),
}

/// Paper's shulker-box animation state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShulkerAnimationStatus {
    Closed,
    Opening,
    Opened,
    Closing,
}

/// Shulker box block-entity state needed by Paper's support and collision shape.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShulkerBoxShape {
    pub facing: Direction,
    pub progress: f32,
    pub animation_status: ShulkerAnimationStatus,
}

impl ShulkerBoxShape {
    pub const fn closed(facing: Direction) -> Self {
        Self {
            facing,
            progress: 0.0,
            animation_status: ShulkerAnimationStatus::Closed,
        }
    }

    pub const fn open(facing: Direction) -> Self {
        Self {
            facing,
            progress: 1.0,
            animation_status: ShulkerAnimationStatus::Opened,
        }
    }
}

/// Moving-piston block-entity state needed by Paper's delegated collision
/// shape. `moved_shape` is the already-resolved shape of the moved block;
/// source pistons instead translate `piston_head_shape`. A retracting source
/// piston also carries its stationary base/head geometry in
/// `piston_base_shape`.
#[derive(Clone, Debug)]
pub struct MovingPistonShape {
    pub moved_shape: VoxelShape,
    pub direction: Direction,
    pub extending: bool,
    pub is_source_piston: bool,
    pub progress: f32,
    pub piston_head_shape: VoxelShape,
    pub piston_base_shape: VoxelShape,
}

impl MovingPistonShape {
    pub fn new(
        moved_shape: VoxelShape,
        direction: Direction,
        extending: bool,
        progress: f32,
    ) -> Self {
        Self {
            moved_shape,
            direction,
            extending,
            is_source_piston: false,
            progress,
            piston_head_shape: shapes::empty(),
            piston_base_shape: shapes::empty(),
        }
    }
}

impl DetachedShapeContext {
    pub fn insert_shulker_box(&mut self, pos: BlockPos, shape: ShulkerBoxShape) {
        self.entries.insert(pos, DetachedShape::Shulker(shape));
    }

    pub fn insert_moving_piston(&mut self, pos: BlockPos, shape: MovingPistonShape) {
        self.entries.insert(pos, DetachedShape::MovingPiston(shape));
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

impl BlockShapeContext for DetachedShapeContext {
    fn shapes(&self, state: &BlockState, pos: &BlockPos) -> Result<BlockShapes, ShapeQueryError> {
        let entry = self
            .entries
            .get(pos)
            .ok_or(ShapeQueryError::DynamicShapeContextMissing { pos: *pos })?;
        if is_shulker_box(state) {
            let DetachedShape::Shulker(shape) = entry else {
                return Err(ShapeQueryError::DynamicShapeContextStateMismatch);
            };
            let state_facing = shulker_state_facing(*state)
                .ok_or(ShapeQueryError::DynamicShapeContextStateMismatch)?;
            if state_facing != shape.facing {
                return Err(ShapeQueryError::DynamicShapeContextStateMismatch);
            }
            return Ok(shulker_shapes(*shape));
        }
        if is_moving_piston(state) {
            let DetachedShape::MovingPiston(shape) = entry else {
                return Err(ShapeQueryError::DynamicShapeContextStateMismatch);
            };
            return Ok(moving_piston_shapes(shape));
        }
        Err(ShapeQueryError::DynamicShapeUnsupported)
    }
}

fn is_shulker_box(state: &BlockState) -> bool {
    state.is_in_tag("minecraft:shulker_boxes")
}

fn is_moving_piston(state: &BlockState) -> bool {
    state.block().name() == "minecraft:moving_piston"
}

/// ShulkerBoxBlock and MovingPistonBlock when the getter has no block
/// entity. A missing *context* or a mismatched entity is a separate error.
pub fn missing_block_entity_collision(state: &BlockState) -> Option<VoxelShape> {
    if is_shulker_box(state) {
        Some(shapes::block())
    } else if is_moving_piston(state) {
        Some(shapes::empty())
    } else {
        None
    }
}

pub(crate) fn dynamic_shape_fallback(state: &BlockState) -> Option<ShapeQuery> {
    let shape = missing_block_entity_collision(state)?;
    Some(ShapeQuery::from_geometries(
        &shape,
        &shape,
        &shapes::empty(),
    ))
}

/// Bamboo has a dynamic shape because of its position offset, but does not
/// consult block entities. Resolve it before requesting a live shape context.
pub fn position_shape(state: &BlockState, pos: &BlockPos) -> Option<ShapeQuery> {
    let shape = position_collision_geometry(state, pos)?;
    Some(ShapeQuery::from_geometries(
        &shape,
        &shape,
        &shapes::empty(),
    ))
}

fn static_box_shape(shape: &StaticCollisionBox) -> VoxelShape {
    // BlockBehaviourProbe records VoxelShape.toAabbs() in signed 1/32 units.
    let unit = |v: i8| f64::from(v) / 32.0;
    shapes::create_aabb(&AABB::new(
        unit(shape.min_x),
        unit(shape.min_y),
        unit(shape.min_z),
        unit(shape.max_x),
        unit(shape.max_y),
        unit(shape.max_z),
    ))
}

/// Share the reconstructed shape and its nonempty-face mask by the probe's
/// deduplicated shape ID. Dynamic states must never use their table slot.
fn static_collision(state: BlockState) -> Option<&'static (VoxelShape, u8)> {
    static CACHE: LazyLock<Vec<OnceLock<(VoxelShape, u8)>>> = LazyLock::new(|| {
        STATIC_COLLISION_SHAPES
            .iter()
            .map(|_| OnceLock::new())
            .collect()
    });

    let boxes = static_collision_shape_of(state.id())?;
    let id = STATIC_COLLISION_SHAPE_IDS[usize::from(state.id().0)];
    Some(CACHE[usize::from(id)].get_or_init(|| {
        let shape = match boxes {
            [] => shapes::empty(),
            [single] => static_box_shape(single),
            [first, rest @ ..] => shapes::or_many(
                &static_box_shape(first),
                &rest.iter().map(static_box_shape).collect::<Vec<_>>(),
            ),
        };
        let mut nonempty = 0;
        for direction in Direction::VALUES {
            if !shape.get_face_shape(direction).is_empty() {
                nonempty |= ShapeQuery::bit(direction);
            }
        }
        (shape, nonempty)
    }))
}

/// Static empty-context collision shapes and position-dependent bamboo.
/// Other dynamic families require the caller's actual collision context.
pub fn collision_geometry(state: &BlockState, pos: &BlockPos) -> Option<VoxelShape> {
    if let Some((shape, _)) = static_collision(*state) {
        return Some(shape.clone());
    }
    position_collision_geometry(state, pos)
}

/// BlockBehaviour.OffsetType.XZ divides in float before widening to double.
pub fn horizontal_offset(pos: &BlockPos, max_horizontal_offset: f64) -> (f64, f64) {
    let seed = rivet_util::mth::get_seed(pos.get_x(), 0, pos.get_z());
    let offset = |bits: i64| {
        ((f64::from((bits & 15) as f32 / 15.0) - 0.5) * 0.5)
            .clamp(-max_horizontal_offset, max_horizontal_offset)
    };
    (offset(seed), offset(seed >> 8))
}

fn position_collision_geometry(state: &BlockState, pos: &BlockPos) -> Option<VoxelShape> {
    if state.block().name() != "minecraft:bamboo" {
        return None;
    }
    static SHAPE_COLLISION: LazyLock<VoxelShape> = LazyLock::new(|| Block::column(3.0, 0.0, 16.0));
    let (dx, dz) = horizontal_offset(pos, 0.25);
    Some(SHAPE_COLLISION.move_xyz(dx, 0.0, dz))
}

fn shulker_state_facing(state: BlockState) -> Option<Direction> {
    let PropertyValue::Enum(name) = state.get_value(BlockStateProperties::FACING)? else {
        return None;
    };
    Direction::VALUES
        .into_iter()
        .find(|direction| direction.get_serialized_name() == name)
}

fn shulker_shapes(shape: ShulkerBoxShape) -> BlockShapes {
    let support = if shape.animation_status == ShulkerAnimationStatus::Closed {
        shapes::block()
    } else {
        thin_support(shape.facing.get_opposite())
    };
    BlockShapes {
        support,
        collision: shulker_collision_geometry(shape),
        occlusion: shapes::empty(),
    }
}

fn shulker_collision_geometry(shape: ShulkerBoxShape) -> VoxelShape {
    // ShulkerBoxBlockEntity.getBoundingBox calls Shulker.getProgressAabb
    // with size 1, progressFrom -1 and a bottom center of (0.5, 0, 0.5).
    let shift = f64::from(0.5 * shape.progress.clamp(0.0, 1.0));
    let bounds = AABB::new(-0.5, 0.0, -0.5, 0.5, 1.0, 0.5)
        .expand_towards_xyz(
            f64::from(shape.facing.step_x()) * shift,
            f64::from(shape.facing.step_y()) * shift,
            f64::from(shape.facing.step_z()) * shift,
        )
        .move_xyz(0.5, 0.0, 0.5);
    shapes::create_aabb(&bounds)
}

fn thin_support(face: Direction) -> VoxelShape {
    match face {
        Direction::Down => Block::box_(0.0, 0.0, 0.0, 16.0, 1.0, 16.0),
        Direction::Up => Block::box_(0.0, 15.0, 0.0, 16.0, 16.0, 16.0),
        Direction::North => Block::box_(0.0, 0.0, 0.0, 16.0, 16.0, 1.0),
        Direction::South => Block::box_(0.0, 0.0, 15.0, 16.0, 16.0, 16.0),
        Direction::West => Block::box_(0.0, 0.0, 0.0, 1.0, 16.0, 16.0),
        Direction::East => Block::box_(15.0, 0.0, 0.0, 16.0, 16.0, 16.0),
    }
}

fn moving_piston_shapes(entity: &MovingPistonShape) -> BlockShapes {
    let progress = entity.progress.clamp(0.0, 1.0);
    let extended_progress = f64::from(if entity.extending {
        progress - 1.0
    } else {
        1.0 - progress
    });
    let translated_shape = if entity.is_source_piston {
        &entity.piston_head_shape
    } else {
        &entity.moved_shape
    };
    let stationary_shape = if entity.is_source_piston && !entity.extending {
        &entity.piston_base_shape
    } else {
        &shapes::empty()
    };
    let moved = translated_shape.move_xyz(
        f64::from(entity.direction.step_x()) * extended_progress,
        f64::from(entity.direction.step_y()) * extended_progress,
        f64::from(entity.direction.step_z()) * extended_progress,
    );
    let collision = shapes::or(stationary_shape, &moved);
    BlockShapes {
        support: collision.clone(),
        collision,
        occlusion: shapes::empty(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconstructed_collision_shapes_match_every_static_paper_state() {
        use rivet_registry::generated::block_states::{BLOCK_STATE_COUNT, StateId};

        let mut visited = vec![false; STATIC_COLLISION_SHAPES.len()];
        for id in 0..BLOCK_STATE_COUNT {
            let state = BlockState::new(StateId(id));
            if state.has_dynamic_shape() {
                assert!(static_collision(state).is_none(), "dynamic state {id}");
                continue;
            }
            let boxes = static_collision_shape_of(state.id()).expect("Paper collision table");
            let shape = collision_geometry(&state, &BlockPos::ZERO).expect("static shape");
            let actual = shape.to_aabbs();
            assert_eq!(actual.len(), boxes.len(), "state {id}");
            for (aabb, expected) in actual.iter().zip(boxes) {
                let coordinates = [
                    aabb.min_x, aabb.min_y, aabb.min_z, aabb.max_x, aabb.max_y, aabb.max_z,
                ];
                let paper = [
                    expected.min_x,
                    expected.min_y,
                    expected.min_z,
                    expected.max_x,
                    expected.max_y,
                    expected.max_z,
                ];
                assert_eq!(
                    coordinates.map(|v| v * 32.0),
                    paper.map(f64::from),
                    "state {id}"
                );
            }
            let mut full_faces = 0;
            for direction in Direction::VALUES {
                if shape.get_face_shape(direction).moonrise_is_full_block() {
                    full_faces |= ShapeQuery::bit(direction);
                }
            }
            assert_eq!(full_faces, state.collision_face_mask(), "state {id}");
            visited[usize::from(STATIC_COLLISION_SHAPE_IDS[usize::from(id)])] = true;
        }
        assert!(!visited.is_empty() && visited.iter().all(|&seen| seen));
    }

    #[test]
    fn support_types_match_paper_overlap_rules() {
        let full = shapes::block();
        let center = Block::box_(2.0, 0.0, 2.0, 14.0, 16.0, 14.0);
        let ring = shapes::or_many(
            &shapes::empty(),
            &[
                Block::box_(0.0, 0.0, 0.0, 2.0, 16.0, 16.0),
                Block::box_(14.0, 0.0, 0.0, 16.0, 16.0, 16.0),
                Block::box_(2.0, 0.0, 0.0, 14.0, 16.0, 2.0),
                Block::box_(2.0, 0.0, 14.0, 14.0, 16.0, 16.0),
            ],
        );
        let full_query = ShapeQuery::from_geometries(&full, &full, &full);
        assert!(full_query.is_supporting(SupportType::Full, Direction::Up));
        assert!(full_query.is_supporting(SupportType::Center, Direction::Up));
        assert!(full_query.is_supporting(SupportType::Rigid, Direction::Up));
        let center_query = ShapeQuery::from_geometries(&center, &center, &center);
        assert!(!center_query.is_supporting(SupportType::Full, Direction::Up));
        assert!(center_query.is_supporting(SupportType::Center, Direction::Up));
        assert!(!center_query.is_supporting(SupportType::Rigid, Direction::Up));
        let ring_query = ShapeQuery::from_geometries(&ring, &ring, &ring);
        assert!(!ring_query.is_supporting(SupportType::Full, Direction::Up));
        assert!(!ring_query.is_supporting(SupportType::Center, Direction::Up));
        assert!(ring_query.is_supporting(SupportType::Rigid, Direction::Up));
        assert!(!center_query.is_supporting(SupportType::Rigid, Direction::North));
        assert!(full_query.is_supporting(SupportType::Rigid, Direction::North));
    }

    #[test]
    fn nonempty_collision_faces_preserve_partial_and_dynamic_geometry() {
        let post = Block::box_(7.0, 0.0, 7.0, 9.0, 16.0, 9.0);
        let query = ShapeQuery::from_geometries(&post, &post, &shapes::empty());
        assert!(!query.is_collision_face_full(Direction::Up));
        assert!(!query.is_collision_face_empty(Direction::Up));
        assert!(query.is_collision_face_empty(Direction::North));

        let below_boundary = post.move_xyz(0.0, -0.01 / 16.0, 0.0);
        let query = ShapeQuery::from_geometries(&below_boundary, &below_boundary, &shapes::empty());
        assert!(query.is_collision_face_empty(Direction::Up));
        // Paper slices just inside the face (1 - COLLISION_EPSILON),
        // including a shape whose top is less than epsilon below 1.
        let almost_touching = post.move_xyz(0.0, -0.0000008 / 16.0, 0.0);
        let query =
            ShapeQuery::from_geometries(&almost_touching, &almost_touching, &shapes::empty());
        assert!(!query.is_collision_face_empty(Direction::Up));
    }

    #[test]
    fn static_nonempty_collision_faces_use_boxes_not_full_face_masks() {
        use rivet_registry::generated::blocks::BlockId;

        for (name, empty) in [
            ("minecraft:glass_pane", false),
            ("minecraft:oak_fence", false),
            ("minecraft:stone", false),
            ("minecraft:oak_slab", true),
            ("minecraft:water", true),
            ("minecraft:air", true),
        ] {
            let state = BlockState::of(BlockId::from_name(name).unwrap());
            assert_eq!(
                ShapeQuery::from_static_state(state).is_collision_face_empty(Direction::Up),
                empty,
                "{name}",
            );
        }
    }

    #[test]
    fn protruding_face_rectangles_are_not_clipped_into_full_faces() {
        let shape = shapes::or_many(
            &shapes::empty(),
            &[
                Block::box_(0.0, 0.0, 0.0, 16.0, 16.0, 16.0),
                Block::box_(0.0, 0.0, 16.0, 16.0, 16.0, 17.0),
            ],
        );
        let query = ShapeQuery::from_geometries(&shape, &shape, &shape);

        assert!(!query.is_supporting(SupportType::Full, Direction::Up));
        assert!(!query.is_collision_face_full(Direction::Up));
        assert!(!query.is_occlusion_face_full(Direction::Up));
    }

    #[test]
    fn center_support_matches_paper_two_wide_column() {
        let centered_column = Block::box_(7.0, 0.0, 7.0, 9.0, 16.0, 9.0);
        let query =
            ShapeQuery::from_geometries(&centered_column, &centered_column, &centered_column);

        assert!(!query.is_supporting(SupportType::Full, Direction::Up));
        assert!(query.is_supporting(SupportType::Center, Direction::Up));
        assert!(query.is_supporting(SupportType::Center, Direction::Down));

        let off_center = Block::box_(6.0, 0.0, 7.0, 8.0, 16.0, 9.0);
        let off_center_query = ShapeQuery::from_geometries(&off_center, &off_center, &off_center);
        assert!(!off_center_query.is_supporting(SupportType::Center, Direction::Up));

        let north_column = Block::box_(7.0, 0.0, 0.0, 9.0, 10.0, 2.0);
        let north_query = ShapeQuery::from_geometries(&north_column, &north_column, &north_column);
        assert!(north_query.is_supporting(SupportType::Center, Direction::North));

        let short_north_column = Block::box_(7.0, 0.0, 0.0, 9.0, 9.0, 2.0);
        let short_north_query = ShapeQuery::from_geometries(
            &short_north_column,
            &short_north_column,
            &short_north_column,
        );
        assert!(!short_north_query.is_supporting(SupportType::Center, Direction::North));
    }

    #[test]
    fn shulker_context_changes_open_collision_and_support() {
        let closed = shulker_shapes(ShulkerBoxShape::closed(Direction::Up)).query();
        let open = shulker_shapes(ShulkerBoxShape::open(Direction::Up)).query();
        assert!(closed.is_collision_face_full(Direction::Up));
        assert!(open.is_collision_face_full(Direction::Up));
        assert!(!open.is_supporting(SupportType::Full, Direction::Up));
        assert!(open.is_supporting(SupportType::Full, Direction::Down));
    }

    #[test]
    fn shulker_uses_animation_status_for_closed_support() {
        let opening = ShulkerBoxShape {
            facing: Direction::Up,
            progress: 0.0,
            animation_status: ShulkerAnimationStatus::Opening,
        };
        let closing = ShulkerBoxShape {
            facing: Direction::Up,
            progress: 0.0,
            animation_status: ShulkerAnimationStatus::Closing,
        };

        assert!(
            shulker_shapes(ShulkerBoxShape::closed(Direction::Up))
                .query()
                .is_supporting(SupportType::Full, Direction::Up)
        );
        assert!(
            !shulker_shapes(opening)
                .query()
                .is_supporting(SupportType::Full, Direction::Up)
        );
        assert!(
            !shulker_shapes(closing)
                .query()
                .is_supporting(SupportType::Full, Direction::Up)
        );
    }

    #[test]
    fn shulker_progress_moves_lid_by_half_a_block() {
        let shape = ShulkerBoxShape::open(Direction::Up);
        assert_eq!(
            shulker_collision_geometry(shape).to_aabbs().as_slice(),
            &[AABB::new(0.0, 0.0, 0.0, 1.0, 1.5, 1.0)]
        );
    }

    #[test]
    fn moving_piston_uses_dynamic_shape_context() {
        let pos = BlockPos::new(0, 0, 0);
        let state = BlockState::of(
            rivet_registry::generated::blocks::BlockId::from_name("minecraft:moving_piston")
                .unwrap(),
        )
        .set_value(BlockStateProperties::FACING, Direction::East)
        .unwrap();
        let shape = MovingPistonShape::new(shapes::block(), Direction::East, true, 0.5);
        let mut context = DetachedShapeContext::default();
        context.insert_moving_piston(pos, shape.clone());

        assert_eq!(
            context.shape_query(&state, &pos),
            Ok(moving_piston_shapes(&shape).query())
        );
    }

    #[test]
    fn all_shulker_variants_use_dynamic_shape_context() {
        let names = [
            "minecraft:shulker_box",
            "minecraft:white_shulker_box",
            "minecraft:orange_shulker_box",
            "minecraft:magenta_shulker_box",
            "minecraft:light_blue_shulker_box",
            "minecraft:yellow_shulker_box",
            "minecraft:lime_shulker_box",
            "minecraft:pink_shulker_box",
            "minecraft:gray_shulker_box",
            "minecraft:light_gray_shulker_box",
            "minecraft:cyan_shulker_box",
            "minecraft:purple_shulker_box",
            "minecraft:blue_shulker_box",
            "minecraft:brown_shulker_box",
            "minecraft:green_shulker_box",
            "minecraft:red_shulker_box",
            "minecraft:black_shulker_box",
        ];
        let pos = BlockPos::new(0, 0, 0);
        let mut context = DetachedShapeContext::default();
        context.insert_shulker_box(pos, ShulkerBoxShape::closed(Direction::Up));

        for name in names {
            let state = BlockState::of(
                rivet_registry::generated::blocks::BlockId::from_name(name).unwrap(),
            )
            .set_value(BlockStateProperties::FACING, Direction::Up)
            .unwrap();
            assert!(state.has_dynamic_shape(), "{name} must use dynamic queries");
            assert_eq!(
                context.shape_query(&state, &pos),
                Ok(shulker_shapes(ShulkerBoxShape::closed(Direction::Up)).query()),
                "{name}"
            );
        }
    }

    #[test]
    fn detached_shulker_rejects_context_facing_mismatch() {
        let pos = BlockPos::new(0, 0, 0);
        let state = BlockState::of(
            rivet_registry::generated::blocks::BlockId::from_name("minecraft:shulker_box").unwrap(),
        )
        .set_value(BlockStateProperties::FACING, Direction::Up)
        .unwrap();
        let mut context = DetachedShapeContext::default();
        context.insert_shulker_box(pos, ShulkerBoxShape::closed(Direction::North));

        assert_eq!(
            context.shape_query(&state, &pos),
            Err(ShapeQueryError::DynamicShapeContextStateMismatch)
        );
    }

    #[test]
    fn moving_piston_delegates_and_translates_moved_shape() {
        let entity = MovingPistonShape::new(shapes::block(), Direction::East, true, 0.5);
        let query = moving_piston_shapes(&entity).query();
        assert!(query.is_collision_face_full(Direction::West));
        assert!(!query.is_collision_face_full(Direction::East));
        assert!(!query.is_occlusion_face_full(Direction::East));
    }

    #[test]
    fn source_piston_translates_head_instead_of_moved_block() {
        let mut entity = MovingPistonShape::new(shapes::block(), Direction::East, true, 1.0);
        entity.is_source_piston = true;
        entity.piston_head_shape = Block::box_(0.0, 0.0, 0.0, 8.0, 16.0, 16.0);
        let query = moving_piston_shapes(&entity).query();
        assert!(query.is_collision_face_full(Direction::West));
        assert!(!query.is_collision_face_full(Direction::East));
    }

    #[test]
    fn retracting_source_piston_includes_stationary_base_shape() {
        let mut entity = MovingPistonShape::new(shapes::empty(), Direction::East, false, 0.5);
        entity.is_source_piston = true;
        entity.piston_base_shape = shapes::block();
        let query = moving_piston_shapes(&entity).query();
        assert!(query.is_collision_face_full(Direction::Down));
        assert!(query.is_collision_face_full(Direction::Up));
    }

    #[test]
    fn detached_fixtures_match_paper_probe_masks_and_states() {
        let shulker_state = BlockState::of(
            rivet_registry::generated::blocks::BlockId::from_name("minecraft:shulker_box").unwrap(),
        )
        .set_value(BlockStateProperties::FACING, Direction::Up)
        .unwrap();
        let moving_state = BlockState::of(
            rivet_registry::generated::blocks::BlockId::from_name("minecraft:moving_piston")
                .unwrap(),
        )
        .set_value(BlockStateProperties::FACING, Direction::East)
        .unwrap();
        let fixtures = [
            (
                "shulker_closed_up",
                shulker_state,
                shulker_shapes(ShulkerBoxShape::closed(Direction::Up)).query(),
            ),
            (
                "shulker_open_up",
                shulker_state,
                shulker_shapes(ShulkerBoxShape::open(Direction::Up)).query(),
            ),
            (
                "moving_piston_half_east",
                moving_state,
                moving_piston_shapes(&MovingPistonShape::new(
                    shapes::block(),
                    Direction::East,
                    true,
                    0.5,
                ))
                .query(),
            ),
            (
                "moving_piston_start_east",
                moving_state,
                moving_piston_shapes(&MovingPistonShape::new(
                    shapes::block(),
                    Direction::East,
                    true,
                    0.0,
                ))
                .query(),
            ),
        ];
        for (name, state, query) in fixtures {
            let fixture = rivet_registry::generated::block_behaviors::dynamic_shape_fixture(name)
                .expect("fixture emitted by the pinned Paper probe");
            assert!(fixture.dynamic);
            assert_eq!(fixture.block, state.block().name(), "{name}");
            assert_eq!(fixture.state_id, state.id(), "{name}");
            assert_eq!(query.support_full_mask(), fixture.support_full, "{name}");
            assert_eq!(
                query.support_center_mask(),
                fixture.support_center,
                "{name}"
            );
            assert_eq!(query.support_rigid_mask(), fixture.support_rigid, "{name}");
            assert_eq!(
                query.collision_full_mask(),
                fixture.collision_full,
                "{name}"
            );
            assert_eq!(
                query.occlusion_full_mask(),
                fixture.occlusion_full,
                "{name}"
            );
        }
    }
}
