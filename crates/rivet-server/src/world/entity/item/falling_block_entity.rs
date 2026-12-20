//! `net.minecraft.world.entity.item.FallingBlockEntity` (Paper 0a993450).
#[path = "falling_block_tick.rs"]
mod tick;
use crate::{
    server::level::entity_construction::EntityConstructionRuntime,
    world::entity::{
        entity::{Entity, EntityTypeMeta, TOTAL_AIR_SUPPLY},
        entity_record::{EntityStorageError, StoredEntityRecord, decode_vec3},
    },
};
use rivet_nbt::{
    compound_tag::CompoundTag,
    double_tag::DoubleTag,
    list_tag::ListTag,
    nbt_utils::{read_block_state, write_block_state},
    tag::Tag,
};
use rivet_registry::{
    block_state::BlockState,
    core::{BlockPos, uuid_from_int_array, uuid_to_int_array},
    world::phys::Vec3,
};
use rivet_util::mth::Uuid;
use rivet_world::{
    block::blocks::Blocks,
    entity::tracking::{EntityTrackingSnapshot, MetadataItem, MetadataValue, NativeLifecycleState},
};

#[derive(Debug)]
pub struct FallingBlockEntity {
    pub entity: Entity<EntityConstructionRuntime>,
    pub world_uuid: Uuid,
    pub lifecycle: NativeLifecycleState,
    pub generation: bool,
    pub start_pos: BlockPos,
    pub block_state: BlockState,
    pub time: i32,
    pub drop_item: bool,
    pub cancel_drop: bool,
    pub hurt_entities: bool,
    pub fall_damage_max: i32,
    pub fall_damage_per_distance: f32,
    pub block_data: Option<CompoundTag>,
    pub auto_expire: bool,
    pub no_gravity: bool,
    origin: Option<(Vec3, Uuid)>,
    spawn_reason: String,
}

impl FallingBlockEntity {
    pub const ID: &'static str = "minecraft:falling_block";

    pub(crate) fn new(
        runtime: EntityConstructionRuntime,
        id: i32,
        uuid: Uuid,
        world_uuid: Uuid,
    ) -> Self {
        Self {
            entity: Entity::from_identity(
                id,
                uuid,
                EntityTypeMeta::new(Self::ID, 0.98, 0.98),
                runtime,
            ),
            world_uuid,
            lifecycle: NativeLifecycleState::default(),
            generation: false,
            start_pos: BlockPos::ZERO,
            block_state: Blocks::SAND.default_block_state(),
            time: 0,
            drop_item: true,
            cancel_drop: false,
            hurt_entities: false,
            fall_damage_max: 40,
            fall_damage_per_distance: 0.0,
            block_data: None,
            auto_expire: true,
            no_gravity: false,
            origin: None,
            spawn_reason: "DEFAULT".into(),
        }
    }

    pub(crate) fn initialize_fall(&mut self, pos: BlockPos, state: BlockState) {
        self.block_state = state;
        let center = Vec3::at_bottom_center_of(&pos);
        self.entity.set_pos(center.x, center.y, center.z);
        self.entity.delta_movement = Vec3::ZERO;
        self.entity.set_old_pos_and_rot();
        self.start_pos = self.entity.block_pos;
    }

    pub(crate) fn initialize_tracking_origin(&mut self) {
        self.origin
            .get_or_insert((self.entity.pos, self.world_uuid));
    }

    pub(crate) fn tracking_snapshot(&self) -> EntityTrackingSnapshot {
        use MetadataValue::{BlockPosition, Boolean, Byte, Int};
        let base = &self.entity;
        EntityTrackingSnapshot {
            position: base.pos,
            movement: base.delta_movement,
            rotation: [base.y_rot, base.x_rot],
            head_rotation: 0.0,
            on_ground: base.on_ground,
            metadata: vec![
                MetadataItem::new(0, Byte(base.shared_flags as i8), Byte(0)),
                MetadataItem::new(1, Int(base.air_supply), Int(TOTAL_AIR_SUPPLY)),
                MetadataItem::new(5, Boolean(self.no_gravity), Boolean(false)),
                MetadataItem::new(
                    8,
                    BlockPosition(self.start_pos),
                    BlockPosition(BlockPos::ZERO),
                ),
            ],
            experimental_minecart: false,
            living: false,
            update_interval: 20,
        }
    }

