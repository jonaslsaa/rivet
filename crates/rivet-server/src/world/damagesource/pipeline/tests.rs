//! Replay Paper's Player → LivingEntity damage event, timers and combat state.
//! Regenerate with `python3 tools/rivet-oracle/damage-pipeline/regen.py --check`.

use super::*;
use crate::world::damagesource::DamageSources;
use rivet_registry::Identifier;
use rivet_util::random::LegacyRandomSource;
use rivet_world::enchantment::{EnchantableItemStack, helper};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

const ROWS: &str =
    include_str!("../../../../../../tools/rivet-oracle/fixtures/damage-pipeline/hurt.jsonl");
const MANIFEST: &str =
    include_str!("../../../../../../tools/rivet-oracle/fixtures/damage-pipeline/manifest.json");
const PROBE: &str =
    include_str!("../../../../../../tools/rivet-oracle/src/java/DamagePipelineProbe.java");

#[derive(Debug, Deserialize, Eq, Hash, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Input {
    victim: String,
    source: String,
    breach: Option<i32>,
    difficulty: String,
    raw: String,
    armor: i32,
    initial_health: String,
    initial_absorption: String,
    initial_time: i32,
    initial_hurt_time: i32,
    initial_last_hurt: String,
}

#[derive(Deserialize)]
struct Row {
    input: Input,
    result: Value,
}

fn float(hex: &str) -> f32 {
    f32::from_bits(u32::from_str_radix(hex.strip_prefix("0x").unwrap(), 16).unwrap())
}

fn bits(value: f32) -> Value {
    // Float.floatToIntBits canonicalizes NaNs, preserving signed zeros.
    let canonical = if value.is_nan() { f32::NAN } else { value };
    json!(format!("0x{:08x}", canonical.to_bits()))
}

fn damage_source(input: &Input) -> DamageSource {
    let sources = DamageSources::new();
    let attacker = DamageEntityRef::player(1, "probe1", false);
    let mut random = LegacyRandomSource::new(42);
    match input.source.as_str() {
        "explosion" => sources.explosion(None, None),
        "generic" => sources.generic(),
        "mob" => sources.mob_attack(DamageEntityRef::living(2, "Zombie")),
        "thrown" => sources.thrown(DamageEntityRef::non_living(3, "Snowball"), Some(attacker)),
        "melee" => {
            let level = input.breach.unwrap();
            if level == 0 {
                return sources.player_attack(attacker);
            }
            let mut mace = EnchantableItemStack::new(Identifier::parse("minecraft:mace"), None);
            helper::update_enchantments(
                &mut mace,
                |m| m.set(Identifier::parse("minecraft:breach"), level),
                true,
            );
            sources.player_attack(attacker.with_weapon_item(&mace, &mut random))
        }
        "arrow" | "unarmed_arrow" => {
            let mut arrow = DamageEntityRef::non_living(4, "Arrow");
            if input.source == "arrow" {
                let bow = EnchantableItemStack::new(Identifier::parse("minecraft:bow"), None);
                arrow = arrow.with_weapon_item(&bow, &mut random);
            }
            sources.arrow(arrow, Some(attacker))
        }
        other => panic!("unknown probe source {other}"),
    }
}

fn replay(input: &Input) -> Value {
    let ctx = HurtContext {
        difficulty: match input.difficulty.as_str() {
            "peaceful" => Difficulty::Peaceful,
            "easy" => Difficulty::Easy,
            "normal" => Difficulty::Normal,
            "hard" => Difficulty::Hard,
            other => panic!("unknown difficulty {other}"),
        },
        is_player_victim: input.victim == "player",
        is_server_player_victim: input.victim == "server_player",
        armor: input.armor as f32,
        ..Default::default()
    };
    let mut state = DamagePipelineState::new(float(&input.initial_health));
    state.set_absorption_amount(float(&input.initial_absorption));
    state.invulnerable_time = input.initial_time;
    state.hurt_time = input.initial_hurt_time;
    state.last_hurt = float(&input.initial_last_hurt);
    let source = damage_source(input);
    let raw = float(&input.raw);
    let mut result = json!({"hasWeapon": source.weapon_armor_effectiveness_delta().is_some()});
    // Only ProbePlayer intercepts the dry-run argument. This includes hits that
    // fall out of hurtServer during the subsequent cooldown check.
    if input.victim == "player"
        && let Ok(amount) = state.damage_before_blocking(&source, raw, &ctx)
    {
        result["beforeBlocking"] = bits(amount);
    }
    let outcome = state.hurt_server(source, raw, &ctx);
    result["success"] = json!(matches!(outcome, HurtOutcome::Damaged { .. }));
    match outcome {
        HurtOutcome::Damaged { modifiers, .. }
        | HurtOutcome::Rejected(HurtRejection::ZeroDamage(modifiers)) => {
            result["base"] = bits(modifiers.base);
            result["invulnerability"] = bits(modifiers.invulnerability_reduction);
            result["armorDelta"] = bits(modifiers.armor);
            result["absorptionDelta"] = bits(modifiers.absorption);
            result["finalDamage"] = bits(modifiers.final_damage);
        }
        HurtOutcome::Rejected(
            HurtRejection::PeacefulDifficulty | HurtRejection::InvulnerabilityCooldown,
        ) => {}
        other => panic!("unexpected rejection for {input:?}: {other:?}"),
    }
    result["health"] = bits(state.health);
    result["absorption"] = bits(state.absorption_amount);
    result["invulnerableTime"] = json!(state.invulnerable_time);
    result["hurtTime"] = json!(state.hurt_time);
    result["lastHurt"] = bits(state.last_hurt);
    result["entries"] = json!(state.combat_tracker.entries().len());
    result
}

fn first_mismatch(rows: &[Row]) -> Option<(usize, Value)> {
    rows.iter().enumerate().find_map(|(index, row)| {
        let observed = replay(&row.input);
        (observed != row.result).then_some((index, observed))
    })
}

#[test]
fn paper_hurt_server_matches_damage_events_timers_and_combat_entries() {
    let manifest: Value = serde_json::from_str(MANIFEST).unwrap();
    assert_eq!(manifest["paper"], "26.2@0a99345");
    assert_eq!(
        manifest["source_sha256"],
        format!("{:x}", Sha256::digest(PROBE))
    );
    assert_eq!(
        manifest["output_sha256"],
        format!("{:x}", Sha256::digest(ROWS))
    );
    let mut rows: Vec<Row> = ROWS
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(rows.len(), 202);
    assert_eq!(manifest["rows"], rows.len());
    assert_eq!(
        rows.iter().map(|r| &r.input).collect::<HashSet<_>>().len(),
        rows.len()
    );
    if let Some((index, observed)) = first_mismatch(&rows) {
        let row = &rows[index];
        panic!(
            "row {} {:?}\nPaper {}\nRivet {observed}",
            index + 1,
            row.input,
            row.result
        );
    }

    // Flip one bit of a real hard-difficulty hit in memory. The replay must
    // name that row even though the lethal hit's final health is identical.
    let index = rows
        .iter()
        .position(|row| {
            row.input.difficulty == "hard"
                && row.input.source == "explosion"
                && float(&row.input.raw) == f32::INFINITY
        })
        .unwrap();
    let base = float(rows[index].result["base"].as_str().unwrap());
    rows[index].result["base"] = bits(f32::from_bits(base.to_bits() ^ 1));
    assert_eq!(first_mismatch(&rows).map(|(i, _)| i), Some(index));
}
