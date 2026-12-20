//! Paper 26.2 `LootItemEntityPropertyCondition` and `LocationCheck` for the
//! BLOCK parameter set. The block at a location comes from the level, while
//! `LootItemBlockStatePropertyCondition` reads the original BLOCK_STATE.

use indexmap::IndexMap;
use rivet_registry::block_state::BlockState;
use rivet_registry::block_state_properties::BlockStateProperties;
use rivet_registry::block_state_property::{Property, PropertyValue};
use rivet_registry::core::{BlockPos, Direction};
use rivet_registry::generated::blocks::BlockId;
use rivet_registry::generated::registries::ENTITY_TYPE_BY_NAME;
use rivet_registry::generated::tags::{BLOCK_TAG_BY_NAME, ENTITY_TYPE_TAG_BY_NAME};
use rivet_registry::state_definition::StateDefinition;
use rivet_serialization::{JsonOps, codec};
use serde_json::{Map, Value};

use super::{BlockDropContext, LootTableError, optional_field, strip_minecraft_ns};
use crate::enchantment::LootContextEntityTarget;
use crate::item::components::{HolderSetRef, holder_set_ref_codec};
use crate::item::data_result_into;

fn object<'a>(value: &'a Value, name: &str) -> Result<&'a Map<String, Value>, LootTableError> {
    value
        .as_object()
        .ok_or_else(|| LootTableError::Schema(format!("{name} must be an object")))
}

/// Bind a homogeneous holder set to the pinned registry at decode time.
/// A missing key or tag is a codec failure, including inside an inverted condition.
fn holder_set<T>(
    value: &Value,
    resolve: impl Fn(&str) -> Option<T>,
    tag_members: impl Fn(&str) -> Option<&'static [&'static str]>,
) -> Result<Vec<T>, LootTableError> {
    let holders =
        data_result_into(holder_set_ref_codec::<JsonOps>().parse(&JsonOps::INSTANCE, value))
            .map_err(LootTableError::Schema)?;
    let entry = |key: &str| {
        resolve(key).ok_or_else(|| LootTableError::Schema(format!("unknown registry key '{key}'")))
    };
    match holders {
        HolderSetRef::Direct(ids) => ids.iter().map(|id| entry(&id.to_string())).collect(),
        HolderSetRef::Tag(tag) => tag_members(&tag.to_string())
            .ok_or_else(|| LootTableError::Schema(format!("unknown tag '#{tag}'")))?
            .iter()
            .copied()
            .map(entry)
            .collect(),
    }
}

/// A present EntityPredicate (even `{}`) always requires an entity. An
/// omitted predicate succeeds without testing the optional context parameter.
#[derive(Clone, PartialEq, Debug)]
pub struct EntityProperties {
    target: LootContextEntityTarget,
    predicate: Option<EntityPredicate>,
}

#[derive(Clone, PartialEq, Debug)]
struct EntityPredicate {
    types: Option<Vec<u16>>,
}

impl EntityProperties {
    pub(super) fn parse(obj: &Map<String, Value>) -> Result<Self, LootTableError> {
        let target = obj
            .get("entity")
            .and_then(Value::as_str)
            .filter(|name| !name.contains(':'))
            .and_then(LootContextEntityTarget::from_serialized_name)
            .ok_or_else(|| {
                LootTableError::Schema("entity_properties requires an entity target".into())
            })?;
        let predicate = optional_field(obj, "predicate")
            .map(EntityPredicate::parse)
            .transpose()?;
        Ok(Self { target, predicate })
    }

    pub(super) fn test(&self, ctx: &BlockDropContext) -> bool {
        let Some(predicate) = &self.predicate else {
            return true;
        };
        // THIS_ENTITY is the only entity parameter in LootContextParamSets.BLOCK.
        self.target == LootContextEntityTarget::This
            && ctx.this_entity.is_some_and(|entity| {
                predicate
                    .types
                    .as_ref()
                    .is_none_or(|types| types.contains(&entity.id()))
            })
    }
}

impl EntityPredicate {
    fn parse(value: &Value) -> Result<Self, LootTableError> {
        let mut types = None;
        for (name, value) in object(value, "entity predicate")? {
            if strip_minecraft_ns(name) != "entity_type" || types.is_some() {
                return Err(LootTableError::Schema(format!(
                    "unsupported or duplicate entity predicate '{name}'"
                )));
            }
            types = Some(holder_set(
                value,
                |name| ENTITY_TYPE_BY_NAME.get(name).copied(),
                |name| ENTITY_TYPE_TAG_BY_NAME.get(name).copied(),
            )?);
        }
        Ok(Self { types })
    }
}

