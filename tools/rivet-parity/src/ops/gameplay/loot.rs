//! `loot.roll`: every vanilla loot table over 16 seeds with fixed, documented
//! `LootParams`.
//!
//! Request `{table, seed, luck, entity, block}`. Paper builds the `LootParams`
//! from the table's own context-key set (the Java op documents each key's value):
//! ORIGIN (0.5, 64, 0.5), `luck`, a tool chosen by the set, BLOCK_STATE = the
//! default state of `block`, THIS_ENTITY / TARGET_ENTITY (where the set requires
//! them) = a fresh `entity` created in an unconstructed `ServerLevel`, DAMAGE_SOURCE
//! = generic with no attacker; no killer player is supplied. The answer is the
//! ordered item stacks as SNBT.
//!
//! `entity` is the last path segment of the table (scanning towards the front)
//! that names an entity type, else a pig; `block` is `minecraft:<path>` of a
//! `blocks/<path>` table when that is a block, else stone.
//!
//! The Rust side answers the `blocks/*` tables only: `rivet_world::block::drops`
//! parses and evaluates block loot tables (`BlockLootTable`, the `BLOCK` parameter
//! set). Every other table (chests, entities, gameplay, fishing, ...) needs loot
//! functions, conditions and entity/level context that are not ported, so those
//! cells are unported. The block tables run with the oracle's context: the default
//! state of `block`, a diamond pickaxe, luck 1.0, no explosion radius, no block
//! entity, over `LegacyRandomSource(seed)` (`RandomSource.create(seed)`). As in
//! the Java op, `ItemStack.OPTIONAL_CODEC` encodes empty stacks as `{}` and
//! non-empty stacks with their component patch relative to the item prototype.

use std::collections::BTreeMap;
use std::fs;
use std::sync::OnceLock;

use rivet_nbt::nbt_ops::NbtOps;
use rivet_nbt::string_tag_visitor::StringTagVisitor;
use rivet_registry::block_state::BlockState;
use rivet_registry::generated::blocks::{BLOCK_BY_NAME, BlockId};
use rivet_registry::generated::registries::ENTITY_TYPE_BY_NAME;
use rivet_registry::world::phys::Vec3;
use rivet_serialization::JsonOps;
use rivet_util::random::LegacyRandomSource;
use rivet_world::block::drops::{
    BlockDropContext, BlockDropStack, BlockLootTable, ToolKind, ToolStack, ToolTier,
};
use rivet_world::item::{
    DataComponentTypeId, ItemId, ItemStack, decode_component_value, item_stack_optional_codec,
};
use serde_json::{Map, Value, json};

use super::super::compare::Outcome;
use super::{SEEDS, data, integer, line, string};

/// The luck every roll runs with (`LootParams.Builder.withLuck`).
pub const LUCK: f64 = 1.0;

fn entity_for(path: &str) -> String {
    path.split('/')
        .rev()
        .map(|segment| format!("minecraft:{segment}"))
        .find(|name| ENTITY_TYPE_BY_NAME.contains_key(name.as_str()))
        .unwrap_or_else(|| "minecraft:pig".into())
}

fn block_for(path: &str) -> String {
    path.strip_prefix("blocks/")
        .map(|block| format!("minecraft:{block}"))
        .filter(|name| BLOCK_BY_NAME.contains_key(name.as_str()))
        .unwrap_or_else(|| "minecraft:stone".into())
}

pub fn emit() -> String {
    let mut out = String::new();
    for table in &data().loot_tables {
        let path = table.strip_prefix("minecraft:").unwrap_or(table);
        for seed in SEEDS {
            out += &line(
                &format!("{table}#{seed}"),
                vec![
                    ("table", json!(table)),
                    ("seed", json!(seed)),
                    ("luck", json!(LUCK)),
                    ("entity", json!(entity_for(path))),
                    ("block", json!(block_for(path))),
                ],
            );
        }
    }
    out
}

/// The documents of every `minecraft:blocks/*` loot table (`harvest_gameplay.py`).
fn block_tables() -> &'static BTreeMap<String, Value> {
    static TABLES: OnceLock<BTreeMap<String, Value>> = OnceLock::new();
    TABLES.get_or_init(|| {
        let path = super::super::ops_dir().join("corpus-src/block-loot-tables.json");
        let text = fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
        serde_json::from_str(&text)
            .unwrap_or_else(|e| panic!("{} is not JSON: {e}", path.display()))
    })
}

/// The stack as the oracle's stack codec prints it.
fn stack_snbt(drop: &BlockDropStack) -> Option<Value> {
    let mut stack = ItemStack::with_count(ItemId::from_name(&drop.item_id)?, drop.count);
    for (name, value) in &drop.components {
        let key = DataComponentTypeId::from_name(name)?;
        let decoded = decode_component_value(key, &JsonOps::INSTANCE, value);
        stack.set(key, decoded.result()?.clone());
    }
    let encoded = item_stack_optional_codec::<NbtOps>().encode_start(&NbtOps::instance(), &stack);
    Some(Value::String(StringTagVisitor::to_string(
        encoded.result()?,
    )))
}

