//! Persistent `net.minecraft.world.level.block.entity.PotDecorations`.

use crate::item::{ItemId, item_id::item_by_name_codec};
use rivet_serialization::{Codec, DynamicOps, codec};
use std::sync::Arc;

/// Back, left, right and front. Both missing entries and bricks mean a
/// blank face. Paper always writes the four faces in that order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct PotDecorations([Option<ItemId>; 4]);

impl PotDecorations {
    pub fn ordered(&self) -> [ItemId; 4] {
        let brick = ItemId::from_name("minecraft:brick").expect("registered brick");
        self.0.map(|item| item.unwrap_or(brick))
    }
}

pub fn pot_decorations_codec<Ops: DynamicOps + 'static>() -> Arc<dyn Codec<PotDecorations, Ops>> {
    let brick = ItemId::from_name("minecraft:brick").expect("registered brick");
    codec::xmap(
        codec::list_with_range(item_by_name_codec(), 0, 4),
        Arc::new(move |items| {
            PotDecorations(std::array::from_fn(|i| {
                items.get(i).copied().filter(|item| *item != brick)
            }))
        }),
        Arc::new(|decorations| decorations.ordered().to_vec()),
    )
}
