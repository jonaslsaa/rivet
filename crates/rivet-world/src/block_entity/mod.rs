//! Chunk-owned native block entities. Pending serialized tags remain a
//! separate lazy-load authority. These values implement persistence and
//! identity/state transitions and inventories. Server ticking lives on the level.
pub mod beehive_data;
pub mod creaking_heart_data;
pub mod processing;
pub mod spawner_data;

use beehive_data::BeehiveData;
pub use creaking_heart_data::HeartData;
use processing::{AbstractFurnaceBlockEntity, BrewingStandBlockEntity, ChestBlockEntity, FurnaceKind, HopperBlockEntity};
use rivet_nbt::{compound_tag::CompoundTag, tag::Tag};
use rivet_registry::{Identifier, block_state::BlockState, block_state_properties::BlockStateProperties as Properties, core::{BlockPos, Direction}};
use spawner_data::SpawnerData;
use std::sync::{Arc, Weak};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NativeBlockEntityError {
    #[error("native block entity capability unavailable: {0}")]
    Unsupported(String),
}

fn hopper_facing(state: BlockState) -> Direction {
    let facing = state.get_value(Properties::FACING_HOPPER);
    Direction::VALUES.into_iter().find(|direction| facing == Some((*direction).into()))
        .expect("HopperBlock.FACING")
}

fn load_container(state: BlockState, input: &CompoundTag) -> Result<NativeBlockEntityData, NativeBlockEntityError> {
    validate_components(input)?;
    let data = match state.block().name() {
        "minecraft:chest" => {
            let mut chest = ChestBlockEntity::new();
            chest.load_additional(input);
            NativeBlockEntityData::Chest(Box::new(chest))
        }
        "minecraft:brewing_stand" => {
            let mut stand = BrewingStandBlockEntity::new();
            stand.load_additional(input);
            NativeBlockEntityData::BrewingStand(Box::new(stand))
        }
        "minecraft:hopper" => {
            let mut hopper = HopperBlockEntity::new(hopper_facing(state));
            hopper.enabled = state.get_value(Properties::ENABLED) == Some(true.into());
            hopper.load_additional(input);
            NativeBlockEntityData::Hopper(Box::new(hopper))
        }
        name => {
            let kind = match name {
                "minecraft:furnace" => FurnaceKind::Furnace,
                "minecraft:blast_furnace" => FurnaceKind::BlastFurnace,
                "minecraft:smoker" => FurnaceKind::Smoker,
                _ => return Err(NativeBlockEntityError::Unsupported(format!("factory for {name}"))),
            };
            let mut furnace = AbstractFurnaceBlockEntity::new(kind);
            furnace.load_additional(input);
            NativeBlockEntityData::Furnace(Box::new(furnace))
        }
    };
    Ok(data)
}

#[derive(Debug, Clone, PartialEq)]
pub enum NativeBlockEntityData {
    Chest(Box<ChestBlockEntity>),
    Furnace(Box<AbstractFurnaceBlockEntity>),
    BrewingStand(Box<BrewingStandBlockEntity>),
    Hopper(Box<HopperBlockEntity>),
    Spawner(SpawnerData),
    Beehive(BeehiveData),
    CreakingHeart(HeartData),
}

