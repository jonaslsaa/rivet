//! Both producers are required to close the exact same stage-major matrix.
//! A requested status and the dependency status refusing it are distinct.
use crate::{
    Error,
    generated_full::read_stable_file_capped,
    hash_manifest::{self, CaptureProvenance, PayloadBytes},
    json, loaded_world, normalize_last_update,
};
use rivet_registry::core::ChunkPos;
use rivet_world::{
    chunk::{
        status::ChunkStatus,
        storage::{
            RegionFile, RegionFileStorage, RegionFileVersion, RegionStorageInfo,
            region_file_version::RegionFileReader,
        },
    },
    level::level::overworld,
};
use serde::Deserialize;
use serde_json::Value;
use std::path::Path;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Refusal {
    pub stage: String,
    pub x: i32,
    pub z: i32,
    pub message: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    seed: i64,
    x: i32,
    z: i32,
    stage: String,
    fields: Option<Value>,
    error: Option<Refusal>,
}

#[derive(Clone, Debug)]
pub(super) struct Full {
    pub hash: String,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug)]
pub(super) struct Checkpoint {
    pub pos: ChunkPos,
    pub stage: ChunkStatus,
    pub fields: Value,
    pub error: Option<Refusal>,
    pub full: Option<Full>,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Producer {
    Paper,
    Rivet,
}

/// Require independently obtained, uncompressed region bytes. The reader
/// cannot create or repair a region and the version must match the contract.
fn paper_payload(run: &Path, pos: ChunkPos) -> Result<Vec<u8>, Error> {
    let dir = loaded_world::overworld_region_dir(&run.join("world"));
    let path = dir.join(RegionFileStorage::get_region_file_name(pos.x(), pos.z()));
    let mut region = RegionFile::open_read_only(
        RegionStorageInfo::new("world".into(), overworld(), "region".into(), true),
        path,
        dir,
        RegionFileVersion::VERSION_NONE,
    )?;
    let stream = region.get_chunk_data_input_stream(&pos)?;
    region.close()?;
    match stream {
        Some(RegionFileReader::Identity(bytes)) => Ok(bytes.into_inner()),
        Some(_) => Err(Error::Gate(format!(
            "Paper FULL {pos} has unexpected compression"
        ))),
        None => Err(Error::Gate(format!("Paper FULL {pos} missing from region"))),
    }
}

fn rivet_payload(run: &Path, pos: ChunkPos) -> Result<Vec<u8>, Error> {
    let path = run
        .join("payloads/chunk/overworld")
        .join(format!("{}.{}", pos.get_region_x(), pos.get_region_z()))
        .join(format!("{}.{}.nbt", pos.x(), pos.z()));
    read_stable_file_capped(
        &path,
        "Stage A saved chunk",
        hash_manifest::MAX_PAYLOAD_BYTES as u64,
    )
}

/// The #54 digest is over the entire serialized NBT, including ordering.
/// Validate root coordinates, FULL structure and light data before credit.
pub(super) fn full(seed: i64, pos: ChunkPos, bytes: &[u8]) -> Result<Full, Error> {
    let normalized = normalize_last_update(bytes)
        .map_err(Error::Gate)?
        .ok_or_else(|| Error::Gate(format!("FULL {pos} missing LastUpdate")))?;
    let payload = PayloadBytes {
        cx: pos.x(),
        cz: pos.z(),
        dim: "overworld".into(),
        region: format!("{}.{}", pos.get_region_x(), pos.get_region_z()),
        bytes: normalized,
    };
    let provenance = CaptureProvenance::default();
    let manifest = hash_manifest::build_from_payload_bytes_with(
        std::slice::from_ref(&payload),
        &seed.to_string(),
        &provenance.level_type,
        &provenance,
    )
    .map_err(Error::Gate)?;
    let entry = manifest
        .full_entry("overworld", pos.x(), pos.z())
        .ok_or_else(|| Error::Gate(format!("missing FULL status at {pos}")))?;
    Ok(Full {
        hash: entry.xxh3_64.clone(),
        bytes: payload.bytes,
    })
}

fn checkpoints(
    seed: i64,
    matrix: &[ChunkPos],
    input: &str,
    side: Producer,
) -> Result<Vec<Checkpoint>, Error> {
    let mut lines = input.lines();
    let mut rows = Vec::new();
    for stage in ChunkStatus::ALL {
        for &pos in matrix {
            let label = format!(
                "seed={seed} chunk={pos} stage={}",
                stage.serialization_name()
            );
            let line = lines
                .next()
                .ok_or_else(|| Error::Gate(format!("missing {label}")))?;
            let row: Row = json::from_slice(line.as_bytes())
                .map_err(|e| Error::Gate(format!("{label}: {e}")))?;
            if (row.seed, row.x, row.z, row.stage.as_str())
                != (seed, pos.x(), pos.z(), stage.serialization_name())
            {
                return Err(Error::Gate(format!(
                    "expected {label}, got seed={} chunk=({}, {}) stage={}",
                    row.seed, row.x, row.z, row.stage
                )));
            }
            match (&row.fields, &row.error) {
                (Some(Value::Object(fields)), None) if !fields.is_empty() => {}
                (None, Some(error))
                    if side == Producer::Rivet
                        && !error.message.trim().is_empty()
                        && ChunkStatus::from_identifier(&error.stage).is_some_and(|status| {
                            status.serialization_name() == error.stage && status.is_or_before(stage)
                        }) => {}
                _ => {
                    return Err(Error::Gate(format!(
                        "invalid fields or refusal for {label}"
                    )));
                }
            }
            rows.push(Checkpoint {
                pos,
                stage,
                fields: row.fields.unwrap_or_default(),
                error: row.error,
                full: None,
            });
        }
    }
    if rows.is_empty() || lines.next().is_some() {
        return Err(Error::Gate("empty or extra Stage A checkpoints".into()));
    }
    Ok(rows)
}

pub(super) fn read(
    run: &Path,
    seed: i64,
    matrix: &[ChunkPos],
    side: Producer,
) -> Result<Vec<Checkpoint>, Error> {
    let path = run.join("stage-a.jsonl");
    let input = read_stable_file_capped(&path, "Stage A checkpoints", 16 * 1024 * 1024)?;
    let text = std::str::from_utf8(&input).map_err(|e| Error::Gate(e.to_string()))?;
    let mut rows = checkpoints(seed, matrix, text, side)?;
    for row in &mut rows {
        if row.stage == ChunkStatus::Full && row.error.is_none() {
            let bytes = match side {
                Producer::Paper => paper_payload(run, row.pos)?,
                Producer::Rivet => rivet_payload(run, row.pos)?,
            };
            row.full = Some(full(seed, row.pos, &bytes)?);
        }
    }
    Ok(rows)
}
