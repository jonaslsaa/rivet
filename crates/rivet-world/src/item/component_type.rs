//! Port of `net.minecraft.core.component.DataComponentType`,
//! `net.minecraft.core.component.DataComponents` identity seam, and
//! `net.minecraft.core.component.TypedDataComponent`.
//!
//! All 111 vanilla data component types are sourced from
//! `rivet_registry::generated::registries::{DATA_COMPONENT_TYPE_BY_ID, DATA_COMPONENT_TYPE_BY_NAME}`.

use std::any::{Any, TypeId};
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, OnceLock};

use rivet_nbt::compound_tag::CompoundTag;
use rivet_nbt::nbt_ops::NbtOps;
use rivet_nbt::tag::Tag;
use rivet_registry::Identifier;
use rivet_registry::generated::registries::{
    DATA_COMPONENT_TYPE_BY_ID, DATA_COMPONENT_TYPE_BY_NAME,
};
use rivet_registry::identifier::identifier_codec;
use rivet_serialization::{Codec, DataResult, DynamicOps, JsonOps, Unit, codec, extra_codecs};
use rivet_text::{Component, TextColor, component_serialization};

use crate::block_entity::banner_pattern::{BannerPatternLayers, banner_pattern_layers_codec};
use crate::block_entity::pot_decorations::{PotDecorations, pot_decorations_codec};
use crate::item::component_patch::PatchedDataComponentMap;
use crate::item::components::{
    ArmorTrim, FireworkExplosion, Fireworks, HolderRef, ItemLore, SuspiciousStewEffects,
    TooltipDisplay, armor_trim_codec, firework_explosion_codec, fireworks_codec, item_lore_codec,
    suspicious_stew_effects_codec, tooltip_display_codec,
};
use crate::item::recursive_components::{
    BundleContents, ChargedProjectiles, ItemContainerContents, bundle_contents_codec,
    charged_projectiles_codec, item_container_contents_codec,
};

/// Compact identity handle for a `minecraft:data_component_type` entry.
///
/// Equality and hashing are strictly by registry identity (`u16` ID), matching
/// Paper's `Reference2ObjectMap` / identity-keyed `DataComponentType<?>` maps.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct DataComponentTypeId(pub u16);

impl DataComponentTypeId {
    /// Total number of registered vanilla data component types.
    pub const COUNT: usize = DATA_COMPONENT_TYPE_BY_ID.len();

    // Core built-in component IDs matching `DATA_COMPONENT_TYPE_BY_ID` (verified by unit test).
    pub const CUSTOM_DATA: Self = Self(0);
    pub const MAX_STACK_SIZE: Self = Self(1);
    pub const MAX_DAMAGE: Self = Self(2);
    pub const DAMAGE: Self = Self(3);
    pub const UNBREAKABLE: Self = Self(4);
    pub const USE_EFFECTS: Self = Self(5);
    pub const CUSTOM_NAME: Self = Self(6);
    pub const MINIMUM_ATTACK_CHARGE: Self = Self(7);
    pub const DAMAGE_TYPE: Self = Self(8);
    pub const ITEM_NAME: Self = Self(9);
    pub const ITEM_MODEL: Self = Self(10);
    pub const LORE: Self = Self(11);
    pub const RARITY: Self = Self(12);
    pub const ENCHANTMENTS: Self = Self(13);
    pub const CAN_PLACE_ON: Self = Self(14);
    pub const CAN_BREAK: Self = Self(15);
    pub const ATTRIBUTE_MODIFIERS: Self = Self(16);
    pub const CUSTOM_MODEL_DATA: Self = Self(17);
    pub const TOOLTIP_DISPLAY: Self = Self(18);
    pub const REPAIR_COST: Self = Self(19);
    pub const CREATIVE_SLOT_LOCK: Self = Self(20);
    pub const ENCHANTMENT_GLINT_OVERRIDE: Self = Self(21);
    pub const INTANGIBLE_PROJECTILE: Self = Self(22);
    pub const FOOD: Self = Self(23);
    pub const CONSUMABLE: Self = Self(24);
    pub const USE_REMAINDER: Self = Self(25);
    pub const USE_COOLDOWN: Self = Self(26);
    pub const DAMAGE_RESISTANT: Self = Self(27);
    pub const TOOL: Self = Self(28);
    pub const WEAPON: Self = Self(29);
    pub const ENCHANTABLE: Self = Self(31);
    pub const EQUIPPABLE: Self = Self(32);
    pub const REPAIRABLE: Self = Self(33);
    pub const GLIDER: Self = Self(34);
    pub const TOOLTIP_STYLE: Self = Self(35);
    pub const ADDITIONAL_TRADE_COST: Self = Self(41);
    pub const STORED_ENCHANTMENTS: Self = Self(42);
    pub const MAP_POST_PROCESSING: Self = Self(48);
    pub const CHARGED_PROJECTILES: Self = Self(49);
    pub const BUNDLE_CONTENTS: Self = Self(50);
    pub const SUSPICIOUS_STEW_EFFECTS: Self = Self(53);
    pub const TRIM: Self = Self(56);
    pub const ENTITY_DATA: Self = Self(58);
    pub const BLOCK_ENTITY_DATA: Self = Self(60);
    pub const FIREWORK_EXPLOSION: Self = Self(68);
    pub const FIREWORKS: Self = Self(69);
    pub const BANNER_PATTERNS: Self = Self(72);
    pub const POT_DECORATIONS: Self = Self(74);
    pub const CONTAINER: Self = Self(75);
    pub const BLOCK_STATE: Self = Self(76);
    pub const BEES: Self = Self(77);
    pub const LOCK: Self = Self(79);
    pub const CONTAINER_LOOT: Self = Self(80);
    pub const BREAK_SOUND: Self = Self(81);

