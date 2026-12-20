//! Persistent codecs for `NbtContents` and `contents.data.DataSources`.
//! Resolution reads command state later. A component retains the original
//! command strings for encoding, including coordinate spelling and quoting.

use std::sync::Arc;

use rivet_registry::{Identifier, identifier::identifier_codec};
use rivet_serialization::{
    Codec, DataResult, DynamicOps, MapCodec, codec, extra_codecs, map_codec, record_builder,
};

use super::compilable::{block_pos_codec, nbt_path_codec, selector_codec};
use crate::component_serialization::create_legacy_component_matcher;
use crate::{Component, ComponentContents};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NbtSource {
    Entity(String),
    Block(String),
    Storage(Identifier),
}

impl NbtSource {
    fn type_name(&self) -> &'static str {
        match self {
            Self::Entity(_) => "entity",
            Self::Block(_) => "block",
            Self::Storage(_) => "storage",
        }
    }

    fn map_codec<Ops: DynamicOps + 'static>() -> Arc<dyn MapCodec<Self, Ops>> {
        let types = extra_codecs::LateBoundIdMapper::new();
        let entity = map_codec::xmap(
            codec::field_of(selector_codec(), "entity".to_string()),
            Arc::new(|selector: &String| Self::Entity(selector.clone())),
            Arc::new(|source: &Self| match source {
                Self::Entity(selector) => selector.clone(),
                _ => unreachable!("entity codec for {source:?}"),
            }),
        );
        let block = map_codec::xmap(
            codec::field_of(block_pos_codec(), "block".to_string()),
            Arc::new(|position: &String| Self::Block(position.clone())),
            Arc::new(|source: &Self| match source {
                Self::Block(position) => position.clone(),
                _ => unreachable!("block codec for {source:?}"),
            }),
        );
        let storage = map_codec::xmap(
            codec::field_of(identifier_codec(), "storage".to_string()),
            Arc::new(|id: &Identifier| Self::Storage(id.clone())),
            Arc::new(|source: &Self| match source {
                Self::Storage(id) => id.clone(),
                _ => unreachable!("storage codec for {source:?}"),
            }),
        );
        // DataSources bootstraps in this order. An explicit source takes
        // precedence, even when an earlier field is a valid alternative.
        types.put("entity".to_string(), entity.clone());
        types.put("block".to_string(), block.clone());
        types.put("storage".to_string(), storage.clone());
        create_legacy_component_matcher(
            &types,
            "source",
            Self::type_name,
            Arc::new(move |source| match source {
                Self::Entity(_) => entity.clone(),
                Self::Block(_) => block.clone(),
                Self::Storage(_) => storage.clone(),
            }),
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct NbtContents {
    pub nbt_path: String,
    pub interpreting: bool,
    pub plain: bool,
    pub separator: Option<Box<Component>>,
    pub data_source: NbtSource,
}

impl NbtContents {
    pub fn map_codec<Ops: DynamicOps + 'static>(
        top: Arc<dyn Codec<Component, Ops>>,
    ) -> Arc<dyn MapCodec<ComponentContents, Ops>> {
        let fields = record_builder::map_codec(move |instance| {
            let path = map_codec::for_getter(
                codec::field_of(nbt_path_codec(), "nbt".to_string()),
                Arc::new(|c: &Self| c.nbt_path.clone()),
            );
            let interpret = map_codec::for_getter(
                codec::lenient_optional_field_of("interpret", codec::bool_codec(), false),
                Arc::new(|c: &Self| c.interpreting),
            );
            let plain = map_codec::for_getter(
                codec::lenient_optional_field_of("plain", codec::bool_codec(), false),
                Arc::new(|c: &Self| c.plain),
            );
            let separator = map_codec::for_getter(
                codec::optional_field("separator".to_string(), top, true),
                Arc::new(|c: &Self| c.separator.as_deref().cloned()),
            );
            let source = map_codec::for_getter(
                NbtSource::map_codec(),
                Arc::new(|c: &Self| c.data_source.clone()),
            );
            instance
                .group(path)
                .and(interpret)
                .and(plain)
                .and(separator)
                .and(source)
                .apply(
                    instance,
                    Arc::new(
                        |nbt_path, interpreting, plain, separator, data_source| Self {
                            nbt_path,
                            interpreting,
                            plain,
                            separator: separator.map(Box::new),
                            data_source,
                        },
                    ),
                )
        });
        let checked = map_codec::validate(
            fields,
            Arc::new(|c| {
                if c.interpreting && c.plain {
                    DataResult::error("'interpret' and 'plain' flags can't be both on")
                } else {
                    DataResult::success(c.clone())
                }
            }),
        );
        map_codec::xmap(
            checked,
            Arc::new(|c| ComponentContents::Nbt(c.clone())),
            Arc::new(|c| match c {
                ComponentContents::Nbt(inner) => inner.clone(),
                _ => unreachable!("NBT codec for non-NBT contents"),
            }),
        )
    }
}

impl std::fmt::Display for NbtContents {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "NbtContents[nbtPath={}, interpreting={}, plain={}, separator=",
            self.nbt_path, self.interpreting, self.plain
        )?;
        match &self.separator {
            Some(separator) => write!(f, "Optional[{separator}]")?,
            None => f.write_str("Optional.empty")?,
        }
        f.write_str(", dataSource=")?;
        match &self.data_source {
            NbtSource::Entity(selector) => write!(f, "EntityDataSource[selector={selector}]")?,
            NbtSource::Block(position) => write!(f, "BlockDataSource[coordinates={position}]")?,
            NbtSource::Storage(id) => write!(f, "storage={id}")?,
        }
        f.write_str("]")
    }
}
