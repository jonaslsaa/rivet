//! Counterpart of StageAProbe.fields on live canonical generation state.
//! Hash bytes follow DataOutputStream (big endian, section then Y/Z/X).
use super::super::generated_world::GenerationChunkState;
use super::Result;
use rivet_registry::generated::biomes::BIOME_BY_ID;
use rivet_world::{
    chunk::status::ChunkStatus, levelgen::heightmap::Types,
    lighting::swmr_nibble_array::SwmrNibbleArray,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

fn identifier(hash: &mut Sha256, value: &str) -> Result<()> {
    // Registry identifiers are ASCII, so writeUTF is a u16 byte length
    // followed by the identifier itself.
    if !value.is_ascii() || value.contains('\0') {
        return Err(format!("invalid registry identifier {value:?}").into());
    }
    hash.update(u16::try_from(value.len())?.to_be_bytes());
    hash.update(value.as_bytes());
    Ok(())
}

fn digest(hash: Sha256) -> Value {
    Value::String(format!("{:x}", hash.finalize()))
}

fn light(arrays: &[SwmrNibbleArray]) -> Value {
    let mut hash = Sha256::new();
    for array in arrays {
        if let Some(saved) = array.get_save_state() {
            hash.update(saved.state.to_i32().to_be_bytes());
            if let Some(bytes) = saved.data {
                hash.update(bytes);
            }
        } else {
            hash.update((-1_i32).to_be_bytes());
        }
    }
    digest(hash)
}

pub(super) fn fields(state: &GenerationChunkState) -> Result<Value> {
    let chunk = state.chunk();
    let stage = state.status();
    let mut fields = json!({"min_y": chunk.get_min_y(), "height": chunk.get_height()});
    if stage.is_or_after(ChunkStatus::StructureStarts) {
        let mut starts = BTreeMap::new();
        for (key, entry) in chunk.get_all_starts() {
            let start = entry.native()?;
            starts.insert(
                key.to_string(),
                json!([
                    start.is_valid(),
                    start.references(),
                    start.pieces().pieces().len()
                ]),
            );
        }
        fields["starts"] = json!(starts);
    }
    if stage.is_or_after(ChunkStatus::StructureReferences) {
        let mut references = BTreeMap::new();
        for (key, values) in chunk.get_all_references() {
            let mut ids: Vec<_> = values.iter().map(|&value| value as i64).collect();
            ids.sort_unstable();
            references.insert(key.to_string(), ids);
        }
        fields["references"] = json!(references);
    }
    if stage.is_or_after(ChunkStatus::Biomes) {
        let mut biomes = Sha256::new();
        for section in chunk.get_sections() {
            for y in 0..4 {
                for z in 0..4 {
                    for x in 0..4 {
                        let biome = section.get_noise_biome(x, y, z);
                        let name = BIOME_BY_ID
                            .get(biome.0 as usize)
                            .ok_or("unknown worldgen biome")?;
                        identifier(&mut biomes, name)?;
                    }
                }
            }
        }
        fields["biomes"] = digest(biomes);
    }
    if stage.is_or_after(ChunkStatus::Noise) {
        let mut blocks = Sha256::new();
        for section in chunk.get_sections() {
            for y in 0..16 {
                for z in 0..16 {
                    for x in 0..16 {
                        blocks.update(
                            i32::from(section.get_block_state(x, y, z).id().0).to_be_bytes(),
                        );
                    }
                }
            }
        }
        fields["blocks"] = digest(blocks);
        let mut heightmaps = BTreeMap::new();
        for ty in Types::all() {
            if let Some(map) = &chunk.heightmaps()[ty as usize] {
                let mut data = Sha256::new();
                for word in map.get_raw_data() {
                    data.update(word.to_be_bytes());
                }
                heightmaps.insert(ty.serialization_key(), digest(data));
            }
        }
        fields["heightmaps"] = json!(heightmaps);
        let mut offsets = Sha256::new();
        for section in chunk.get_post_processing() {
            offsets.update(i32::try_from(section.len())?.to_be_bytes());
            for offset in section {
                offsets.update(offset.to_be_bytes());
            }
        }
        fields["post_processing"] = digest(offsets);
    }
    if stage.is_or_after(ChunkStatus::Features) {
        let mut block_entities = BTreeMap::new();
        for pos in chunk
            .base()
            .block_entities()
            .keys()
            .chain(chunk.get_block_entity_nbts().keys())
        {
            let tag = chunk
                .get_block_entity_nbt_for_saving(pos)
                .ok_or("missing block entity")?;
            block_entities.insert(
                pos.as_long().to_string(),
                tag.get_string("id")
                    .ok_or("missing block entity id")?
                    .clone(),
            );
        }
        fields["block_entities"] = json!(block_entities);
        let mut entities = Sha256::new();
        for entity in chunk.get_entities() {
            identifier(
                &mut entities,
                entity.get_string("id").ok_or("missing entity id")?,
            )?;
            let pos = entity.get_list("Pos").ok_or("missing entity position")?;
            for axis in 0..3 {
                entities.update(
                    pos.get_double(axis)
                        .ok_or("missing entity coordinate")?
                        .to_be_bytes(),
                );
            }
        }
        fields["entities"] = digest(entities);
    }
    if stage.is_or_after(ChunkStatus::InitializeLight) {
        fields["light_correct"] = json!(chunk.is_light_correct());
        fields["block_light"] = light(chunk.block_nibbles());
        fields["sky_light"] = light(chunk.sky_nibbles());
    }
    Ok(fields)
}
