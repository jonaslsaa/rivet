//! Persistent fields of the banner pattern and decorated pot item components.
//! A pattern holder either names a registered pattern or carries its inline
//! (asset_id, translation_key) pair.

use std::sync::Arc;

use rivet_registry::{Identifier, identifier::identifier_codec};
use rivet_serialization::record_builder::{self, RecordCodecBuilder};
use rivet_serialization::{Codec, DynamicOps, codec, extra_codecs};

use super::{HolderRef, core::synchronized_holder_codec};
use crate::item::{ItemId, item_id::item_by_name_codec};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct BannerLayer {
    pub pattern: HolderRef<(Identifier, String)>,
    pub color: &'static str,
}

/// DyeColor.CODEC uses serialized names, or enum ordinals with compressed maps.
fn color_codec<Ops: DynamicOps + 'static>() -> Arc<dyn Codec<&'static str, Ops>> {
    const COLORS: [&str; 16] = [
        "white",
        "orange",
        "magenta",
        "light_blue",
        "yellow",
        "lime",
        "pink",
        "gray",
        "light_gray",
        "cyan",
        "purple",
        "blue",
        "brown",
        "green",
        "red",
        "black",
    ];
    extra_codecs::or_compressed(
        codec::string_resolver(
            Arc::new(|name| COLORS.contains(name).then(|| name.to_string())),
            Arc::new(|name| COLORS.iter().copied().find(|&value| value == name)),
        ),
        extra_codecs::id_resolver_codec(
            Arc::new(|name| {
                COLORS
                    .iter()
                    .position(|v| v == name)
                    .map_or(-1, |i| i as i32)
            }),
            Arc::new(|i| COLORS.get(i as usize).copied()),
            -1,
        ),
    )
}

pub fn banner_patterns_codec<Ops: DynamicOps + 'static>() -> Arc<dyn Codec<Vec<BannerLayer>, Ops>> {
    let direct = record_builder::create::<(Identifier, String), Ops>(|instance| {
        instance
            .group(RecordCodecBuilder::of_named(
                Arc::new(|pattern: &(Identifier, String)| pattern.0.clone()),
                "asset_id".to_owned(),
                identifier_codec(),
            ))
            .and(RecordCodecBuilder::of_named(
                Arc::new(|pattern: &(Identifier, String)| pattern.1.clone()),
                "translation_key".to_owned(),
                codec::string_codec(),
            ))
            .apply(
                instance,
                Arc::new(|asset_id, translation_key| (asset_id, translation_key)),
            )
    });
    codec::list(record_builder::create(|instance| {
        instance
            .group(RecordCodecBuilder::of_named(
                Arc::new(|layer: &BannerLayer| layer.pattern.clone()),
                "pattern".to_owned(),
                synchronized_holder_codec("minecraft:banner_pattern", direct),
            ))
            .and(RecordCodecBuilder::of_named(
                Arc::new(|layer: &BannerLayer| layer.color),
                "color".to_owned(),
                color_codec(),
            ))
            .apply(
                instance,
                Arc::new(|pattern, color| BannerLayer { pattern, color }),
            )
    }))
}

/// PotDecorations.CODEC reads up to four faces in back/left/right/front
/// order. Missing faces and bricks both denote an undecorated face.
pub fn pot_decorations_codec<Ops: DynamicOps + 'static>() -> Arc<dyn Codec<[Option<ItemId>; 4], Ops>>
{
    let brick = ItemId::from_name("minecraft:brick").expect("registered brick");
    codec::xmap(
        codec::list_with_range(item_by_name_codec(), 0, 4),
        Arc::new(move |items| {
            std::array::from_fn(|i| items.get(i).copied().filter(|item| *item != brick))
        }),
        Arc::new(move |faces| faces.map(|face| face.unwrap_or(brick)).to_vec()),
    )
}