    /// The same save path feeds entity-region storage and live observation.
    pub fn save(&self) -> Option<CompoundTag> {
        let e = &self.entity;
        let mut record = StoredEntityRecord::new(Self::ID, e.id, e.uuid, e.pos);
        record.world_uuid = Some(self.world_uuid);
        record.motion = e.delta_movement;
        record.y_rot = e.y_rot;
        record.x_rot = e.x_rot;
        record.fall_distance = e.fall_distance;
        record.fire_ticks = e.remaining_fire_ticks as i16;
        record.air_supply = e.air_supply as i16;
        record.on_ground = e.on_ground;
        record.invulnerable = e.invulnerable;
        record.portal_cooldown = e.portal_cooldown;
        record.persist = e.persist;
        record.removal_reason = e.removal_reason;
        let mut tag = record.save_root()?;
        tag.put_int("Bukkit.updateLevel", 2);
        tag.put_int("Spigot.ticksLived", e.total_entity_age);
        if self.no_gravity {
            tag.put_boolean("NoGravity", true);
        }
        if let Some((pos, world)) = self.origin {
            let mut list = ListTag::new();
            for value in [pos.x, pos.y, pos.z] {
                list.add(Tag::Double(DoubleTag::value_of(value)));
            }
            tag.put("Paper.Origin".into(), Tag::List(list));
            tag.put_int_array("Paper.OriginWorld", uuid_to_int_array(world).to_vec());
        }
        tag.put_string("Paper.SpawnReason", &self.spawn_reason);
        self.add_additional_save_data(&mut tag);
        Some(tag)
    }

    fn add_additional_save_data(&self, tag: &mut CompoundTag) {
        tag.put(
            "BlockState".into(),
            Tag::Compound(write_block_state(self.block_state)),
        );
        tag.put_int("Time", self.time);
        tag.put_boolean("DropItem", self.drop_item);
        tag.put_boolean("HurtEntities", self.hurt_entities);
        tag.put_float("FallHurtAmount", self.fall_damage_per_distance);
        tag.put_int("FallHurtMax", self.fall_damage_max);
        if let Some(data) = &self.block_data {
            tag.put("TileEntityData".into(), Tag::Compound(data.clone()));
        }
        tag.put_boolean("CancelDrop", self.cancel_drop);
        if !self.auto_expire {
            tag.put_boolean("Paper.AutoExpire", false);
        }
    }

    pub(crate) fn load(&mut self, tag: &CompoundTag) -> Result<(), EntityStorageError> {
        let e = &mut self.entity;
        let record = StoredEntityRecord::load_root_fields(tag, Self::ID, || e.id, Some(e.uuid))?;
        e.uuid = record.uuid;
        e.set_pos(record.pos.x, record.pos.y, record.pos.z);
        e.delta_movement = record.motion;
        e.y_rot = record.y_rot;
        e.x_rot = record.x_rot;
        e.set_old_pos_and_rot();
        e.fall_distance = record.fall_distance;
        e.remaining_fire_ticks = i32::from(record.fire_ticks);
        e.air_supply = i32::from(record.air_supply);
        e.on_ground = record.on_ground;
        e.invulnerable = record.invulnerable;
        e.portal_cooldown = record.portal_cooldown;
        e.persist = record.persist;
        e.total_entity_age = tag.get_int_or("Spigot.ticksLived", 0);
        self.no_gravity = tag.get_boolean_or("NoGravity", false);
        if let Some(pos) = tag
            .get("Paper.Origin")
            .and_then(|v| decode_vec3(v, "Paper.Origin").ok())
        {
            let world = tag
                .get_int_array("Paper.OriginWorld")
                .and_then(|values| values.as_slice().try_into().ok())
                .map(uuid_from_int_array)
                .unwrap_or(self.world_uuid);
            self.origin = Some((pos, world));
        }
        self.spawn_reason = tag
            .get_string_or(
                "Paper.SpawnReason",
                if tag.get_boolean_or("Paper.FromMobSpawner", false) {
                    "SPAWNER"
                } else {
                    "DEFAULT"
                },
            )
            .to_owned();
        self.read_additional_save_data(tag);
        Ok(())
    }

    fn read_additional_save_data(&mut self, tag: &CompoundTag) {
        self.block_state = tag
            .get_compound("BlockState")
            .filter(|s| s.get_string("Name").is_some())
            .map(read_block_state)
            .unwrap_or_else(|| Blocks::SAND.default_block_state());
        self.time = tag.get_int_or("Time", 0);
        self.hurt_entities = tag.get_boolean_or(
            "HurtEntities",
            self.block_state.is_in_tag("minecraft:anvil"),
        );
        self.fall_damage_per_distance = tag.get_float_or("FallHurtAmount", 0.0);
        self.fall_damage_max = tag.get_int_or("FallHurtMax", 40);
        self.drop_item = tag.get_boolean_or("DropItem", true);
        self.block_data = tag.get_compound("TileEntityData").cloned();
        self.cancel_drop = tag.get_boolean_or("CancelDrop", false);
        self.auto_expire = tag.get_boolean_or("Paper.AutoExpire", true);
    }
}
