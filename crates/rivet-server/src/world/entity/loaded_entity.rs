//! Real native loaded values retained by world registration. This is not a
//! tag-backed substitute for an entity and does not imply AI ticking support.
use super::{entity_record::EntityRemovalReason, item::falling_block_entity::FallingBlockEntity};
use rivet_nbt::compound_tag::CompoundTag;
use rivet_registry::world::phys::{AABB, Vec3};
use rivet_util::mth::Uuid;
use rivet_world::entity::{
    chest_minecart::NativeChestMinecart,
    farm_variants::FarmFamily,
    generation_creature::NativeGenerationCreature,
    tracking::{EntityTrackingSnapshot, NativeLifecycleState},
};

#[derive(Debug)]
pub enum NativeLoadedEntity {
    FallingBlock(Box<FallingBlockEntity>),
    ChestMinecart(NativeChestMinecart),
    Creature(NativeGenerationCreature),
}
impl NativeLoadedEntity {
    pub fn bounding_box(&self) -> AABB {
        let [x0, y0, z0, x1, y1, z1] = match self {
            Self::FallingBlock(e) => return e.entity.bounding_box,
            Self::ChestMinecart(e) => e.bounding_box(),
            Self::Creature(e) => e.bounding_box(),
        };
        AABB::new(x0, y0, z0, x1, y1, z1)
    }
    pub fn tracking_snapshot(&self) -> EntityTrackingSnapshot {
        match self {
            Self::FallingBlock(e) => e.tracking_snapshot(),
            Self::ChestMinecart(e) => e.tracking_snapshot(),
            Self::Creature(e) => e.tracking_snapshot(),
        }
    }
    pub fn lifecycle(&self) -> &NativeLifecycleState {
        match self {
            Self::FallingBlock(e) => &e.lifecycle,
            Self::ChestMinecart(e) => e.lifecycle(),
            Self::Creature(e) => e.entity().lifecycle(),
        }
    }
    pub fn mark_created(&mut self) {
        match self {
            Self::FallingBlock(e) => e.entity.set_old_pos_and_rot(),
            Self::ChestMinecart(e) => e.mark_created(),
            Self::Creature(e) => e.entity_mut().mark_created(),
        }
    }
    pub fn begin_tracking(&mut self) {
        match self {
            Self::FallingBlock(e) => {
                e.lifecycle.in_world = true;
                e.lifecycle.valid = true;
                e.entity.valid = true;
            }
            Self::ChestMinecart(e) => e.begin_tracking(),
            Self::Creature(e) => e.entity_mut().begin_tracking(),
        }
    }
    pub fn initialize_tracking_origin(&mut self) {
        match self {
            Self::FallingBlock(e) => e.initialize_tracking_origin(),
            Self::ChestMinecart(e) => e.initialize_tracking_origin(),
            Self::Creature(e) => e.entity_mut().initialize_tracking_origin(),
        }
    }
    pub fn mark_tracking_end(&mut self) {
        match self {
            Self::FallingBlock(e) => {
                e.lifecycle.valid = false;
                e.entity.valid = false;
            }
            Self::ChestMinecart(e) => e.mark_tracking_end(),
            Self::Creature(e) => e.entity_mut().mark_tracking_end(),
        }
    }
    pub fn encode_id(&self) -> &'static str {
        match self {
            Self::FallingBlock(_) => FallingBlockEntity::ID,
            Self::ChestMinecart(_) => "minecraft:chest_minecart",
            Self::Creature(NativeGenerationCreature::Sheep(_)) => "minecraft:sheep",
            Self::Creature(NativeGenerationCreature::Farm(value)) => match value.family() {
                FarmFamily::Cow => "minecraft:cow",
                FarmFamily::Pig => "minecraft:pig",
                FarmFamily::Chicken => "minecraft:chicken",
            },
        }
    }
    pub fn set_uuid(&mut self, uuid: Uuid) {
        match self {
            Self::FallingBlock(e) => e.entity.uuid = uuid,
            Self::ChestMinecart(value) => value.set_uuid(uuid),
            Self::Creature(value) => value.entity_mut().set_uuid(uuid),
        }
    }
    pub fn is_removed(&self) -> bool {
        match self {
            Self::FallingBlock(e) => e.entity.is_removed(),
            Self::ChestMinecart(value) => value.is_removed(),
            Self::Creature(value) => value.entity().is_removed(),
        }
    }
    pub fn entity_id(&self) -> i32 {
        match self {
            Self::FallingBlock(e) => e.entity.id,
            Self::ChestMinecart(e) => e.entity_id(),
            Self::Creature(e) => e.entity().identity().entity_id,
        }
    }
    pub fn uuid(&self) -> Uuid {
        match self {
            Self::FallingBlock(e) => e.entity.uuid,
            Self::ChestMinecart(e) => e.uuid(),
            Self::Creature(e) => e.entity().identity().uuid,
        }
    }
    pub fn world_uuid(&self) -> Uuid {
        match self {
            Self::FallingBlock(e) => e.world_uuid,
            Self::ChestMinecart(e) => e.world_uuid(),
            Self::Creature(e) => e.entity().identity().world_uuid,
        }
    }
    pub fn position(&self) -> Vec3 {
        match self {
            Self::FallingBlock(e) => e.entity.pos,
            Self::ChestMinecart(e) => e.position(),
            Self::Creature(e) => e.entity().position(),
        }
    }
    pub fn old_position(&self) -> Vec3 {
        match self {
            Self::FallingBlock(e) => Vec3::new(e.entity.xo, e.entity.yo, e.entity.zo),
            Self::ChestMinecart(e) => e.old_position(),
            Self::Creature(e) => e.entity().old_position(),
        }
    }
    pub fn is_alive(&self) -> bool {
        match self {
            Self::FallingBlock(e) => e.entity.is_alive(),
            Self::ChestMinecart(e) => e.is_alive(),
            Self::Creature(e) => e.is_alive(),
        }
    }
    pub fn generation(&self) -> bool {
        match self {
            Self::FallingBlock(e) => e.generation,
            Self::ChestMinecart(e) => e.generation(),
            Self::Creature(e) => e.entity().generation(),
        }
    }
    pub fn set_generation(&mut self, value: bool) {
        match self {
            Self::FallingBlock(e) => e.generation = value,
            Self::ChestMinecart(e) => e.set_generation(value),
            Self::Creature(e) => e.entity_mut().set_generation(value),
        }
    }
    pub fn discard(&mut self) {
        match self {
            Self::FallingBlock(e) => e.entity.removal_reason = Some(EntityRemovalReason::Discarded),
            Self::ChestMinecart(e) => e.discard(),
            Self::Creature(e) => e.entity_mut().discard(),
        }
    }
    pub fn save(&self) -> Option<CompoundTag> {
        match self {
            Self::FallingBlock(e) => e.save(),
            Self::ChestMinecart(e) => e.save(),
            Self::Creature(e) => e.save(),
        }
    }
}
