use super::evidence::{self, Checkpoint};
use crate::{
    Error,
    mutate::{self, TamperKind},
};
use rivet_nbt::tag::Tag;
use rivet_registry::core::ChunkPos;
use rivet_world::chunk::status::ChunkStatus;
use serde_json::Value;
use std::collections::BTreeSet;

#[derive(Debug)]
pub(super) struct Difference {
    pub pos: ChunkPos,
    pub stage: ChunkStatus,
    pub detail: String,
    pub refused: bool,
}

fn field_difference(left: &Value, right: &Value, path: &str) -> Option<String> {
    if left == right {
        return None;
    }
    match (left, right) {
        (Value::Object(a), Value::Object(b)) => {
            let keys: BTreeSet<_> = a.keys().chain(b.keys()).collect();
            for key in keys {
                let next = format!("{path}.{key}");
                match (a.get(key), b.get(key)) {
                    (Some(x), Some(y)) => {
                        if let Some(diff) = field_difference(x, y, &next) {
                            return Some(diff);
                        }
                    }
                    (None, _) => return Some(format!("field={next} unexpected")),
                    _ => return Some(format!("field={next} missing")),
                }
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            for (i, (x, y)) in a.iter().zip(b).enumerate() {
                if let Some(diff) = field_difference(x, y, &format!("{path}[{i}]")) {
                    return Some(diff);
                }
            }
            return Some(format!(
                "field={path}.length expected={} actual={}",
                a.len(),
                b.len()
            ));
        }
        _ => {}
    }
    Some(format!("field={path} expected={left} actual={right}"))
}

// Compare serialized encounter order too. A semantic map comparison alone
// misses an NBT order drift detected by the #54 byte digest.
fn nbt_path(left: &Tag, right: &Tag, path: &str) -> Option<String> {
    match (left, right) {
        (Tag::Compound(a), Tag::Compound(b)) => {
            for ((key, x), (other, y)) in a.tags.iter().zip(&b.tags) {
                if key != other {
                    return Some(format!("{path}.key({key}/{other})"));
                }
                if let Some(found) = nbt_path(x, y, &format!("{path}.{key}")) {
                    return Some(found);
                }
            }
            (a.tags.len() != b.tags.len()).then(|| format!("{path}.length"))
        }
        (Tag::List(a), Tag::List(b)) => {
            for (index, (x, y)) in a.list.iter().zip(&b.list).enumerate() {
                if let Some(found) = nbt_path(x, y, &format!("{path}[{index}]")) {
                    return Some(found);
                }
            }
            (a.list.len() != b.list.len()).then(|| format!("{path}.length"))
        }
        _ => (left != right).then(|| path.to_owned()),
    }
}

fn difference(left: &Checkpoint, right: &Checkpoint) -> Result<Option<String>, Error> {
    if let Some(error) = &right.error {
        return Ok(Some(format!(
            "field=error dependency=({},{}) at={} reason={}",
            error.x, error.z, error.stage, error.message
        )));
    }
    if let Some(diff) = field_difference(&left.fields, &right.fields, "fields") {
        return Ok(Some(diff));
    }
    if left.stage == ChunkStatus::Full {
        let (Some(a), Some(b)) = (&left.full, &right.full) else {
            return Err(Error::Gate(format!("missing FULL bytes for {}", left.pos)));
        };
        if a.hash != b.hash || a.bytes != b.bytes {
            let x = Tag::Compound(mutate::parse_payload(&a.bytes).map_err(Error::Gate)?);
            let y = Tag::Compound(mutate::parse_payload(&b.bytes).map_err(Error::Gate)?);
            let path = nbt_path(&x, &y, "payload").unwrap_or_else(|| "payload.bytes".into());
            return Ok(Some(format!(
                "field={path} xxh3_64 expected={} actual={}",
                a.hash, b.hash
            )));
        }
    }
    Ok(None)
}

pub(super) fn compare(
    expected: &[Checkpoint],
    actual: &[Checkpoint],
) -> Result<Vec<Difference>, Error> {
    if expected.is_empty() || expected.len() != actual.len() {
        return Err(Error::Gate(format!(
            "Stage A closure expected={} actual={}",
            expected.len(),
            actual.len()
        )));
    }
    let mut differences = Vec::new();
    for (left, right) in expected.iter().zip(actual) {
        if left.error.is_some() || left.pos != right.pos || left.stage != right.stage {
            return Err(Error::Gate(format!(
                "invalid reference or mismatched key at {} {:?}",
                left.pos, left.stage
            )));
        }
        if let Some(detail) = difference(left, right)? {
            differences.push(Difference {
                pos: left.pos,
                stage: left.stage,
                detail,
                refused: right.error.is_some(),
            });
        }
    }
    Ok(differences)
}

/// Exercise the real comparison on independently produced twin evidence.
/// The saved-byte control must detect a changed field even while all Rivet
/// FULL requests still refuse at an earlier dependency.
pub(super) fn controls(seed: i64, paper: &[Checkpoint], twin: &[Checkpoint]) -> Result<(), Error> {
    let mut changed = twin.to_vec();
    let row = changed
        .iter_mut()
        .find(|row| row.stage == ChunkStatus::Noise)
        .ok_or_else(|| Error::Gate("missing NOISE control".into()))?;
    let pos = row.pos;
    let blocks = row.fields["blocks"]
        .as_str()
        .ok_or_else(|| Error::Gate("missing blocks digest".into()))?;
    let mut digest = blocks.to_owned();
    if digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(Error::Gate("malformed blocks digest".into()));
    }
    digest.replace_range(0..1, if blocks.starts_with('0') { "1" } else { "0" });
    row.fields["blocks"] = Value::String(digest);
    let differences = compare(paper, &changed)?;
    if !matches!(&differences[..], [d] if d.pos == pos && d.stage == ChunkStatus::Noise && d.detail.starts_with("field=fields.blocks "))
    {
        return Err(Error::Gate(format!(
            "NOISE tamper control failed: {differences:?}"
        )));
    }
    let mut changed = twin.to_vec();
    let row = changed
        .iter_mut()
        .find(|row| row.stage == ChunkStatus::Full)
        .ok_or_else(|| Error::Gate("missing FULL control".into()))?;
    let pos = row.pos;
    let original = row
        .full
        .as_ref()
        .ok_or_else(|| Error::Gate("missing FULL bytes".into()))?;
    let bytes = mutate::tamper(&original.bytes, TamperKind::Block).map_err(Error::Gate)?;
    row.full = Some(evidence::full(seed, pos, &bytes)?);
    let differences = compare(paper, &changed)?;
    if !matches!(&differences[..], [d] if d.pos == pos && d.stage == ChunkStatus::Full
        && d.detail.contains(".block_states.") && d.detail.contains("xxh3_64"))
    {
        return Err(Error::Gate(format!(
            "FULL tamper control failed: {differences:?}"
        )));
    }
    changed.pop();
    if compare(paper, &changed).is_ok() {
        return Err(Error::Gate("missing row tamper accepted".into()));
    }
    println!(
        "seed={seed} tamper controls detected NOISE blocks, FULL block_states and missing row"
    );
    Ok(())
}
