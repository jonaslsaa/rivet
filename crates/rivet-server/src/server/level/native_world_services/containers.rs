//! Container block entities are owned by the level's chunks. Finish each
//! borrow before entering Level.setBlock or running neighboring callbacks.
use super::{BeResult, BlockEntityTickerError, LiveBlockEffect, LiveBlockMutationServices, NativeWorldEffects, NativeWorldServices, ServerLevel};
use rivet_registry::{
    block_state::BlockState,
    block_state_properties::BlockStateProperties as Properties,
    core::{BlockPos, ChunkPos},
};
use rivet_world::{
    block_entity::{NativeBlockEntity, NativeBlockEntityData, processing::FuelValues},
    crafting::RecipeManager,
    effect::PotionBrewing,
};
use std::sync::LazyLock;

// Immutable default server data from Paper's built-in data pack.
static RECIPES: LazyLock<RecipeManager> = LazyLock::new(RecipeManager::vanilla_furnace_recipes);
static FUELS: LazyLock<FuelValues> = LazyLock::new(FuelValues::vanilla_burn_times);
static BREWING: LazyLock<PotionBrewing> = LazyLock::new(PotionBrewing::vanilla);
const UPDATE_CLIENTS: u32 = 2;
const UPDATE_ALL: u32 = 1 | UPDATE_CLIENTS;
const UPDATE_LIMIT: i32 = 512;
const SOUND_BREWING_STAND_BREW: i32 = 1035;

fn unavailable(error: impl std::fmt::Display) -> BlockEntityTickerError {
    BlockEntityTickerError::Unavailable(error.to_string())
}

fn entity_mut(level: &mut ServerLevel, pos: BlockPos) -> BeResult<&mut NativeBlockEntity> {
    level.chunk_map_mut().get_chunk_mut(ChunkPos::containing(&pos))
        .and_then(|chunk| chunk.generation_base_mut().get_block_entity_mut(&pos))
        .ok_or_else(|| unavailable(format!("missing live container at {pos:?}")))
}

impl<E: NativeWorldEffects> NativeWorldServices<E> {
    /// BlockEntity.setChanged(Level, BlockPos, BlockState).
    fn container_changed(&mut self, level: &mut ServerLevel, pos: BlockPos, state: BlockState) -> BeResult<()> {
        if let Some(chunk) = level.chunk_map_mut().get_chunk_mut(ChunkPos::containing(&pos)) {
            chunk.mark_unsaved();
        }
        if !state.is_air() {
            self.block_effect(level, LiveBlockEffect::OutputSignal { pos, state }).map_err(unavailable)?;
        }
        Ok(())
    }

    pub(super) fn tick_furnace(&mut self, level: &mut ServerLevel, pos: BlockPos) -> BeResult<()> {
        let entity = entity_mut(level, pos)?;
        let mut state = entity.state();
        let NativeBlockEntityData::Furnace(furnace) = entity.data_mut() else {
            return Err(unavailable(format!("expected furnace at {pos:?}")));
        };
        let result = furnace.server_tick(&RECIPES, &FUELS);
        if result.lit_changed {
            state = state.set_value(Properties::LIT, result.is_lit).map_err(unavailable)?;
            level.set_block_live(pos, state, UPDATE_ALL, UPDATE_LIMIT, self).map_err(unavailable)?;
        }
        if result.dirty {
            self.container_changed(level, pos, state)?;
        }
        Ok(())
    }

    pub(super) fn tick_brewing_stand(&mut self, level: &mut ServerLevel, pos: BlockPos) -> BeResult<()> {
        let entity = entity_mut(level, pos)?;
        let mut state = entity.state();
        let NativeBlockEntityData::BrewingStand(stand) = entity.data_mut() else {
            return Err(unavailable(format!("expected brewing stand at {pos:?}")));
        };
        let start = stand.base.changed_count();
        let result = stand.server_tick(&BREWING);
        let changes = stand.base.changed_count().wrapping_sub(start);
        for stack in result.dropped_remainders {
            self.effects.drop_container_item(level, pos, stack)?;
        }
        if result.brewed {
            self.effects.local_level_event(level, SOUND_BREWING_STAND_BREW, pos, 0)?;
        }
        for _ in 0..changes {
            self.container_changed(level, pos, state)?;
        }
        if result.bottle_bits_changed {
            let bottles = [Properties::HAS_BOTTLE_0, Properties::HAS_BOTTLE_1, Properties::HAS_BOTTLE_2];
            for (property, present) in bottles.into_iter().zip(result.bottle_bits) {
                state = state.set_value(property, present).map_err(unavailable)?;
            }
            level.set_block_live(pos, state, UPDATE_CLIENTS, UPDATE_LIMIT, self).map_err(unavailable)?;
        }
        Ok(())
    }
}