    /// Constructs a `DataComponentTypeId` from a raw registry ID if valid.
    #[inline]
    pub const fn from_id(id: u16) -> Option<Self> {
        if (id as usize) < DATA_COMPONENT_TYPE_BY_ID.len() {
            Some(Self(id))
        } else {
            None
        }
    }

    /// Looks up a component type by namespaced name (`"minecraft:damage"`) or
    /// default-namespace path (`"damage"`).
    pub fn from_name(name: &str) -> Option<Self> {
        if let Some(&id) = DATA_COMPONENT_TYPE_BY_NAME.get(name) {
            return Some(Self(id));
        }
        let parsed = Identifier::try_parse(name)?;
        Self::from_identifier(&parsed)
    }

    /// Looks up a component type by `Identifier`.
    pub fn from_identifier(id: &Identifier) -> Option<Self> {
        let full = id.to_string();
        DATA_COMPONENT_TYPE_BY_NAME
            .get(full.as_str())
            .copied()
            .map(Self)
    }

    /// Returns the registered namespaced string (e.g. `"minecraft:damage"`).
    #[inline]
    pub fn name(self) -> Option<&'static str> {
        DATA_COMPONENT_TYPE_BY_ID.get(self.0 as usize).copied()
    }

    /// Returns the `Identifier` for this component type.
    pub fn identifier(self) -> Option<Identifier> {
        self.name().map(Identifier::parse)
    }

    /// Returns the raw numeric registry ID.
    #[inline]
    pub const fn id(self) -> u16 {
        self.0
    }

    /// Iterates over every generated vanilla data component type in ID order.
    pub fn iter() -> impl ExactSizeIterator<Item = DataComponentTypeId> {
        (0..DATA_COMPONENT_TYPE_BY_ID.len() as u16).map(DataComponentTypeId)
    }

    /// Port of `DataComponentType.isTransient()`.
    ///
    /// In Paper 26.2 (`DataComponents.java`), exactly three built-in component
    /// types have no persistent codec (`codec() == null`):
    /// - `minecraft:creative_slot_lock`
    /// - `minecraft:additional_trade_cost`
    /// - `minecraft:map_post_processing`
    #[inline]
    pub const fn is_transient(self) -> bool {
        matches!(
            self,
            Self::CREATIVE_SLOT_LOCK | Self::ADDITIONAL_TRADE_COST | Self::MAP_POST_PROCESSING
        )
    }

    /// Port of `DataComponentType.ignoreSwapAnimation()`.
    ///
    /// In Paper 26.2 (`DataComponents.java`), only `minecraft:damage` sets
    /// `ignoreSwapAnimation()`.
    #[inline]
    pub const fn ignore_swap_animation(self) -> bool {
        self.0 == Self::DAMAGE.0
    }

    /// Java-compatible identity hash code.
    #[inline]
    pub const fn java_hash_code(self) -> i32 {
        self.0 as i32
    }
}

impl fmt::Display for DataComponentTypeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.name() {
            Some(name) => f.write_str(name),
            None => write!(f, "<unregistered:{}>", self.0),
        }
    }
}

/// Port of `net.minecraft.world.item.Rarity`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Rarity {
    Common,
    Uncommon,
    Rare,
    Epic,
}

impl Rarity {
    pub const fn serialized_name(self) -> &'static str {
        match self {
            Self::Common => "common",
            Self::Uncommon => "uncommon",
            Self::Rare => "rare",
            Self::Epic => "epic",
        }
    }

    pub fn from_serialized_name(s: &str) -> Option<Self> {
        match s {
            "common" => Some(Self::Common),
            "uncommon" => Some(Self::Uncommon),
            "rare" => Some(Self::Rare),
            "epic" => Some(Self::Epic),
            _ => None,
        }
    }

    pub const fn java_hash_code(self) -> i32 {
        self as i32
    }
}

impl fmt::Display for Rarity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.serialized_name())
    }
}

