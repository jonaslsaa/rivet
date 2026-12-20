//! Decode-time command syntax checks used by CompilableString.codec.
//! CompilableString compares and encodes its original source, so the persistent
//! component model only needs the source after successful compilation.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use rivet_brigadier::{ImmutableStringReader, StringReader};
use rivet_util::mth::Uuid;

use super::snbt_predicate::compound;
use rivet_registry::{Identifier, core::GameType, generated::registries::ENTITY_TYPE_BY_NAME};
use rivet_serialization::{Codec, DataResult, DynamicOps, codec};

fn compilable<Ops: DynamicOps + 'static>(
    name: &'static str,
    parse: fn(&mut StringReader) -> Option<()>,
) -> Arc<dyn Codec<String, Ops>> {
    codec::comap_flat_map(
        codec::string_codec(),
        Arc::new(move |source: &String| {
            let mut reader = StringReader::new(source);
            if parse(&mut reader).is_some() && !reader.can_read() {
                DataResult::success(source.clone())
            } else {
                DataResult::error(format!("Invalid {name}: {source}"))
            }
        }),
        Arc::new(Clone::clone),
    )
}

pub(super) fn selector_codec<Ops: DynamicOps + 'static>() -> Arc<dyn Codec<String, Ops>> {
    compilable("selector", selector)
}

pub(super) fn block_pos_codec<Ops: DynamicOps + 'static>() -> Arc<dyn Codec<String, Ops>> {
    compilable("coordinates path", block_pos)
}

pub(super) fn nbt_path_codec<Ops: DynamicOps + 'static>() -> Arc<dyn Codec<String, Ops>> {
    compilable("NBT path", nbt_path)
}

pub(super) fn take(reader: &mut StringReader, c: char) -> bool {
    if reader.can_read() && reader.peek() == c {
        reader.skip();
        true
    } else {
        false
    }
}

/// BlockPosArgument uses LocalCoordinates for a leading caret, otherwise
/// WorldCoordinates.parseInt. Relative offsets in either form are doubles.
fn block_pos(reader: &mut StringReader) -> Option<()> {
    let local = reader.can_read() && reader.peek() == '^';
    for axis in 0..3 {
        if axis > 0 {
            reader.expect(' ').ok()?;
        }
        if !reader.can_read() || local != (reader.peek() == '^') {
            return None;
        }
        let relative = take(reader, if local { '^' } else { '~' });
        if reader.can_read() && reader.peek() != ' ' {
            if relative {
                reader.read_double().ok()?;
            } else {
                reader.read_int().ok()?;
            }
        }
    }
    Some(())
}

/// NbtPathArgument.parse and parseNode. A compound is only a standalone
/// match at the root, after a named child or inside an array match.
fn nbt_path(reader: &mut StringReader) -> Option<()> {
    while reader.can_read() && reader.peek() != ' ' {
        match reader.peek() {
            '[' => {
                reader.skip();
                if !take(reader, ']') {
                    if reader.can_read() && reader.peek() == '{' {
                        compound(reader)?;
                    } else {
                        reader.read_int().ok()?;
                    }
                    reader.expect(']').ok()?;
                }
            }
            '{' if reader.get_cursor() == 0 => compound(reader)?,
            _ => {
                if StringReader::is_quoted_string_start(reader.peek()) {
                    if reader.read_string().ok()?.is_empty() {
                        return None;
                    }
                } else {
                    let start = reader.get_cursor();
                    while reader.can_read()
                        && !matches!(
                            reader.peek(),
                            ' ' | '"' | '\'' | '[' | ']' | '.' | '{' | '}'
                        )
                    {
                        reader.read();
                    }
                    if reader.get_cursor() == start {
                        return None;
                    }
                }
                if reader.can_read() && reader.peek() == '{' {
                    compound(reader)?;
                }
            }
        }
        if reader.can_read() && !matches!(reader.peek(), ' ' | '[' | '{') {
            reader.expect('.').ok()?;
        }
    }
    Some(())
}

/// EntitySelectorParser.parseNameOrUUID accepts the variable-width hex
/// sections of Java UUID.fromString as well as names up to 16 UTF-16 units.
fn name_or_uuid(reader: &mut StringReader) -> Option<()> {
    let name = reader.read_string().ok()?;
    if (1..=16).contains(&name.encode_utf16().count()) {
        return Some(());
    }
    Uuid::from_string(&name).ok().map(drop)
}

fn selector(reader: &mut StringReader) -> Option<()> {
    if !take(reader, '@') {
        return name_or_uuid(reader);
    }
    if !reader.can_read() {
        return None;
    }
    let kind = reader.read();
    if !matches!(kind, 'a' | 'e' | 'n' | 'p' | 'r' | 's') {
        return None;
    }
    if !take(reader, '[') {
        return Some(());
    }
    let mut options = SelectorOptions::default();
    reader.skip_whitespace();
    while reader.can_read() && reader.peek() != ']' {
        reader.skip_whitespace();
        let key = reader.read_string().ok()?;
        reader.skip_whitespace();
        reader.expect('=').ok()?;
        reader.skip_whitespace();
        options.parse(reader, kind, key)?;
        reader.skip_whitespace();
        if !take(reader, ',') {
            break;
        }
    }
    reader.expect(']').ok()
}

