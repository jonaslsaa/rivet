//! Port of `net.minecraft.network.chat.ComponentContents`.
//!
//! Java models contents as an interface with a `codec()` returning the
//! concrete `MapCodec<? extends ComponentContents>`; the Rust port models the
//! closed set of this slice's contents as an enum with a visitor surface and a
//! per-variant `MapCodec` lookup used by `ComponentSerialization`'s dispatch.
//!
//! Java's `visit` returns `Optional<T>` and stops at the first `Some`; the
//! port's `visit_content`/`visit_styled` take the consumer as `&mut dyn FnMut`,
//! returning `Option<T>` exactly like Java. `resolve` (translation/selector
//! resolution) is issue #92 scope and not part of this slice.

use crate::contents::{
    KeybindContents, NbtContents, PlainTextContents, ScoreContents, SelectorContents,
    TranslatableContents,
};
use crate::style::Style;
use rivet_serialization::codec::Codec;
use rivet_serialization::dynamic_ops::DynamicOps;
use rivet_serialization::map_codec::MapCodec;
use std::sync::Arc;

/// Port of `net.minecraft.network.chat.ComponentContents`.
#[derive(Clone, Debug, PartialEq)]
pub enum ComponentContents {
    /// `PlainTextContents` — a literal string or the `EMPTY` singleton.
    PlainText(PlainTextContents),
    /// `TranslatableContents` — a translation key + args.
    Translatable(TranslatableContents),
    /// `KeybindContents` — a keybind name.
    Keybind(KeybindContents),
    /// `ScoreContents` — a scoreboard objective read.
    Score(ScoreContents),
    /// `SelectorContents` — an entity selector (source + separator).
    Selector(SelectorContents),
    /// `NbtContents` — an NBT path and the source to resolve it against.
    Nbt(NbtContents),
}

impl ComponentContents {
    /// `ComponentContents.visit(FormattedText.ContentConsumer<T>)`.
    ///
    /// Calls `output` with the plain text this contents contributes, returning
    /// the consumer's short-circuit value if it returns `Some`. Contents that
    /// resolve asynchronously (translatable/keybind/score) contribute nothing.
    pub fn visit_content<T>(&self, output: &mut dyn FnMut(&str) -> Option<T>) -> Option<T> {
        match self {
            ComponentContents::PlainText(c) => c.visit_content(output),
            ComponentContents::Translatable(c) => c.visit_content(output),
            ComponentContents::Keybind(c) => c.visit_content(output),
            ComponentContents::Score(c) => c.visit_content(output),
            ComponentContents::Selector(c) => c.visit_content(output),
            ComponentContents::Nbt(_) => None,
        }
    }

    /// `ComponentContents.visit(FormattedText.StyledContentConsumer<T>,
    /// Style)`.
    pub fn visit_styled<T>(
        &self,
        output: &mut dyn FnMut(&Style, &str) -> Option<T>,
        style: &Style,
    ) -> Option<T> {
        match self {
            ComponentContents::PlainText(c) => c.visit_styled(output, style),
            ComponentContents::Translatable(c) => c.visit_styled(output, style),
            ComponentContents::Keybind(c) => c.visit_styled(output, style),
            ComponentContents::Score(c) => c.visit_styled(output, style),
            ComponentContents::Selector(c) => c.visit_styled(output, style),
            ComponentContents::Nbt(_) => None,
        }
    }

    /// `ComponentContents.codec()` — the `MapCodec<? extends ComponentContents>`
    /// for this variant, used by the dispatch in `ComponentSerialization`.
    /// `top` is the enclosing `ComponentSerialization.CODEC` (Java's static
    /// singleton); contents whose codec recurses into `Component` (translatable
    /// args, selector separator) reuse it rather than building a fresh
    /// recursive graph per use.
    pub fn codec<Ops: DynamicOps + 'static>(
        &self,
        top: Arc<dyn Codec<crate::Component, Ops>>,
    ) -> Arc<dyn MapCodec<ComponentContents, Ops>> {
        match self {
            ComponentContents::PlainText(_) => PlainTextContents::map_codec(),
            ComponentContents::Translatable(_) => TranslatableContents::map_codec(top.clone()),
            ComponentContents::Keybind(_) => KeybindContents::map_codec(),
            ComponentContents::Score(_) => ScoreContents::map_codec(),
            ComponentContents::Selector(_) => SelectorContents::map_codec(top),
            ComponentContents::Nbt(_) => NbtContents::map_codec(top),
        }
    }
}

impl std::fmt::Display for ComponentContents {
    /// `ComponentContents.toString()` — the concrete type's `toString` (used
    /// by `Component.toString`).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ComponentContents::PlainText(c) => write!(f, "{}", c),
            ComponentContents::Translatable(c) => write!(f, "{}", c),
            ComponentContents::Keybind(c) => write!(f, "{}", c),
            ComponentContents::Score(c) => write!(f, "{}", c),
            ComponentContents::Selector(c) => write!(f, "{}", c),
            ComponentContents::Nbt(c) => write!(f, "{c}"),
        }
    }
}