#[derive(Debug, Clone)]
pub struct NativeBlockEntity {
    position: BlockPos,
    state: BlockState,
    data: NativeBlockEntityData,
    removed: bool,
    identity: Arc<()>,
    level_associated: bool,
}
impl PartialEq for NativeBlockEntity {
    fn eq(&self, other: &Self) -> bool {
        self.position == other.position
            && self.state == other.state
            && self.data == other.data
            && self.removed == other.removed
    }
}
impl NativeBlockEntity {
    pub fn fresh(position: BlockPos, state: BlockState) -> Result<Self, NativeBlockEntityError> {
        let empty = CompoundTag::new();
        let data = match state.block().name() {
            "minecraft:spawner" => NativeBlockEntityData::Spawner(SpawnerData::fresh()),
            "minecraft:beehive" | "minecraft:bee_nest" => {
                NativeBlockEntityData::Beehive(BeehiveData::load(&empty))
            }
            "minecraft:creaking_heart" => {
                NativeBlockEntityData::CreakingHeart(HeartData::load(&empty)?)
            }
            _ => load_container(state, &empty)?,
        };
        Ok(Self {
            position,
            state,
            data,
            removed: false,
            identity: Arc::new(()),
            level_associated: false,
        })
    }
    /// loadStatic resolves the entity id independently, then validates its
    /// allowed block state. Unknown/mismatched types return no live entity.
    pub fn load(
        position: BlockPos,
        state: BlockState,
        input: &CompoundTag,
    ) -> Result<Option<Self>, NativeBlockEntityError> {
        let Some(id) = input
            .get_string("id")
            .and_then(|id| Identifier::try_parse_result(id).ok().flatten())
        else {
            return Ok(None);
        };
        if !rivet_registry::generated::registries::BLOCK_ENTITY_TYPE_BY_NAME
            .contains_key(id.to_string().as_str())
        {
            return Ok(None);
        }
        let data = match id.to_string().as_str() {
            name @ ("minecraft:chest" | "minecraft:furnace" | "minecraft:blast_furnace"
            | "minecraft:smoker" | "minecraft:brewing_stand" | "minecraft:hopper") => {
                if state.block().name() != name {
                    return Ok(None);
                }
                load_container(state, input)?
            }
            "minecraft:mob_spawner" if state.block().name() == "minecraft:spawner" => {
                NativeBlockEntityData::Spawner(SpawnerData::load(position, input)?)
            }
            "minecraft:beehive"
                if matches!(
                    state.block().name(),
                    "minecraft:beehive" | "minecraft:bee_nest"
                ) =>
            {
                let mut common = CompoundTag::new();
                common_data(&mut common, input)?;
                NativeBlockEntityData::Beehive(BeehiveData::load(input))
            }
            "minecraft:creaking_heart" if state.block().name() == "minecraft:creaking_heart" => {
                NativeBlockEntityData::CreakingHeart(HeartData::load(input)?)
            }
            "minecraft:mob_spawner"
            | "minecraft:beehive"
            | "minecraft:creaking_heart" => return Ok(None),
            other => {
                return Err(NativeBlockEntityError::Unsupported(format!(
                    "loadStatic for {other}"
                )));
            }
        };
        Ok(Some(Self {
            position,
            state,
            data,
            removed: false,
            identity: Arc::new(()),
            level_associated: false,
        }))
    }
    /// Stable identity for a borrowed live ticker, not a second payload owner.
    /// Payload equality and persistent NBT deliberately exclude this identity.
    pub fn ticker_identity(&self) -> Weak<()> {
        Arc::downgrade(&self.identity)
    }
    pub fn has_level(&self) -> bool {
        self.level_associated
    }
    pub fn associate_level(&mut self) {
        self.level_associated = true;
    }
    pub fn position(&self) -> BlockPos {
        self.position
    }
    pub fn state(&self) -> BlockState {
        self.state
    }
    pub fn data(&self) -> &NativeBlockEntityData {
        &self.data
    }
    pub fn data_mut(&mut self) -> &mut NativeBlockEntityData {
        &mut self.data
    }
    pub fn is_removed(&self) -> bool {
        self.removed
    }
    pub fn set_removed(&mut self) {
        self.removed = true;
    }
    pub fn clear_removed(&mut self) {
        self.removed = false;
    }
    pub fn set_block_state(&mut self, state: BlockState) -> bool {
        if !self.is_valid_block_state(state) {
            return false;
        }
        if let NativeBlockEntityData::Hopper(hopper) = &mut self.data {
            hopper.facing = hopper_facing(state);
            hopper.enabled = state.get_value(Properties::ENABLED) == Some(true.into());
        }
        self.state = state;
        true
    }
    pub fn is_valid_block_state(&self, state: BlockState) -> bool {
        match &self.data {
            NativeBlockEntityData::Chest(_) | NativeBlockEntityData::Furnace(_)
            | NativeBlockEntityData::BrewingStand(_) | NativeBlockEntityData::Hopper(_) => {
                state.block() == self.state.block()
            }
            NativeBlockEntityData::Spawner(_) => state.block().name() == "minecraft:spawner",
            NativeBlockEntityData::Beehive(_) => matches!(
                state.block().name(),
                "minecraft:beehive" | "minecraft:bee_nest"
            ),
            NativeBlockEntityData::CreakingHeart(_) => {
                state.block().name() == "minecraft:creaking_heart"
            }
        }
    }
    pub fn save_with_full_metadata(&self) -> CompoundTag {
        let mut tag = match &self.data {
            NativeBlockEntityData::Spawner(data) => return data.save(self.position),
            NativeBlockEntityData::Beehive(data) => return data.save_with_full_metadata(&self.position),
            NativeBlockEntityData::CreakingHeart(data) => return data.save(self.position),
            _ => base_tag(self.position, self.state.block().name()),
        };
        match &self.data {
            NativeBlockEntityData::Chest(data) => data.save_additional(&mut tag),
            NativeBlockEntityData::Furnace(data) => data.save_additional(&mut tag),
            NativeBlockEntityData::BrewingStand(data) => data.save_additional(&mut tag),
            NativeBlockEntityData::Hopper(data) => data.save_additional(&mut tag),
            _ => unreachable!("non-container block entity saved above"),
        }
        tag
    }
}

pub(crate) fn base_tag(pos: BlockPos, id: &str) -> CompoundTag {
    let mut tag = CompoundTag::new();
    tag.put_string("id", id);
    tag.put_int("x", pos.get_x());
    tag.put_int("y", pos.get_y());
    tag.put_int("z", pos.get_z());
    tag.put("components".into(), Tag::Compound(CompoundTag::new()));
    tag
}
fn validate_components(input: &CompoundTag) -> Result<(), NativeBlockEntityError> {
    if input
        .get_compound("components")
        .is_some_and(|v| !v.tags.is_empty())
    {
        return Err(NativeBlockEntityError::Unsupported(
            "nonempty DataComponentMap codec".into(),
        ));
    }
    Ok(())
}

pub(crate) fn common_data(
    target: &mut CompoundTag,
    input: &CompoundTag,
) -> Result<(), NativeBlockEntityError> {
    validate_components(input)?;
    if let Some(values) = input
        .get_compound("PublicBukkitValues")
        .filter(|v| !v.tags.is_empty())
    {
        target.put("PublicBukkitValues".into(), Tag::Compound(values.clone()));
    }
    Ok(())
}
