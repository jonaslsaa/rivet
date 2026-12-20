//! Port of `net.minecraft.network.chat.contents` — the concrete
//! `ComponentContents` implementations and their MAP_CODECs.

mod compilable;
pub mod keybind;
pub mod nbt_contents;
pub mod plain_text;
pub mod score;
pub mod selector;
mod snbt_predicate;
pub mod translatable;

pub use keybind::KeybindContents;
pub use nbt_contents::{NbtContents, NbtSource};
pub use plain_text::PlainTextContents;
pub use score::{ScoreContents, ScoreName};
pub use selector::SelectorContents;
pub use translatable::{TranslatableArg, TranslatableContents};