/// Typed component value carrier for `DataComponentMap`, `DataComponentPatch`,
/// and `ItemStack`.
///
/// Persistent codecs operate on typed values. Unspecialized component types
/// retain their input representation until their value codec is ported.
#[derive(Clone, Debug)]
pub enum DataComponentValue {
    /// `minecraft:custom_data` (`CustomData`).
    CustomData(CompoundTag),
    /// Integer-valued components (`max_stack_size`, `max_damage`, `damage`, `repair_cost`, etc.).
    Int(i32),
    /// Float-valued components (`minimum_attack_charge`, `potion_duration_scale`, etc.).
    Float(f32),
    /// Boolean-valued components (`enchantment_glint_override`, etc.).
    Bool(bool),
    /// Unit-valued marker components (`unbreakable`, `creative_slot_lock`, `glider`, `intangible_projectile`).
    Unit,
    /// Identifier-valued components (`item_model`, `tooltip_style`, `break_sound`, etc.).
    Identifier(Identifier),
    /// Plain text/string-valued components (`custom_name`, `item_name`).
    Text(String),
    /// Structured text component (`custom_name`, `item_name`) validated by
    /// `rivet_text::component_serialization::codec`.
    Component(Component),
    Lore(ItemLore),
    TooltipDisplay(TooltipDisplay),
    SuspiciousStewEffects(SuspiciousStewEffects),
    Trim(Box<ArmorTrim>),
    FireworkExplosion(FireworkExplosion),
    Fireworks(Fireworks),
    BannerPatterns(BannerPatternLayers),
    PotDecorations(PotDecorations),
    /// `minecraft:rarity`.
    Rarity(Rarity),
    /// `minecraft:container` (`ItemContainerContents`) — recursive SCC member.
    Container(ItemContainerContents),
    /// `minecraft:bundle_contents` (`BundleContents`) — recursive SCC member.
    BundleContents(BundleContents),
    /// `minecraft:charged_projectiles` (`ChargedProjectiles`) — recursive SCC member.
    ChargedProjectiles(ChargedProjectiles),
    /// `minecraft:bees` (`Bees`) — list of bee entity entries (used by `BundleContents::get_weight`).
    Bees(Vec<CompoundTag>),
    /// Generic lossless NBT value for leaf component types not yet specialized.
    RawNbt(Tag),
    /// Generic lossless JSON value for leaf component types decoded via `JsonOps`
    /// (preserves JSON booleans without collapsing them to NBT bytes).
    RawJson(serde_json::Value),
}

#[derive(PartialEq, Eq, Hash)]
enum CanonicalRawValue {
    Null,
    Int(i64),
    Float(u64),
    String(String),
    ByteArray(Vec<i8>),
    IntArray(Vec<i32>),
    LongArray(Vec<i64>),
    List(Vec<CanonicalRawValue>),
    Map(BTreeMap<String, CanonicalRawValue>),
}

impl CanonicalRawValue {
    fn from_tag(tag: &Tag) -> Self {
        match tag {
            Tag::End(_) => Self::Null,
            Tag::Byte(t) => Self::Int(i64::from(t.value)),
            Tag::Short(t) => Self::Int(i64::from(t.value)),
            Tag::Int(t) => Self::Int(i64::from(t.value)),
            Tag::Long(t) => Self::Int(t.value),
            Tag::Float(t) => Self::Float(f64::from(t.value).to_bits()),
            Tag::Double(t) => Self::Float(t.value.to_bits()),
            Tag::ByteArray(t) => Self::ByteArray(t.data.clone()),
            Tag::String(t) => Self::String(t.value.clone()),
            Tag::List(t) => Self::List(t.list.iter().map(Self::from_tag).collect()),
            Tag::Compound(c) => Self::Map(
                c.entry_set()
                    .map(|(k, v)| (k.clone(), Self::from_tag(v)))
                    .collect(),
            ),
            Tag::IntArray(t) => Self::IntArray(t.data.clone()),
            Tag::LongArray(t) => Self::LongArray(t.data.clone()),
        }
    }

    fn from_json(val: &serde_json::Value) -> Self {
        match val {
            serde_json::Value::Null => Self::Null,
            serde_json::Value::Bool(b) => Self::Int(i64::from(*b)),
            serde_json::Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    Self::Int(i)
                } else if let Some(u) = n.as_u64() {
                    Self::Int(u as i64)
                } else {
                    Self::Float(n.as_f64().unwrap_or(f64::NAN).to_bits())
                }
            }
            serde_json::Value::String(s) => Self::String(s.clone()),
            serde_json::Value::Array(arr) => Self::List(arr.iter().map(Self::from_json).collect()),
            serde_json::Value::Object(map) => Self::Map(
                map.iter()
                    .map(|(k, v)| (k.clone(), Self::from_json(v)))
                    .collect(),
            ),
        }
    }
}

fn cached_component_codec<Ops: DynamicOps + 'static>() -> Arc<dyn Codec<Component, Ops>> {
    static CACHE: OnceLock<Mutex<HashMap<TypeId, Box<dyn Any + Send + Sync>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let entry = guard
        .entry(TypeId::of::<Ops>())
        .or_insert_with(|| Box::new(component_serialization::codec::<Ops>()));
    entry
        .downcast_ref::<Arc<dyn Codec<Component, Ops>>>()
        .expect("cached component codec type matches Ops")
        .clone()
}

fn normalize_component_json_colors(val: &mut serde_json::Value) {
    match val {
        serde_json::Value::Array(arr) => {
            for item in arr {
                normalize_component_json_colors(item);
            }
        }
        serde_json::Value::Object(map) => {
            if let Some(serde_json::Value::String(color_str)) = map.get("color")
                && let Ok(color) = TextColor::parse_color(color_str)
            {
                map.insert(
                    "color".to_string(),
                    serde_json::Value::String(format!("#{:06X}", color.get_value())),
                );
            }
            for (k, v) in map.iter_mut() {
                if k != "color" {
                    normalize_component_json_colors(v);
                }
            }
        }
        _ => {}
    }
}

fn component_to_canonical_json(comp: &Component) -> serde_json::Value {
    let ops = JsonOps::new(false);
    let mut json = cached_component_codec::<JsonOps>()
        .encode_start(&ops, comp)
        .result()
        .cloned()
        .unwrap_or_else(|| serde_json::Value::String(comp.to_string()));
    normalize_component_json_colors(&mut json);
    json
}