#[derive(Default)]
struct SelectorOptions {
    // InvertableSetOptionState: an option can be a single positive
    // element or any number of negated elements and distinct type tags.
    multiple: HashMap<String, bool>,
    type_tags: HashSet<Identifier>,
}

impl SelectorOptions {
    fn parse(&mut self, reader: &mut StringReader, kind: char, key: String) -> Option<()> {
        let invertible = matches!(key.as_str(), "type" | "name" | "team" | "gamemode");
        let inverted = (invertible || matches!(key.as_str(), "tag" | "nbt" | "predicate"))
            && take(reader, '!');
        reader.skip_whitespace();
        let tag = key == "type" && take(reader, '#');
        reader.skip_whitespace();
        if !matches!(key.as_str(), "tag" | "predicate" | "nbt") {
            let multiple = inverted || tag;
            if let Some(previous) = self.multiple.insert(key.clone(), multiple)
                && !(previous && multiple)
            {
                return None;
            }
        }
        match key.as_str() {
            "name" => {
                reader.read_string().ok()?;
            }
            "team" | "tag" => {
                reader.read_unquoted_string();
            }
            "type" => {
                let id = identifier(reader)?;
                if tag {
                    self.type_tags.insert(id).then_some(())?;
                } else {
                    ENTITY_TYPE_BY_NAME.get(id.to_string().as_str())?;
                }
            }
            "gamemode" => {
                GameType::by_name_or(&reader.read_unquoted_string(), None)?;
            }
            "x" | "y" | "z" | "dx" | "dy" | "dz" => {
                reader.read_double().ok()?;
            }
            "distance" => bounds::<f64>(reader, true, false)?,
            "level" => bounds::<i32>(reader, true, false)?,
            "x_rotation" | "y_rotation" => bounds::<f32>(reader, false, true)?,
            "limit" if kind != 's' => {
                (reader.read_int().ok()? >= 1).then_some(())?;
            }
            "sort" if kind != 's' => match reader.read_unquoted_string().as_str() {
                "nearest" | "furthest" | "random" | "arbitrary" => (),
                _ => return None,
            },
            "nbt" => compound(reader)?,
            "predicate" => {
                identifier(reader)?;
            }
            "scores" => option_map(reader, false, |r| bounds::<i32>(r, false, false))?,
            "advancements" => option_map(reader, true, |r| {
                if r.can_read() && r.peek() == '{' {
                    option_map(r, false, |r| r.read_boolean().ok().map(drop))
                } else {
                    r.read_boolean().ok().map(drop)
                }
            })?,
            _ => return None,
        }
        Some(())
    }
}

fn identifier(reader: &mut StringReader) -> Option<Identifier> {
    let mut raw = String::new();
    while reader.can_read() && Identifier::is_allowed_in_identifier(reader.peek()) {
        raw.push(reader.read());
    }
    Identifier::by_separator_result(&raw, ':').ok()
}

/// MinMaxBounds.Bounds.fromReader. Rotations can wrap through zero.
fn bounds<T: std::str::FromStr + Default + PartialOrd>(
    reader: &mut StringReader,
    nonnegative: bool,
    wrap: bool,
) -> Option<()> {
    let mut number = String::new();
    while reader.can_read() && StringReader::is_allowed_number(reader.peek()) {
        number.push(reader.read());
    }
    let (min, max) = number.split_once("..").unwrap_or((&number, ""));
    if min.is_empty() && max.is_empty() {
        return None;
    }
    let parse = |s: &str| {
        if s.is_empty() {
            Some(None)
        } else {
            let value = s.parse::<T>().ok()?;
            if nonnegative && value < T::default() {
                return None;
            }
            Some(Some(value))
        }
    };
    let min = parse(min)?;
    let max = parse(max)?;
    if !wrap
        && let (Some(min), Some(max)) = (min, max)
        && min > max
    {
        return None;
    }
    Some(())
}

fn option_map(
    reader: &mut StringReader,
    resource_keys: bool,
    value: fn(&mut StringReader) -> Option<()>,
) -> Option<()> {
    reader.expect('{').ok()?;
    reader.skip_whitespace();
    while reader.can_read() && reader.peek() != '}' {
        reader.skip_whitespace();
        if resource_keys {
            identifier(reader)?;
        } else {
            reader.read_unquoted_string();
        }
        reader.skip_whitespace();
        reader.expect('=').ok()?;
        reader.skip_whitespace();
        value(reader)?;
        reader.skip_whitespace();
        take(reader, ',');
    }
    reader.expect('}').ok()
}