/// `LocationCheck`, including the position and block subpredicates of
/// `LocationPredicate`. An omitted predicate only requires the BLOCK origin.
#[derive(Clone, PartialEq, Debug)]
pub struct LocationCheck {
    offset: BlockPos,
    position: [Bounds; 3],
    block: Option<BlockPredicate>,
}

impl LocationCheck {
    pub(super) fn parse(obj: &Map<String, Value>) -> Result<Self, LootTableError> {
        let offset = |key| {
            optional_field(obj, key).map_or(Ok(0), |v| {
                data_result_into(codec::int_codec::<JsonOps>().parse(&JsonOps::INSTANCE, v))
                    .map_err(LootTableError::Schema)
            })
        };
        let mut check = Self {
            offset: BlockPos::new(offset("offsetX")?, offset("offsetY")?, offset("offsetZ")?),
            position: [Bounds::default(); 3],
            block: None,
        };
        if let Some(predicate) = optional_field(obj, "predicate") {
            for (key, value) in object(predicate, "location predicate")? {
                if value.is_null() {
                    continue;
                }
                match key.as_str() {
                    "position" => {
                        let position = object(value, "position")?;
                        for (bounds, axis) in check.position.iter_mut().zip(["x", "y", "z"]) {
                            if let Some(value) = optional_field(position, axis) {
                                *bounds = Bounds::parse(value)?;
                            }
                        }
                    }
                    "block" => check.block = Some(BlockPredicate::parse(value)?),
                    "biomes" | "structures" | "dimension" | "smokey" | "light" | "fluid"
                    | "can_see_sky" => {
                        return Err(LootTableError::Schema(format!(
                            "unsupported location predicate '{key}'"
                        )));
                    }
                    // RecordCodecBuilder reads only the named fields.
                    _ => {}
                }
            }
        }
        Ok(check)
    }

    pub(super) fn test(&self, ctx: &BlockDropContext) -> bool {
        // Java adds the offsets before flooring, including at negative positions.
        let pos = ctx.origin.add_xyz(
            f64::from(self.offset.get_x()),
            f64::from(self.offset.get_y()),
            f64::from(self.offset.get_z()),
        );
        self.position
            .iter()
            .zip([pos.x, pos.y, pos.z])
            .all(|(bounds, x)| bounds.matches(x))
            && self.block.as_ref().is_none_or(|predicate| {
                let at = BlockPos::containing(pos.x, pos.y, pos.z);
                (ctx.get_block_state_if_loaded)(at).is_some_and(|state| predicate.matches(state))
            })
    }
}

/// Inclusive `MinMaxBounds.Doubles` for a position axis.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
struct Bounds {
    min: Option<f64>,
    max: Option<f64>,
}

impl Bounds {
    fn parse(value: &Value) -> Result<Self, LootTableError> {
        if let Some(bounds) = value.as_object() {
            let number = |v: &Value| {
                v.as_f64().ok_or_else(|| {
                    LootTableError::Schema("expected number for position bound".into())
                })
            };
            let min = optional_field(bounds, "min").map(number).transpose()?;
            let max = optional_field(bounds, "max").map(number).transpose()?;
            if min.zip(max).is_some_and(|(lo, hi)| lo > hi) {
                return Err(LootTableError::Schema("swapped position bounds".into()));
            }
            Ok(Self { min, max })
        } else {
            let exact = value.as_f64().ok_or_else(|| {
                LootTableError::Schema("expected number or range for position".into())
            })?;
            Ok(Self {
                min: Some(exact),
                max: Some(exact),
            })
        }
    }

    fn matches(&self, value: f64) -> bool {
        self.min.is_none_or(|min| value >= min) && self.max.is_none_or(|max| value <= max)
    }
}

/// The advancement BlockPredicate, evaluated only at loaded positions.
#[derive(Clone, PartialEq, Debug)]
struct BlockPredicate {
    blocks: Option<Vec<BlockId>>,
    state: StatePropertiesPredicate,
}