impl PartialEq for DataComponentValue {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::CustomData(a), Self::CustomData(b)) => a == b,
            (Self::Int(a), Self::Int(b)) => a == b,
            (Self::Float(a), Self::Float(b)) => a.to_bits() == b.to_bits(),
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::Unit, Self::Unit) => true,
            (Self::Identifier(a), Self::Identifier(b)) => a == b,
            (Self::Text(a), Self::Text(b)) => a == b,
            (Self::Component(a), Self::Component(b)) => a == b,
            (Self::Lore(a), Self::Lore(b)) => a == b,
            (Self::TooltipDisplay(a), Self::TooltipDisplay(b)) => a == b,
            (Self::SuspiciousStewEffects(a), Self::SuspiciousStewEffects(b)) => a == b,
            (Self::Trim(a), Self::Trim(b)) => a == b,
            (Self::FireworkExplosion(a), Self::FireworkExplosion(b)) => a == b,
            (Self::Fireworks(a), Self::Fireworks(b)) => a == b,
            (Self::BannerPatterns(a), Self::BannerPatterns(b)) => a == b,
            (Self::PotDecorations(a), Self::PotDecorations(b)) => a == b,
            (Self::Text(a), Self::Component(b)) | (Self::Component(b), Self::Text(a)) => {
                *b == Component::literal(a)
            }
            (Self::Rarity(a), Self::Rarity(b)) => a == b,
            (Self::Container(a), Self::Container(b)) => a == b,
            (Self::BundleContents(a), Self::BundleContents(b)) => a == b,
            (Self::ChargedProjectiles(a), Self::ChargedProjectiles(b)) => a == b,
            (Self::Bees(a), Self::Bees(b)) => a == b,
            (Self::RawNbt(a), Self::RawNbt(b)) => {
                CanonicalRawValue::from_tag(a) == CanonicalRawValue::from_tag(b)
            }
            (Self::RawJson(a), Self::RawJson(b)) => {
                CanonicalRawValue::from_json(a) == CanonicalRawValue::from_json(b)
            }
            (Self::RawNbt(a), Self::RawJson(b)) => {
                CanonicalRawValue::from_tag(a) == CanonicalRawValue::from_json(b)
            }
            (Self::RawJson(a), Self::RawNbt(b)) => {
                CanonicalRawValue::from_json(a) == CanonicalRawValue::from_tag(b)
            }
            _ => false,
        }
    }
}

impl Eq for DataComponentValue {}

fn hash_compound<H: Hasher>(tag: &CompoundTag, state: &mut H) {
    // Order-independent hash matching `CompoundTag` equality (`HashMap`/`BTreeMap`).
    let mut acc: u64 = 0;
    for (k, v) in tag.entry_set() {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        k.hash(&mut h);
        hash_tag(v, &mut h);
        acc = acc.wrapping_add(h.finish());
    }
    acc.hash(state);
}

fn hash_tag<H: Hasher>(tag: &Tag, state: &mut H) {
    tag.id().hash(state);
    match tag {
        Tag::End(_) => {}
        Tag::Byte(t) => t.value.hash(state),
        Tag::Short(t) => t.value.hash(state),
        Tag::Int(t) => t.value.hash(state),
        Tag::Long(t) => t.value.hash(state),
        Tag::Float(t) => t.value.to_bits().hash(state),
        Tag::Double(t) => t.value.to_bits().hash(state),
        Tag::ByteArray(t) => t.data.hash(state),
        Tag::String(t) => t.value.hash(state),
        Tag::List(t) => {
            t.list.len().hash(state);
            for item in &t.list {
                hash_tag(item, state);
            }
        }
        Tag::Compound(c) => hash_compound(c, state),
        Tag::IntArray(t) => t.data.hash(state),
        Tag::LongArray(t) => t.data.hash(state),
    }
}

fn hash_json<H: Hasher>(val: &serde_json::Value, state: &mut H) {
    match val {
        serde_json::Value::Null => 0u8.hash(state),
        serde_json::Value::Bool(b) => {
            1u8.hash(state);
            b.hash(state);
        }
        serde_json::Value::Number(n) => {
            2u8.hash(state);
            n.hash(state);
        }
        serde_json::Value::String(s) => {
            3u8.hash(state);
            s.hash(state);
        }
        serde_json::Value::Array(arr) => {
            4u8.hash(state);
            arr.len().hash(state);
            for item in arr {
                hash_json(item, state);
            }
        }
        serde_json::Value::Object(map) => {
            5u8.hash(state);
            let mut acc: u64 = 0;
            for (k, v) in map {
                let mut h = std::collections::hash_map::DefaultHasher::new();
                k.hash(&mut h);
                hash_json(v, &mut h);
                acc = acc.wrapping_add(h.finish());
            }
            acc.hash(state);
        }
    }
}

