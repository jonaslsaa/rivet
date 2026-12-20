//! Persistent `BannerPattern` and `BannerPatternLayers.Layer` codecs.

use crate::item::components::{HolderRef, core::synchronized_holder_codec};
use crate::item::dye_color::DyeColor;
use rivet_registry::{Identifier, identifier::identifier_codec};
use rivet_serialization::record_builder::{self, RecordCodecBuilder};
use rivet_serialization::{Codec, DynamicOps, codec};
use rivet_util::string_representable;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct BannerPattern {
    pub asset_id: Identifier,
    pub translation_key: String,
}

fn banner_pattern_direct_codec<Ops: DynamicOps + 'static>() -> Arc<dyn Codec<BannerPattern, Ops>> {
    record_builder::create(|instance| {
        instance
            .group(RecordCodecBuilder::of_named(
                Arc::new(|p: &BannerPattern| p.asset_id.clone()),
                "asset_id".to_owned(),
                identifier_codec(),
            ))
            .and(RecordCodecBuilder::of_named(
                Arc::new(|p: &BannerPattern| p.translation_key.clone()),
                "translation_key".to_owned(),
                codec::string_codec(),
            ))
            .apply(
                instance,
                Arc::new(|asset_id, translation_key| BannerPattern {
                    asset_id,
                    translation_key,
                }),
            )
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Layer {
    pub pattern: HolderRef<BannerPattern>,
    pub color: DyeColor,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct BannerPatternLayers(pub Vec<Layer>);

pub fn banner_pattern_layers_codec<Ops: DynamicOps + 'static>()
-> Arc<dyn Codec<BannerPatternLayers, Ops>> {
    let layer = record_builder::create(|instance| {
        instance
            .group(RecordCodecBuilder::of_named(
                Arc::new(|layer: &Layer| layer.pattern.clone()),
                "pattern".to_owned(),
                synchronized_holder_codec(
                    "minecraft:banner_pattern",
                    banner_pattern_direct_codec(),
                ),
            ))
            .and(RecordCodecBuilder::of_named(
                Arc::new(|layer: &Layer| layer.color),
                "color".to_owned(),
                Arc::new(string_representable::from_enum(&DyeColor::VALUES)),
            ))
            .apply(
                instance,
                Arc::new(|pattern, color| Layer { pattern, color }),
            )
    });
    codec::xmap(
        codec::list(layer),
        Arc::new(|layers| BannerPatternLayers(layers.clone())),
        Arc::new(|layers| layers.0.clone()),
    )
}
