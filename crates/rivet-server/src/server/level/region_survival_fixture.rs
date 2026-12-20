//! Replay RegionSurvivalProbe on real FEATURES chunk palettes. The candidate
//! is distinct from the state at its target. Missing light data means a
//! pre-LIGHT proto chunk. Completed light uses Paper's published nibbles,
//! without substituting a block-only light level for raw brightness.

use super::level_chunk::{BiomeId, StateId, StructureKey, container_factory, state_flags};
use super::world_gen_region::{GenerationChunkHolderView, OwnedProtoHolder, WorldGenRegion};
use rivet_registry::access::RegistryAccess;
use rivet_registry::biome_id::BiomeId as RegistryBiomeId;
use rivet_registry::block_state::BlockState;
use rivet_registry::core::{BlockPos, ChunkPos};
use rivet_registry::generated::block_states::BLOCK_STATE_COUNT;
use rivet_registry::generated::blocks::BlockId;
use rivet_registry::holder::Holder;
use rivet_util::StaticCache2D;
use rivet_world::biome::fixed_biome_source::FixedBiomeSource;
use rivet_world::block::blocks::Blocks;
use rivet_world::chunk::proto_chunk::ProtoChunk;
use rivet_world::chunk::status::{ChunkStatus, GENERATION_PYRAMID};
use rivet_world::chunk::upgrade_data::UpgradeData;
use rivet_world::fluid::FluidState;
use rivet_world::level::WorldGenLevel;
use rivet_world::level::height_accessor::{LevelHeightAccessor, create};
use rivet_world::lighting::swmr_nibble_array::SwmrNibbleArray;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

type Region = WorldGenRegion<'static, StateId, BiomeId, StructureKey>;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq)]
#[serde(deny_unknown_fields)]
struct Light {
    block: i32,
    sky: i32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    total: usize,
    block: String,
    state: u16,
    pos: [i32; 3],
    // Absolute x, y, z, global state ID, fluid ID and amount.
    cells: Vec<(i32, i32, i32, u16, u16, u8)>,
    light: Option<Light>,
    raw: i32,
    survives: bool,
}

fn cases() -> Vec<Case> {
    let data =
        include_str!("../../../../../tools/rivet-oracle/fixtures/region-survival/cases.jsonl");
    let manifest: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../tools/rivet-oracle/fixtures/region-survival/manifest.json"
    ))
    .unwrap();
    let captured = &manifest["captured"][0];
    assert_eq!(captured["path"], "cases.jsonl");
    assert_eq!(captured["bytes"], data.len());
    assert_eq!(captured["sha256"], format!("{:x}", Sha256::digest(data)));
    let mut seen = HashSet::new();
    let cases: Vec<Case> = data
        .lines()
        .map(|line| {
            assert!(seen.insert(line), "duplicate Paper case: {line}");
            serde_json::from_str(line).unwrap()
        })
        .collect();
    assert!(!cases.is_empty(), "empty Paper survival corpus");
    assert!(cases.iter().all(|case| case.total == cases.len()));
    cases
}

fn region(pos: &BlockPos, light: Option<Light>) -> Region {
    let height = create(-64, 384);
    let factory = container_factory();
    let void_air = BlockState::of(BlockId::from_name("minecraft:void_air").unwrap());
    let cache = StaticCache2D::create(0, 0, 1, &|x, z| {
        let mut chunk = ProtoChunk::new(
            ChunkPos::new(x, z),
            UpgradeData::empty(height.get_sections_count() as usize),
            height,
            &factory,
            None,
            Blocks::AIR.default_block_state().id(),
            void_air.id(),
            &|id| state_flags(*id),
        );
        chunk.set_persisted_status(ChunkStatus::Carvers);
        if let Some(light) = light
            && x == pos.get_x() >> 4
            && z == pos.get_z() >> 4
        {
            let section = ((pos.get_y() >> 4) - height.get_min_section_y() + 1) as usize;
            let publish = |original: &[SwmrNibbleArray], value| {
                let mut nibbles = original.to_vec();
                let mut nibble = SwmrNibbleArray::new();
                nibble.set(pos.get_x(), pos.get_y(), pos.get_z(), value);
                nibble.update_visible();
                nibbles[section] = nibble;
                nibbles
            };
            chunk.set_block_nibbles(publish(chunk.block_nibbles(), light.block));
            chunk.set_sky_nibbles(publish(chunk.sky_nibbles(), light.sky));
            chunk.set_persisted_status(ChunkStatus::Light);
            chunk.set_light_correct(true);
        }
        Box::new(OwnedProtoHolder::new(chunk))
            as Box<dyn GenerationChunkHolderView<StateId, BiomeId, StructureKey>>
    });
    let plains = RegistryBiomeId::from_name("minecraft:plains").unwrap();
    WorldGenRegion::new(
        cache,
        ChunkPos::new(0, 0),
        GENERATION_PYRAMID
            .get_step_to(ChunkStatus::Features)
            .clone(),
        0,
        height.get_min_y(),
        height.get_height(),
        63,
        Arc::new(FixedBiomeSource::new(Holder::direct(plains))),
        RegistryAccess::empty(),
    )
}

fn state(id: u16) -> BlockState {
    assert!(id < BLOCK_STATE_COUNT, "invalid Paper state ID {id}");
    BlockState::new(StateId(id))
}

fn check_case(region: &mut Region, pos: &BlockPos, case: &Case) {
    let candidate = state(case.state);
    assert_eq!(candidate.block().name(), case.block);
    assert!(!case.cells.is_empty());
    for &(x, y, z, id, fluid_id, amount) in &case.cells {
        let at = BlockPos::new(x, y, z);
        assert!(region.set_block(&at, state(id), 16, 512));
        let placed = region.get_block_state(&at);
        assert_eq!(placed, state(id), "{case:?}");
        let fluid = FluidState::from_block(placed).unwrap();
        assert_eq!(
            (fluid.id().id(), fluid.amount()),
            (fluid_id, amount),
            "{case:?}"
        );
    }
    let chunk = region.get_chunk(pos.get_x() >> 4, pos.get_z() >> 4);
    assert_eq!(chunk.is_light_correct(), case.light.is_some());
    if case.light.is_some() {
        assert_eq!(region.get_raw_brightness(pos), Some(case.raw), "{case:?}");
    }
    assert_eq!(region.raw_brightness(pos), case.raw, "{case:?}");
    assert_eq!(
        region.can_survive(&candidate, pos),
        case.survives,
        "canSurvive mismatch: {case:?}"
    );
    for &(x, y, z, ..) in &case.cells {
        assert!(region.set_block(
            &BlockPos::new(x, y, z),
            Blocks::AIR.default_block_state(),
            16,
            512
        ));
    }
}

#[test]
fn region_can_survive_matches_paper() {
    let cases = cases();
    let mut regions = HashMap::new();
    let mut executed = 0;
    for case in &cases {
        let [x, y, z] = case.pos;
        let pos = BlockPos::new(x, y, z);
        let level = regions
            .entry((pos, case.light))
            .or_insert_with(|| region(&pos, case.light));
        check_case(level, &pos, case);
        executed += 1;
    }
    assert_eq!(executed, cases[0].total);
}

#[test]
#[should_panic(expected = "canSurvive mismatch")]
fn rejects_tampered_paper_result() {
    let mut case = cases()
        .into_iter()
        .find(|case| case.block == "minecraft:short_grass")
        .expect("Paper short grass control");
    let [x, y, z] = case.pos;
    let pos = BlockPos::new(x, y, z);
    case.survives = !case.survives;
    check_case(&mut region(&pos, case.light), &pos, &case);
}