impl Hash for DataComponentValue {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match self {
            Self::CustomData(tag) => {
                0u8.hash(state);
                hash_compound(tag, state);
            }
            Self::Int(v) => {
                1u8.hash(state);
                v.hash(state);
            }
            Self::Float(v) => {
                2u8.hash(state);
                v.to_bits().hash(state);
            }
            Self::Bool(v) => {
                3u8.hash(state);
                v.hash(state);
            }
            Self::Unit => {
                4u8.hash(state);
            }
            Self::Identifier(id) => {
                5u8.hash(state);
                id.hash(state);
            }
            Self::Text(s) => {
                6u8.hash(state);
                hash_json(&serde_json::Value::String(s.clone()), state);
            }
            Self::Component(c) => {
                6u8.hash(state);
                hash_json(&component_to_canonical_json(c), state);
            }
            Self::Lore(lore) => {
                13u8.hash(state);
                lore.lines().len().hash(state);
                for line in lore.lines() {
                    hash_json(&component_to_canonical_json(line), state);
                }
            }
            Self::TooltipDisplay(display) => {
                14u8.hash(state);
                display.hide_tooltip.hash(state);
                // Linked set equality ignores insertion order.
                let mut hidden: Vec<_> = display.hidden_components.iter().collect();
                hidden.sort_unstable();
                hidden.hash(state);
            }
            Self::SuspiciousStewEffects(effects) => {
                15u8.hash(state);
                effects.hash(state);
            }
            Self::Trim(trim) => {
                16u8.hash(state);
                match &trim.material {
                    HolderRef::Reference(id) => id.hash(state),
                    HolderRef::Direct(material) => {
                        material.assets.base.hash(state);
                        let overrides: BTreeMap<_, _> = material.assets.overrides.iter().collect();
                        overrides.hash(state);
                        hash_json(&component_to_canonical_json(&material.description), state);
                    }
                }
                match &trim.pattern {
                    HolderRef::Reference(id) => id.hash(state),
                    HolderRef::Direct(pattern) => {
                        pattern.asset_id.hash(state);
                        hash_json(&component_to_canonical_json(&pattern.description), state);
                        pattern.decal.hash(state);
                    }
                }
            }
            Self::BannerPatterns(layers) => {
                17u8.hash(state);
                layers.hash(state);
            }
            Self::PotDecorations(decorations) => {
                18u8.hash(state);
                decorations.hash(state);
            }
            Self::FireworkExplosion(explosion) => {
                19u8.hash(state);
                explosion.hash(state);
            }
            Self::Fireworks(fireworks) => {
                20u8.hash(state);
                fireworks.hash(state);
            }
            Self::Rarity(r) => {
                7u8.hash(state);
                r.hash(state);
            }
            Self::Container(c) => {
                8u8.hash(state);
                c.hash(state);
            }
            Self::BundleContents(b) => {
                9u8.hash(state);
                b.hash(state);
            }
            Self::ChargedProjectiles(p) => {
                10u8.hash(state);
                p.hash(state);
            }
            Self::Bees(bees) => {
                11u8.hash(state);
                bees.len().hash(state);
                for bee in bees {
                    hash_compound(bee, state);
                }
            }
            Self::RawNbt(tag) => {
                12u8.hash(state);
                CanonicalRawValue::from_tag(tag).hash(state);
            }
            Self::RawJson(val) => {
                12u8.hash(state);
                CanonicalRawValue::from_json(val).hash(state);
            }
        }
    }
}

impl DataComponentValue {
    /// Returns a deterministic 32-bit Java-style hash code for this value,
    /// used by `DataComponentMap`, `PatchedDataComponentMap`, and
    /// `ItemStackLinkedSet::hash_item_and_components`.
    pub fn java_hash_code(&self) -> i32 {
        use std::collections::hash_map::DefaultHasher;
        match self {
            Self::Int(v) => *v,
            Self::Float(v) => v.to_bits() as i32,
            Self::Bool(b) => {
                if *b {
                    1231
                } else {
                    1237
                }
            }
            Self::Unit => 0,
            Self::Rarity(r) => r.java_hash_code(),
            other => {
                let mut h = DefaultHasher::new();
                other.hash(&mut h);
                let bits = h.finish();
                ((bits ^ (bits >> 32)) & 0xFFFF_FFFF) as i32
            }
        }
    }

