//! Persistent codecs for `net.minecraft.world.item.equipment.trim`.

use super::{HolderRef, TrimMaterial, core::synchronized_holder_codec, trim_material_direct_codec};
use rivet_registry::{Identifier, identifier::identifier_codec};
use rivet_serialization::record_builder::{self, RecordCodecBuilder};
use rivet_serialization::{Codec, DynamicOps, codec, map_codec};
use rivet_text::{Component, component_serialization};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
pub struct TrimPattern {
    pub asset_id: Identifier,
    pub description: Component,
    pub decal: bool,
}

pub fn trim_pattern_direct_codec<Ops: DynamicOps + 'static>() -> Arc<dyn Codec<TrimPattern, Ops>> {
    // ExtraCodecs.optionalAlwaysPresentFieldOf: optional on read, always
    // present on write, including the false default.
    let decal = map_codec::xmap(
        codec::optional_field("decal".to_owned(), codec::bool_codec(), false),
        Arc::new(|value| value.unwrap_or(false)),
        Arc::new(|value| Some(*value)),
    );
    record_builder::create(|instance| {
        instance
            .group(RecordCodecBuilder::of_named(
                Arc::new(|pattern: &TrimPattern| pattern.asset_id.clone()),
                "asset_id".to_owned(),
                identifier_codec(),
            ))
            .and(RecordCodecBuilder::of_named(
                Arc::new(|pattern: &TrimPattern| pattern.description.clone()),
                "description".to_owned(),
                component_serialization::codec(),
            ))
            .and(RecordCodecBuilder::of(
                Arc::new(|pattern: &TrimPattern| pattern.decal),
                decal,
            ))
            .apply(
                instance,
                Arc::new(|asset_id, description, decal| TrimPattern {
                    asset_id,
                    description,
                    decal,
                }),
            )
    })
}

#[derive(Clone, Debug, PartialEq)]
pub struct ArmorTrim {
    pub material: HolderRef<TrimMaterial>,
    pub pattern: HolderRef<TrimPattern>,
}

pub fn armor_trim_codec<Ops: DynamicOps + 'static>() -> Arc<dyn Codec<ArmorTrim, Ops>> {
    record_builder::create(|instance| {
        instance
            .group(RecordCodecBuilder::of_named(
                Arc::new(|trim: &ArmorTrim| trim.material.clone()),
                "material".to_owned(),
                synchronized_holder_codec("minecraft:trim_material", trim_material_direct_codec()),
            ))
            .and(RecordCodecBuilder::of_named(
                Arc::new(|trim: &ArmorTrim| trim.pattern.clone()),
                "pattern".to_owned(),
                synchronized_holder_codec("minecraft:trim_pattern", trim_pattern_direct_codec()),
            ))
            .apply(
                instance,
                Arc::new(|material, pattern| ArmorTrim { material, pattern }),
            )
    })
}
