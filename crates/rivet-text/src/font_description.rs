//! Port of `net.minecraft.network.chat.FontDescription`.
//!
//! Only `FontDescription.Resource` can be encoded by `FontDescription.CODEC`.

use rivet_registry::{Identifier, identifier::identifier_codec};
use rivet_serialization::{Codec, DataResult, DynamicOps, codec};
use std::sync::Arc;

/// Port of `net.minecraft.network.chat.FontDescription`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FontDescription {
    /// `FontDescription.Resource(Identifier)` — the only reachable variant.
    Resource(Identifier),
}

impl FontDescription {
    /// `FontDescription.DEFAULT` — `Resource(Identifier.withDefaultNamespace
    /// ("default"))` = `"minecraft:default"`.
    ///
    /// A `const` is impossible (`Identifier` holds owned `String`s), so this is
    /// a constructor that always yields the same value; `Style.getFont()`
    /// returns the fallback when the style carries no explicit font.
    pub fn default_font() -> FontDescription {
        FontDescription::Resource(Identifier::with_default_namespace("default"))
    }
}

impl std::fmt::Display for FontDescription {
    /// `FontDescription.toString()` — Resource delegates to its Identifier.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FontDescription::Resource(id) => write!(f, "{}", id),
        }
    }
}

/// `FontDescription.CODEC` — `Identifier.CODEC.flatComapMap(Resource::new, ...)`.
/// Encodes a Resource to its identifier string; non-Resource variants would
/// error with `"Unsupported font description type: ..."` (unreachable here).
pub fn font_description_codec<Ops: DynamicOps + 'static>() -> Arc<dyn Codec<FontDescription, Ops>> {
    codec::flat_comap_map(
        identifier_codec(),
        Arc::new(|id: &Identifier| FontDescription::Resource(id.clone())),
        Arc::new(|fd: &FontDescription| match fd {
            FontDescription::Resource(id) => DataResult::success(id.clone()),
        }),
    )
}