    pub fn as_i32(&self) -> Option<i32> {
        match self {
            Self::Int(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_f32(&self) -> Option<f32> {
        match self {
            Self::Float(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_custom_data(&self) -> Option<&CompoundTag> {
        match self {
            Self::CustomData(tag) => Some(tag),
            _ => None,
        }
    }

    pub fn as_identifier(&self) -> Option<&Identifier> {
        match self {
            Self::Identifier(id) => Some(id),
            _ => None,
        }
    }

    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_rarity(&self) -> Option<Rarity> {
        match self {
            Self::Rarity(r) => Some(*r),
            _ => None,
        }
    }

    pub fn as_container(&self) -> Option<&ItemContainerContents> {
        match self {
            Self::Container(c) => Some(c),
            _ => None,
        }
    }

    pub fn as_bundle_contents(&self) -> Option<&BundleContents> {
        match self {
            Self::BundleContents(b) => Some(b),
            _ => None,
        }
    }

    pub fn as_charged_projectiles(&self) -> Option<&ChargedProjectiles> {
        match self {
            Self::ChargedProjectiles(p) => Some(p),
            _ => None,
        }
    }

    pub fn as_bees(&self) -> Option<&[CompoundTag]> {
        match self {
            Self::Bees(bees) => Some(bees),
            _ => None,
        }
    }
}

impl fmt::Display for DataComponentValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CustomData(tag) => write!(f, "{tag:?}"),
            Self::Int(v) => write!(f, "{v}"),
            Self::Float(v) => write!(f, "{v}"),
            Self::Bool(v) => write!(f, "{v}"),
            Self::Unit => f.write_str("UNIT"),
            Self::Identifier(id) => write!(f, "{id}"),
            Self::Text(s) => f.write_str(s),
            Self::Component(c) => write!(f, "{c}"),
            Self::Lore(lore) => write!(f, "{lore:?}"),
            Self::TooltipDisplay(display) => write!(f, "{display:?}"),
            Self::SuspiciousStewEffects(effects) => write!(f, "{effects:?}"),
            Self::Trim(trim) => write!(f, "{trim:?}"),
            Self::FireworkExplosion(explosion) => write!(f, "{explosion:?}"),
            Self::Fireworks(fireworks) => write!(f, "{fireworks:?}"),
            Self::BannerPatterns(layers) => write!(f, "{layers:?}"),
            Self::PotDecorations(decorations) => write!(f, "{decorations:?}"),
            Self::Rarity(r) => write!(f, "{r}"),
            Self::Container(c) => write!(f, "{c:?}"),
            Self::BundleContents(b) => write!(f, "{b:?}"),
            Self::ChargedProjectiles(p) => write!(f, "{p:?}"),
            Self::Bees(bees) => write!(f, "Bees({})", bees.len()),
            Self::RawNbt(tag) => write!(f, "{tag:?}"),
            Self::RawJson(val) => write!(f, "{val}"),
        }
    }
}

/// Port of `net.minecraft.core.component.TypedDataComponent<T>`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct TypedDataComponent {
    pub component_type: DataComponentTypeId,
    pub value: DataComponentValue,
}

impl TypedDataComponent {
    pub fn new(component_type: DataComponentTypeId, value: DataComponentValue) -> Self {
        Self {
            component_type,
            value,
        }
    }

    /// `TypedDataComponent.applyTo(PatchedDataComponentMap)`.
    pub fn apply_to(&self, components: &mut PatchedDataComponentMap) {
        components.set(self.component_type, self.value.clone());
    }

    /// `TypedDataComponent.encodeValue(DynamicOps)`.
    pub fn encode_value<Ops: DynamicOps + 'static>(&self, ops: &Ops) -> DataResult<Ops::Output> {
        if self.component_type.is_transient() {
            return DataResult::error(format!(
                "Component of type {} is not encodable",
                self.component_type
            ));
        }
        encode_component_value(self.component_type, &self.value, ops)
    }
}

impl fmt::Display for TypedDataComponent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}=>{}", self.component_type, self.value)
    }
}

