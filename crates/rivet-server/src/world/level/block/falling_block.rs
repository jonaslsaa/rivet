//! `net.minecraft.world.level.block.FallingBlock` (Paper 0a993450).
use crate::{
    server::level::{
        ServerLevel,
        entity_tracking::TrackingAuthority,
        native_world_services::{NativeWorldEffects, NativeWorldServices},
        server_level::LiveEntityError,
    },
    world::entity::item::falling_block_entity::FallingBlockEntity,
};
use rivet_registry::{block_state::BlockState, core::BlockPos};

pub(crate) fn tick(
    state: BlockState,
    level: &mut ServerLevel,
    pos: BlockPos,
    services: &mut NativeWorldServices<impl NativeWorldEffects>,
    tracking: &mut dyn TrackingAuthority,
) -> Result<(), LiveEntityError> {
    if is_free(level.block_state_live(pos.below())?) && pos.get_y() >= level.get_min_y() {
        FallingBlockEntity::fall(level, pos, state, services, tracking)?;
    }
    Ok(())
}

/// SandBlock and ColoredFallingBlock inherit both the scheduled tick and
/// Fallable's empty hooks. BrushableBlock, concrete powder, dragon eggs and
/// anvils have distinct behavior.
pub fn inherits_falling_tick(state: BlockState) -> bool {
    matches!(
        state.block().name(),
        "minecraft:sand" | "minecraft:red_sand" | "minecraft:gravel"
    )
}

/// FallingBlock.isFree uses BlockBehaviour's liquid property. In particular
/// the presence of a nonempty FluidState in a waterlogged solid isn't enough.
pub fn is_free(state: BlockState) -> bool {
    state.is_air()
        || state.is_in_tag("minecraft:fire")
        || matches!(state.block().name(), "minecraft:water" | "minecraft:lava" | "minecraft:bubble_column")
        || state.can_be_replaced()
}
