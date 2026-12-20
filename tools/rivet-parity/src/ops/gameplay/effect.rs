//! `effect`: `MobEffect.createModifiers(amplifier)` for every mob effect.
//!
//! Request `{effect, amplifier}`; answer `{category, color, modifiers:[{attribute,
//! id, amount (f64 bits), operation}]}`. The Rust side is the table of
//! `rivet_world::effect::MobEffects` and `AttributeTemplate::create`.

use rivet_protocol::game::clientbound_update_attributes_packet::Operation;
use rivet_world::effect::{MobEffectCategory, MobEffectId, MobEffects};
use serde_json::{Map, Value, json};

use super::super::compare::Outcome;
use super::{f64_bits, integer, line, string};

/// The amplifiers every effect is asked for: both sides of zero, the vanilla
/// range's ends (0 and 255), powers of two and the `int` extremes where
/// `amplifier + 1` wraps.
pub const AMPLIFIERS: [i32; 13] = [-1, 0, 1, 2, 3, 4, 7, 15, 63, 127, 254, 255, i32::MAX];

pub fn emit() -> String {
    let mut out = String::new();
    for effect in MobEffectId::ALL {
        let name = format!("minecraft:{}", effect.path());
        for amplifier in AMPLIFIERS {
            out += &line(
                &format!("{name}#{amplifier}"),
                vec![("effect", json!(name)), ("amplifier", json!(amplifier))],
            );
        }
    }
    out
}

fn operation_name(operation: Operation) -> &'static str {
    match operation {
        Operation::AddValue => "add_value",
        Operation::AddMultipliedBase => "add_multiplied_base",
        Operation::AddMultipliedTotal => "add_multiplied_total",
    }
}

pub fn effect(request: &Map<String, Value>) -> Outcome {
    let (name, amplifier) = match (string(request, "effect"), integer(request, "amplifier")) {
        (Ok(name), Ok(amplifier)) => (name, amplifier),
        (Err(e), _) | (_, Err(e)) => return e,
    };
    let Ok(amplifier) = i32::try_from(amplifier) else {
        return Outcome::Unavailable("amplifier is not an int".into());
    };
    let Some(id) = MobEffectId::by_name(name) else {
        return Outcome::Unavailable(format!("effect {name} is not in the Rust registry"));
    };
    let def = &MobEffects::DEFS[id as usize];
    let modifiers: Vec<Value> = def
        .attribute_modifiers
        .iter()
        .map(|template| {
            let modifier = template.create(amplifier);
            json!({
                "attribute": template.attribute,
                "id": modifier.id.to_string(),
                "amount": f64_bits(modifier.amount),
                "operation": operation_name(modifier.operation),
            })
        })
        .collect();
    let mut result = Map::new();
    result.insert(
        "category".into(),
        json!(match def.category {
            MobEffectCategory::Beneficial => "beneficial",
            MobEffectCategory::Harmful => "harmful",
            MobEffectCategory::Neutral => "neutral",
        }),
    );
    result.insert("color".into(), json!(def.color()));
    result.insert("modifiers".into(), Value::Array(modifiers));
    Outcome::Accepted(result)
}

#[cfg(test)]
mod tests {
    use crate::ops::{check, compare, load_fixtures, op_source, ops_dir};
    use rivet_harness_common::closure::Status;

    /// The whole sweep, including the widened float amounts from #817, must
    /// compare bit-for-bit at every amplifier.
    #[test]
    fn all_effect_modifiers_match_paper_without_exclusions() {
        let exclusions = compare::load_exclusions(&ops_dir().join("exclusions.tsv")).unwrap();
        assert!(!exclusions.iter().any(|e| e.op == "effect"));
        let fixture = load_fixtures(&ops_dir(), &op_source())
            .unwrap()
            .into_iter()
            .find(|f| f.op == "effect")
            .unwrap();
        let rows = check(&[fixture], &[], None);
        let [row] = rows.as_slice() else {
            panic!("expected the effect row")
        };
        assert_eq!(row.status, Status::Pass, "{:?}", row.first);
        assert_eq!(row.closure.declared, 520);
        assert_eq!(row.closure.matched, row.closure.declared, "{}", row.closure);
        assert!(row.negative.as_ref().is_some_and(|v| v.passed()));
    }
}