/// Encodes a `DataComponentValue` using the Paper-faithful persistent codec for
/// `component_type`.
pub fn encode_component_value<Ops: DynamicOps + 'static>(
    component_type: DataComponentTypeId,
    value: &DataComponentValue,
    ops: &Ops,
) -> DataResult<Ops::Output> {
    if component_type.is_transient() {
        return DataResult::error(format!(
            "Component of type {component_type} is not encodable"
        ));
    }

    match component_type {
        DataComponentTypeId::MAX_STACK_SIZE => {
            let Some(v) = value.as_i32() else {
                return DataResult::error(format!("Expected integer value for {component_type}"));
            };
            codec::int_range::<Ops>(1, 99).encode_start(ops, &v)
        }
        DataComponentTypeId::MAX_DAMAGE => {
            let Some(v) = value.as_i32() else {
                return DataResult::error(format!("Expected integer value for {component_type}"));
            };
            codec::int_range::<Ops>(1, i32::MAX).encode_start(ops, &v)
        }
        DataComponentTypeId::DAMAGE | DataComponentTypeId::REPAIR_COST => {
            let Some(v) = value.as_i32() else {
                return DataResult::error(format!("Expected integer value for {component_type}"));
            };
            extra_codecs::non_negative_int_codec::<Ops>().encode_start(ops, &v)
        }
        DataComponentTypeId::UNBREAKABLE
        | DataComponentTypeId::GLIDER
        | DataComponentTypeId::INTANGIBLE_PROJECTILE => {
            if !matches!(value, DataComponentValue::Unit) {
                return DataResult::error(format!("Expected Unit value for {component_type}"));
            }
            codec::empty::<Ops>().encode_start(ops, &Unit)
        }
        DataComponentTypeId::ENCHANTMENT_GLINT_OVERRIDE => {
            let Some(b) = value.as_bool() else {
                return DataResult::error(format!("Expected boolean value for {component_type}"));
            };
            codec::bool_codec::<Ops>().encode_start(ops, &b)
        }
        DataComponentTypeId::ITEM_MODEL
        | DataComponentTypeId::TOOLTIP_STYLE
        | DataComponentTypeId::BREAK_SOUND => {
            let Some(id) = value.as_identifier() else {
                return DataResult::error(format!(
                    "Expected Identifier value for {component_type}"
                ));
            };
            identifier_codec::<Ops>().encode_start(ops, id)
        }
        DataComponentTypeId::CUSTOM_NAME | DataComponentTypeId::ITEM_NAME => match value {
            DataComponentValue::Text(s) => codec::string_codec::<Ops>().encode_start(ops, s),
            DataComponentValue::Component(comp) => {
                cached_component_codec::<Ops>().encode_start(ops, comp)
            }
            _ => DataResult::error(format!("Expected text value for {component_type}")),
        },
        DataComponentTypeId::LORE => {
            let DataComponentValue::Lore(lore) = value else {
                return DataResult::error("Expected ItemLore");
            };
            item_lore_codec().encode_start(ops, lore)
        }
        DataComponentTypeId::TOOLTIP_DISPLAY => {
            let DataComponentValue::TooltipDisplay(display) = value else {
                return DataResult::error("Expected TooltipDisplay");
            };
            tooltip_display_codec().encode_start(ops, display)
        }
        DataComponentTypeId::SUSPICIOUS_STEW_EFFECTS => {
            let DataComponentValue::SuspiciousStewEffects(effects) = value else {
                return DataResult::error("Expected SuspiciousStewEffects");
            };
            suspicious_stew_effects_codec().encode_start(ops, effects)
        }
        DataComponentTypeId::TRIM => {
            let DataComponentValue::Trim(trim) = value else {
                return DataResult::error("Expected ArmorTrim");
            };
            armor_trim_codec().encode_start(ops, trim)
        }
        DataComponentTypeId::FIREWORK_EXPLOSION => {
            let DataComponentValue::FireworkExplosion(explosion) = value else {
                return DataResult::error("Expected FireworkExplosion");
            };
            firework_explosion_codec().encode_start(ops, explosion)
        }
        DataComponentTypeId::FIREWORKS => {
            let DataComponentValue::Fireworks(fireworks) = value else {
                return DataResult::error("Expected Fireworks");
            };
            fireworks_codec().encode_start(ops, fireworks)
        }
        DataComponentTypeId::BANNER_PATTERNS => {
            let DataComponentValue::BannerPatterns(layers) = value else {
                return DataResult::error("Expected BannerPatternLayers");
            };
            banner_pattern_layers_codec().encode_start(ops, layers)
        }
        DataComponentTypeId::POT_DECORATIONS => {
            let DataComponentValue::PotDecorations(decorations) = value else {
                return DataResult::error("Expected PotDecorations");
            };
            pot_decorations_codec().encode_start(ops, decorations)
        }
        DataComponentTypeId::RARITY => {
            let Some(r) = value.as_rarity() else {
                return DataResult::error(format!("Expected Rarity value for {component_type}"));
            };
            codec::string_codec::<Ops>().encode_start(ops, &r.serialized_name().to_string())
        }
        DataComponentTypeId::CUSTOM_DATA => {
            let Some(compound) = value.as_custom_data() else {
                return DataResult::error(format!(
                    "Expected CompoundTag value for {component_type}"
                ));
            };
            DataResult::success(
                NbtOps::instance().convert_to(ops, &Tag::Compound(compound.clone())),
            )
        }
        DataComponentTypeId::CONTAINER => {
            let Some(container) = value.as_container() else {
                return DataResult::error(format!(
                    "Expected ItemContainerContents value for {component_type}"
                ));
            };
            item_container_contents_codec::<Ops>().encode_start(ops, container)
        }
        DataComponentTypeId::BUNDLE_CONTENTS => {
            let Some(bundle) = value.as_bundle_contents() else {
                return DataResult::error(format!(
                    "Expected BundleContents value for {component_type}"
                ));
            };
            bundle_contents_codec::<Ops>().encode_start(ops, bundle)
        }
        DataComponentTypeId::CHARGED_PROJECTILES => {
            let Some(proj) = value.as_charged_projectiles() else {
                return DataResult::error(format!(
                    "Expected ChargedProjectiles value for {component_type}"
                ));
            };
            charged_projectiles_codec::<Ops>().encode_start(ops, proj)
        }
        DataComponentTypeId::BEES => {
            let Some(bees) = value.as_bees() else {
                return DataResult::error(format!("Expected Bees value for {component_type}"));
            };
            let nbt_ops = NbtOps::instance();
            let items: Vec<Ops::Output> = bees
                .iter()
                .map(|c| nbt_ops.convert_to(ops, &Tag::Compound(c.clone())))
                .collect();
            DataResult::success(ops.create_list(items))
        }
        _ => match value {
            DataComponentValue::RawNbt(tag) => {
                DataResult::success(NbtOps::instance().convert_to(ops, tag))
            }
            DataComponentValue::RawJson(val) => {
                DataResult::success(JsonOps::new(false).convert_to(ops, val))
            }
            DataComponentValue::Int(v) => codec::int_codec::<Ops>().encode_start(ops, v),
            DataComponentValue::Float(v) => codec::float_codec::<Ops>().encode_start(ops, v),
            DataComponentValue::Bool(v) => codec::bool_codec::<Ops>().encode_start(ops, v),
            DataComponentValue::Unit => codec::empty::<Ops>().encode_start(ops, &Unit),
            DataComponentValue::Identifier(id) => identifier_codec::<Ops>().encode_start(ops, id),
            DataComponentValue::Text(s) => codec::string_codec::<Ops>().encode_start(ops, s),
            DataComponentValue::Component(comp) => {
                cached_component_codec::<Ops>().encode_start(ops, comp)
            }
            DataComponentValue::CustomData(c) => {
                DataResult::success(NbtOps::instance().convert_to(ops, &Tag::Compound(c.clone())))
            }
            _ => DataResult::error(format!(
                "Unsupported value variant for component {component_type}"
            )),
        },
    }
}