fn block_roll(request: &Map<String, Value>) -> Result<Vec<BlockDropStack>, Outcome> {
    let table = string(request, "table")?;
    let block = string(request, "block")?;
    let seed = integer(request, "seed")?;
    if !table.starts_with("minecraft:blocks/") {
        return Err(Outcome::Unported(
            "only the blocks/* loot tables have a Rust evaluator (rivet_world::block::drops); chest, entity, gameplay and fishing tables need loot functions, conditions and entity/level context that are not ported".into(),
        ));
    }
    // Every blocks/* document is required. Missing data or a rejected
    // vanilla table must surface as a mismatch against the Java answer.
    let document = block_tables().get(table).ok_or(Outcome::Rejected)?;
    let parsed = BlockLootTable::from_value(document).map_err(|_| Outcome::Rejected)?;
    let block = BlockId::from_name(block).ok_or(Outcome::Rejected)?;
    let luck = request
        .get("luck")
        .and_then(Value::as_f64)
        .ok_or_else(|| Outcome::Unavailable("request property 'luck' must be a number".into()))?;
    let context = BlockDropContext::at_origin(
        BlockState::of(block),
        Vec3::new(0.5, 64.0, 0.5),
        ToolStack::tool(ToolTier::Diamond, ToolKind::Pickaxe),
    )
    .with_luck(luck as f32);
    Ok(parsed.evaluate(&context, &mut LegacyRandomSource::new(seed)))
}

pub fn loot_roll(request: &Map<String, Value>) -> Outcome {
    let drops = match block_roll(request) {
        Ok(drops) => drops,
        Err(outcome) => return outcome,
    };
    let Some(items) = drops.iter().map(stack_snbt).collect::<Option<Vec<_>>>() else {
        return Outcome::Rejected;
    };
    let mut out = Map::new();
    out.insert("items".into(), Value::Array(items));
    Outcome::Accepted(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::{compare, load_fixtures, op_source, ops_dir};
    use rivet_registry::core::{BlockPos, GameType};
    use rivet_world::block::drops::{BlockBreakContext, resolve_block_break_with_table};

    // Exercise the spawn boundary with the table, tool and seed of an empty
    // Paper roll. A player break supplies THIS_ENTITY, so the complete list
    // can differ, but all returned stacks must be eligible to spawn.
    fn assert_spawnable_drops(request: &Map<String, Value>, id: &str) -> bool {
        let block = BlockId::from_name(request["block"].as_str().unwrap()).unwrap();
        let mut ctx = BlockBreakContext::for_player(
            GameType::Survival,
            BlockState::of(block),
            BlockPos::new(0, 64, 0),
            ToolStack::tool(ToolTier::Diamond, ToolKind::Pickaxe),
        );
        ctx.luck = request["luck"].as_f64().unwrap() as f32;
        let table = request["table"].as_str().unwrap();
        let parsed = BlockLootTable::from_value(&block_tables()[table]).unwrap();
        let mut random = LegacyRandomSource::new(request["seed"].as_i64().unwrap());
        let resolved = resolve_block_break_with_table(&ctx, Some(&parsed), &mut random);
        assert!(resolved.items.iter().all(|item| !item.is_empty()), "{id}");
        resolved.has_correct_tool_for_drops
    }

    /// The generic replay compares the encoded stacks. Check the raw drops
    /// too: ItemStack.set could otherwise hide a redundant prototype patch.
    #[test]
    fn all_block_loot_rolls_match_paper() {
        let fixture = load_fixtures(&ops_dir(), &op_source())
            .unwrap()
            .into_iter()
            .find(|fixture| fixture.op == "loot.roll")
            .unwrap();
        let exclusions = compare::load_exclusions(&ops_dir().join("exclusions.tsv")).unwrap();
        assert!(!exclusions.iter().any(|e| e.op == "loot.roll"));
        let mut block_count = 0;
        let mut empty_rolls_with_correct_tool = 0;
        for (entry, (id, recorded)) in fixture.corpus.iter().zip(&fixture.recorded) {
            let request = &entry.request;
            let table = request["table"].as_str().unwrap();
            let result = block_roll(request);
            if !table.starts_with("minecraft:blocks/") {
                assert!(matches!(result, Err(Outcome::Unported(_))), "{id}");
                continue;
            }
            block_count += 1;
            let drops = result.unwrap_or_else(|error| panic!("{id}: {error:?}"));
            let Outcome::Accepted(answer) = recorded else {
                panic!("no recorded Paper answer for {id}");
            };
            let items = answer["items"].as_array().unwrap();
            assert_eq!(drops.len(), items.len(), "{id}");
            for (drop, expected) in drops.iter().zip(items) {
                assert_eq!(stack_snbt(drop).as_ref(), Some(expected), "{id}");
                let tag = crate::tag_parser_parse_compound(expected.as_str().unwrap()).unwrap();
                assert_eq!(drop.is_empty(), tag.is_empty(), "{id}");
                if tag.is_empty() {
                    empty_rolls_with_correct_tool +=
                        usize::from(assert_spawnable_drops(request, id));
                } else {
                    let patch = tag.get_compound_or_empty("components");
                    assert_eq!(drop.components.len(), patch.size(), "{id}");
                    assert!(
                        drop.components.keys().all(|name| patch.contains(name)),
                        "{id}"
                    );
                }
            }
        }
        assert!(block_count > 0 && empty_rolls_with_correct_tool > 0);
        assert_eq!(block_count, block_tables().len() * SEEDS.len());
        assert_eq!(fixture.declared, data().loot_tables.len() * SEEDS.len());
    }
}