impl BlockPredicate {
    fn parse(value: &Value) -> Result<Self, LootTableError> {
        let predicate = object(value, "block predicate")?;
        for key in ["nbt", "components", "predicates"] {
            if optional_field(predicate, key).is_some() {
                return Err(LootTableError::Schema(format!(
                    "unsupported block predicate '{key}'"
                )));
            }
        }
        Ok(Self {
            blocks: optional_field(predicate, "blocks")
                .map(|value| {
                    holder_set(value, BlockId::from_name, |name| {
                        BLOCK_TAG_BY_NAME.get(name).copied()
                    })
                })
                .transpose()?,
            state: StatePropertiesPredicate::parse(optional_field(predicate, "state"))?,
        })
    }

    fn matches(&self, state: BlockState) -> bool {
        self.blocks
            .as_ref()
            .is_none_or(|blocks| blocks.contains(&state.block()))
            && self.state.matches(state)
    }
}

/// `StatePropertiesPredicate` is shared by the original state condition and
/// the block subpredicate of a location. Resolve names on the tested block.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct StatePropertiesPredicate(IndexMap<String, ValueMatcher>);

impl StatePropertiesPredicate {
    pub(super) fn parse(value: Option<&Value>) -> Result<Self, LootTableError> {
        let mut properties = IndexMap::new();
        if let Some(value) = value {
            for (name, matcher) in object(value, "state properties")? {
                properties.insert(name.clone(), ValueMatcher::parse(matcher)?);
            }
        }
        Ok(Self(properties))
    }

    pub(super) fn check_state(&self, block: BlockId) -> Result<(), LootTableError> {
        let definition = StateDefinition::for_block(block);
        for name in self.0.keys() {
            if definition.get_property(name).is_none() {
                return Err(LootTableError::Schema(format!(
                    "block {} has no property '{name}'",
                    block.name()
                )));
            }
        }
        Ok(())
    }

    pub(super) fn matches(&self, state: BlockState) -> bool {
        let definition = StateDefinition::for_block(state.block());
        self.0.iter().all(|(name, matcher)| {
            definition.get_property(name).is_some_and(|property| {
                state
                    .get_value(property)
                    .is_some_and(|actual| matcher.matches(property, actual))
            })
        })
    }
}

#[derive(Clone, PartialEq, Debug)]
enum ValueMatcher {
    Exact(String),
    Range {
        min: Option<String>,
        max: Option<String>,
    },
}

impl ValueMatcher {
    fn parse(value: &Value) -> Result<Self, LootTableError> {
        let string = |v: &Value| {
            v.as_str()
                .map(str::to_owned)
                .ok_or_else(|| LootTableError::Schema("expected string for property value".into()))
        };
        if let Some(bounds) = value.as_object() {
            Ok(Self::Range {
                min: optional_field(bounds, "min").map(string).transpose()?,
                max: optional_field(bounds, "max").map(string).transpose()?,
            })
        } else {
            Ok(Self::Exact(string(value)?))
        }
    }

    fn matches(&self, property: Property, actual: PropertyValue) -> bool {
        // Comparable.compareTo uses integer order, false < true (the reverse
        // of BooleanProperty's storage order), and enum declaration order.
        let compare = |s: &str| {
            let expected = property.get_value(s)?;
            Some(match (actual, expected) {
                (PropertyValue::Bool(a), PropertyValue::Bool(b)) => a.cmp(&b),
                (PropertyValue::Int(a), PropertyValue::Int(b)) => a.cmp(&b),
                // These two EnumProperty constructors supply an explicit
                // order that differs from Direction's declaration order.
                (PropertyValue::Enum(a), PropertyValue::Enum(b))
                    if matches!(
                        property,
                        BlockStateProperties::FACING | BlockStateProperties::VERTICAL_DIRECTION
                    ) =>
                {
                    let ordinal =
                        |name| Direction::VALUES.iter().position(|d| d.get_name() == name);
                    ordinal(a)?.cmp(&ordinal(b)?)
                }
                _ => property
                    .value_index(actual)?
                    .cmp(&property.value_index(expected)?),
            })
        };
        match self {
            Self::Exact(value) => property.get_value(value) == Some(actual),
            Self::Range { min, max } => {
                min.as_ref()
                    .is_none_or(|s| compare(s).is_some_and(|order| order.is_ge()))
                    && max
                        .as_ref()
                        .is_none_or(|s| compare(s).is_some_and(|order| order.is_le()))
            }
        }
    }
}