/// Decodes a `DataComponentValue` using the Paper-faithful persistent codec for
/// `component_type`.
pub fn decode_component_value<Ops: DynamicOps + 'static>(
    component_type: DataComponentTypeId,
    ops: &Ops,
    input: &Ops::Output,
) -> DataResult<DataComponentValue> {
    if component_type.is_transient() {
        return DataResult::error(format!(
            "Component type {component_type} is transient and cannot be decoded"
        ));
    }

    match component_type {
        DataComponentTypeId::MAX_STACK_SIZE => codec::int_range::<Ops>(1, 99)
            .parse(ops, input)
            .map_owned(DataComponentValue::Int),
        DataComponentTypeId::MAX_DAMAGE => codec::int_range::<Ops>(1, i32::MAX)
            .parse(ops, input)
            .map_owned(DataComponentValue::Int),
        DataComponentTypeId::DAMAGE | DataComponentTypeId::REPAIR_COST => {
            extra_codecs::non_negative_int_codec::<Ops>()
                .parse(ops, input)
                .map_owned(DataComponentValue::Int)
        }
        DataComponentTypeId::UNBREAKABLE
        | DataComponentTypeId::GLIDER
        | DataComponentTypeId::INTANGIBLE_PROJECTILE => codec::empty::<Ops>()
            .parse(ops, input)
            .map_owned(|_| DataComponentValue::Unit),
        DataComponentTypeId::ENCHANTMENT_GLINT_OVERRIDE => codec::bool_codec::<Ops>()
            .parse(ops, input)
            .map_owned(DataComponentValue::Bool),
        DataComponentTypeId::ITEM_MODEL
        | DataComponentTypeId::TOOLTIP_STYLE
        | DataComponentTypeId::BREAK_SOUND => identifier_codec::<Ops>()
            .parse(ops, input)
            .map_owned(DataComponentValue::Identifier),
        DataComponentTypeId::CUSTOM_NAME | DataComponentTypeId::ITEM_NAME => {
            if let Some(s) = ops.get_string_value(input).result() {
                return DataResult::success(DataComponentValue::Text(s.clone()));
            }
            cached_component_codec::<Ops>()
                .parse(ops, input)
                .map_owned(|comp| {
                    if comp.get_style().is_empty()
                        && comp.get_siblings().is_empty()
                        && let rivet_text::ComponentContents::PlainText(p) = comp.get_contents()
                    {
                        DataComponentValue::Text(p.text().to_owned())
                    } else {
                        DataComponentValue::Component(comp)
                    }
                })
        }
        DataComponentTypeId::LORE => item_lore_codec()
            .parse(ops, input)
            .map_owned(DataComponentValue::Lore),
        DataComponentTypeId::TOOLTIP_DISPLAY => tooltip_display_codec()
            .parse(ops, input)
            .map_owned(DataComponentValue::TooltipDisplay),
        DataComponentTypeId::SUSPICIOUS_STEW_EFFECTS => suspicious_stew_effects_codec()
            .parse(ops, input)
            .map_owned(DataComponentValue::SuspiciousStewEffects),
        DataComponentTypeId::TRIM => armor_trim_codec()
            .parse(ops, input)
            .map_owned(|trim| DataComponentValue::Trim(Box::new(trim))),
        DataComponentTypeId::FIREWORK_EXPLOSION => firework_explosion_codec()
            .parse(ops, input)
            .map_owned(DataComponentValue::FireworkExplosion),
        DataComponentTypeId::FIREWORKS => fireworks_codec()
            .parse(ops, input)
            .map_owned(DataComponentValue::Fireworks),
        DataComponentTypeId::BANNER_PATTERNS => banner_pattern_layers_codec()
            .parse(ops, input)
            .map_owned(DataComponentValue::BannerPatterns),
        DataComponentTypeId::POT_DECORATIONS => pot_decorations_codec()
            .parse(ops, input)
            .map_owned(DataComponentValue::PotDecorations),
        DataComponentTypeId::RARITY => {
            codec::string_codec::<Ops>()
                .parse(ops, input)
                .flat_map(|s| match Rarity::from_serialized_name(&s) {
                    Some(r) => DataResult::success(DataComponentValue::Rarity(r)),
                    None => DataResult::error(format!("Unknown rarity: {s}")),
                })
        }
        DataComponentTypeId::CUSTOM_DATA => {
            let tag = ops.convert_to(&NbtOps::instance(), input);
            match tag {
                Tag::Compound(c) => DataResult::success(DataComponentValue::CustomData(c)),
                _ => DataResult::error("Not a compound tag for minecraft:custom_data"),
            }
        }
        DataComponentTypeId::CONTAINER => item_container_contents_codec::<Ops>()
            .parse(ops, input)
            .map_owned(DataComponentValue::Container),
        DataComponentTypeId::BUNDLE_CONTENTS => bundle_contents_codec::<Ops>()
            .parse(ops, input)
            .map_owned(DataComponentValue::BundleContents),
        DataComponentTypeId::CHARGED_PROJECTILES => charged_projectiles_codec::<Ops>()
            .parse(ops, input)
            .map_owned(DataComponentValue::ChargedProjectiles),
        DataComponentTypeId::BEES => {
            let nbt_ops = NbtOps::instance();
            ops.get_stream(input).flat_map(|items| {
                let mut bees = Vec::with_capacity(items.len());
                for item in items {
                    match ops.convert_to(&nbt_ops, &item) {
                        Tag::Compound(c) => bees.push(c),
                        _ => return DataResult::error("Expected compound tag in minecraft:bees"),
                    }
                }
                DataResult::success(DataComponentValue::Bees(bees))
            })
        }
        _ => {
            if TypeId::of::<Ops>() == TypeId::of::<JsonOps>() {
                let json = ops.convert_to(&JsonOps::new(false), input);
                DataResult::success(DataComponentValue::RawJson(json))
            } else {
                let tag = ops.convert_to(&NbtOps::instance(), input);
                DataResult::success(DataComponentValue::RawNbt(tag))
            }
        }
    }
}
