//! Port of `com.mojang.serialization.JsonOps` — `DynamicOps<serde_json::Value>`.
//!
//! Java's `JsonElement` (Gson) maps to `serde_json::Value`. `INSTANCE` is the
//! non-compressed ops; `COMPRESSED` has `compressMaps() == true` and additionally
//! tolerates numeric strings in `getNumberValue`, numbers in `getStringValue`,
//! and non-string primitive keys in `mergeToMap` (coerced via `getAsString`).
//!
//! Translation notes:
//! - Gson `JsonNull` is a singleton that DFU treats as Java `null` (absence)
//!   throughout `getMapValues`/`getStream`/etc. `serde_json::Value::Null` is a
//!   real value that cannot be dropped from a `Vec<Pair<Value, Value>>`, so it is
//!   retained there; the *absence* signal is only honored where `Option` can
//!   express it (`MapLike.get`/`get_string` return `None` for a `Null` value,
//!   matching Java's `getMap().get(key)` → `null`).
//! - Gson parses JSON numbers as `LazilyParsedNumber`. Integer reads truncate
//!   the decimal and keep low bits. Float and double reads parse the original
//!   digits directly at the requested precision.
//! - `createNumeric` stores Java's `Float.toString` or `Double.toString` as an
//!   `arbitrary_precision` number. This includes the lenient Gson tree writer's
//!   non-finite tokens and preserves signed zero and exponent spelling.
//! - `serde_json` is built with `preserve_order`, so `Value::Object` keeps
//!   insertion order like Gson's `LinkedTreeMap`.
//! - Java's `JsonOps` has no "pretty" variant in DFU 10.0.21 (`INSTANCE` and
//!   `COMPRESSED` only), so none is ported.
//! - Java's `JsonOps.listBuilder()` overrides the default with an
//!   `ArrayBuilder` (error text "Cannot append a list to not a list" and a
//!   `stable` lifecycle on build). This port uses the default `ListBuilder`
//!   (`mergeToList`, experimental lifecycle), which matches Java's *generic*
//!   `ListBuilder.Builder`; the deviation is limited to that error message and
//!   the build lifecycle, neither of which the DFU-mirroring tests assert.

use crate::data_result::DataResult;
use crate::dynamic_ops::{DynamicOps, MapLike, Pair, RecordBuilder};
use crate::lifecycle::Lifecycle;
use crate::number::Number;
use serde_json::Number as JsonNumber;
use serde_json::value::RawValue;
use serde_json::{Map, Value};
use std::collections::HashMap;

/// `JsonOps.INSTANCE` / `JsonOps.COMPRESSED` — a `DynamicOps` over
/// `serde_json::Value`, faithful to `com.mojang.serialization.JsonOps`.
#[derive(Debug, Clone, Copy, Default)]
pub struct JsonOps {
    compressed: bool,
}

impl JsonOps {
    /// `JsonOps.INSTANCE`.
    pub const INSTANCE: JsonOps = JsonOps { compressed: false };

    /// `JsonOps.COMPRESSED`.
    pub const COMPRESSED: JsonOps = JsonOps { compressed: true };

    /// `new JsonOps(compressed)`.
    pub fn new(compressed: bool) -> Self {
        JsonOps { compressed }
    }

    /// Parse codec input without losing the spelling of Gson's number tokens.
    /// Even with arbitrary precision, serde_json reads `-0` as integer zero
    /// and normalizes exponents. The sign matters for floating codecs, and
    /// the original token length matters at JsonReader's buffer limit.
    pub fn parse_json(input: &str) -> serde_json::Result<Value> {
        let mut value = serde_json::from_str(input)?;
        restore_number_tokens(input.trim_ascii(), &mut value)?;
        Ok(value)
    }
}

/// Only revisit subtrees where serde_json could have normalized a number.
/// The first parse has already validated all tokens and the nesting depth.
fn restore_number_tokens(text: &str, value: &mut Value) -> serde_json::Result<()> {
    if !text
        .as_bytes()
        .windows(2)
        .any(|pair| matches!(pair, [b'-', b'0'] | [b'0'..=b'9', b'e' | b'E']))
    {
        return Ok(());
    }
    match value {
        Value::Number(number) if matches!(text.as_bytes().first(), Some(b'-' | b'0'..=b'9')) => {
            *number = JsonNumber::from_string_unchecked(text.to_owned());
        }
        Value::Array(elements) => {
            let raw: Vec<&RawValue> = serde_json::from_str(text)?;
            for (element, token) in elements.iter_mut().zip(raw) {
                restore_number_tokens(token.get(), element)?;
            }
        }
        Value::Object(fields) => {
            let raw: HashMap<String, &RawValue> = serde_json::from_str(text)?;
            for (key, token) in raw {
                if let Some(field) = fields.get_mut(&key) {
                    restore_number_tokens(token.get(), field)?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

impl JsonOps {
    /// Resolve a `mergeToMap` key: string primitives always; other primitives
    /// (numbers/booleans) only when compressed — Java
    /// `key instanceof JsonPrimitive && (key.isString() || compressed)`,
    /// coerced via `getAsString()`.
    fn merge_key_string(&self, key: &Value) -> Option<String> {
        match key {
            Value::String(s) => Some(s.clone()),
            Value::Number(_) | Value::Bool(_) if self.compressed => Some(key.to_string()),
            _ => None,
        }
    }

    /// `getAsString()` for a primitive key — coerces strings, numbers and
    /// booleans to their string form (Gson `JsonElement.getAsString()`).
    /// Object/array/null keys are not valid map keys.
    fn primitive_key_string(key: &Value) -> Option<String> {
        match key {
            Value::String(s) => Some(s.clone()),
            Value::Number(_) | Value::Bool(_) => Some(key.to_string()),
            _ => None,
        }
    }
}

/// `MapLike<Value>` over a `serde_json::Map` (owns a clone so the box is
/// `'static`). `get` returns `None` for a `Null` value, mirroring Java's
/// `MapLike.get` → `null` for a `JsonNull` entry (absence).
#[derive(Debug)]
struct JsonMapLike {
    map: Map<String, Value>,
}

impl MapLike<Value> for JsonMapLike {
    fn get(&self, key: &Value) -> Option<Value> {
        let key = JsonOps::primitive_key_string(key)?;
        match self.map.get(&key) {
            Some(Value::Null) | None => None,
            Some(value) => Some(value.clone()),
        }
    }

    fn get_string(&self, key: &str) -> Option<Value> {
        match self.map.get(key) {
            Some(Value::Null) | None => None,
            Some(value) => Some(value.clone()),
        }
    }

    fn entries(&self) -> Vec<Pair<Value, Value>> {
        // Java `MapLike.entries()` keeps `JsonNull` values (only `getMapValues`
        // collapses them to null), so `Value::Null` is retained here.
        self.map
            .iter()
            .map(|(k, v)| Pair::of(Value::String(k.clone()), v.clone()))
            .collect()
    }
}

impl DynamicOps for JsonOps {
    type Output = Value;

    fn empty(&self) -> Value {
        Value::Null
    }

    fn empty_map(&self) -> Value {
        Value::Object(Map::new())
    }

    fn empty_list(&self) -> Value {
        Value::Array(Vec::new())
    }

    /// `convertTo(DynamicOps<U>, JsonElement)`.
    ///
    /// Java narrows the numeric value via `BigDecimal.longValueExact()`:
    /// byte/short/int/long when integral and in range, otherwise the double
    /// path (`(float) d == d` → float, else double).
    ///
    /// # Panics
    /// Like DFU, this conversion has no `DataResult` and propagates an invalid
    /// BigDecimal (e.g. an unsupported scale). Only `longValueExact`'s
    /// ArithmeticException selects the floating-point path.
    fn convert_to<U: DynamicOps>(&self, out_ops: &U, input: &Value) -> U::Output {
        match input {
            Value::Object(_) => self.convert_map(out_ops, input),
            Value::Array(_) => self.convert_list(out_ops, input),
            Value::Null => out_ops.empty(),
            Value::String(s) => out_ops.create_string(s.clone()),
            Value::Bool(b) => out_ops.create_boolean(*b),
            Value::Number(n) if !is_gson_number(n.as_str()) => out_ops.create_string(n.to_string()),
            Value::Number(n) => match exact_integral(n) {
                Some(l) => {
                    if l as i8 as i64 == l {
                        return out_ops.create_byte(l as i8);
                    }
                    if l as i16 as i64 == l {
                        return out_ops.create_short(l as i16);
                    }
                    if l as i32 as i64 == l {
                        return out_ops.create_int(l as i32);
                    }
                    out_ops.create_long(l)
                }
                None => {
                    let d = n.as_str().parse::<f64>().unwrap_or(f64::NAN);
                    if d as f32 as f64 == d {
                        out_ops.create_float(d as f32)
                    } else {
                        out_ops.create_double(d)
                    }
                }
            },
        }
    }

    fn get_number_value(&self, input: &Value) -> DataResult<Number> {
        match input {
            Value::Number(n) => match number_from_json(n) {
                Some(value) => DataResult::success(value),
                None => DataResult::error(format!("Not a number: {input}")),
            },
            Value::String(s) if self.compressed => match s.parse::<i32>() {
                // Java `Integer.parseInt` (not long) for the compressed
                // string form.
                Ok(v) => DataResult::success(Number::Int(v)),
                Err(e) => DataResult::error(format!("Not a number: {e} {input}")),
            },
            _ => DataResult::error(format!("Not a number: {input}")),
        }
    }

    fn get_float_value(&self, input: &Value) -> DataResult<f32> {
        match input {
            Value::Number(n) => parse_floating(n),
            _ => self.get_number_value(input).map(|n| n.float_value()),
        }
    }

    fn get_double_value(&self, input: &Value) -> DataResult<f64> {
        match input {
            Value::Number(n) => parse_floating(n),
            _ => self.get_number_value(input).map(|n| n.double_value()),
        }
    }

    fn create_numeric(&self, value: Number) -> Value {
        json_from_number(value)
    }

    fn create_byte(&self, value: i8) -> Value {
        Value::Number(JsonNumber::from(value))
    }

    fn create_short(&self, value: i16) -> Value {
        Value::Number(JsonNumber::from(value))
    }

    fn create_int(&self, value: i32) -> Value {
        Value::Number(JsonNumber::from(value))
    }

    fn create_long(&self, value: i64) -> Value {
        Value::Number(JsonNumber::from(value))
    }

    fn create_float(&self, value: f32) -> Value {
        json_from_number(Number::Float(value))
    }

    fn create_double(&self, value: f64) -> Value {
        json_from_number(Number::Double(value))
    }

    fn get_boolean_value(&self, input: &Value) -> DataResult<bool> {
        match input {
            Value::Bool(b) => DataResult::success(*b),
            _ => DataResult::error(format!("Not a boolean: {input}")),
        }
    }

    fn create_boolean(&self, value: bool) -> Value {
        Value::Bool(value)
    }

    fn get_string_value(&self, input: &Value) -> DataResult<String> {
        match input {
            Value::String(s) => DataResult::success(s.clone()),
            // Java: `isNumber() && compressed` → `input.getAsString()`.
            Value::Number(n) if self.compressed || !is_gson_number(n.as_str()) => {
                DataResult::success(input.to_string())
            }
            _ => DataResult::error(format!("Not a string: {input}")),
        }
    }

    fn create_string(&self, value: String) -> Value {
        Value::String(value)
    }

    fn merge_to_list(&self, list: &Value, value: Value) -> DataResult<Value> {
        if !matches!(list, Value::Array(_)) && *list != self.empty() {
            return DataResult::error_with_partial(
                format!("mergeToList called with not a list: {list}"),
                list.clone(),
            );
        }
        let mut result = match list {
            Value::Array(array) => array.clone(),
            _ => Vec::new(),
        };
        result.push(value);
        DataResult::success(Value::Array(result))
    }

    fn merge_to_list_many(&self, list: &Value, values: Vec<Value>) -> DataResult<Value> {
        if !matches!(list, Value::Array(_)) && *list != self.empty() {
            return DataResult::error_with_partial(
                format!("mergeToList called with not a list: {list}"),
                list.clone(),
            );
        }
        if values.is_empty() {
            return if *list == self.empty() {
                DataResult::success(self.empty_list())
            } else {
                DataResult::success(list.clone())
            };
        }
        let mut result = match list {
            Value::Array(array) => array.clone(),
            _ => Vec::new(),
        };
        result.extend(values);
        DataResult::success(Value::Array(result))
    }

    fn merge_to_map(&self, map: &Value, key: Value, value: Value) -> DataResult<Value> {
        if !matches!(map, Value::Object(_)) && *map != self.empty() {
            return DataResult::error_with_partial(
                format!("mergeToMap called with not a map: {map}"),
                map.clone(),
            );
        }
        let key = match self.merge_key_string(&key) {
            Some(k) => k,
            None => {
                return DataResult::error_with_partial(
                    format!("key is not a string: {key}"),
                    map.clone(),
                );
            }
        };
        let mut output = match map {
            Value::Object(object) => object.clone(),
            _ => Map::new(),
        };
        output.insert(key, value);
        DataResult::success(Value::Object(output))
    }

    fn merge_to_map_like(&self, map: &Value, values: &dyn MapLike<Value>) -> DataResult<Value> {
        if !matches!(map, Value::Object(_)) && *map != self.empty() {
            return DataResult::error_with_partial(
                format!("mergeToMap called with not a map: {map}"),
                map.clone(),
            );
        }
        let mut entries = values.entries().into_iter();
        let Some(first) = entries.next() else {
            return if *map == self.empty() {
                DataResult::success(self.empty_map())
            } else {
                DataResult::success(map.clone())
            };
        };
        let mut output = match map {
            Value::Object(object) => object.clone(),
            _ => Map::new(),
        };
        let mut missed = Vec::new();
        for entry in std::iter::once(first).chain(entries) {
            match self.merge_key_string(&entry.first) {
                Some(k) => {
                    output.insert(k, entry.second);
                }
                None => missed.push(entry.first),
            }
        }
        if !missed.is_empty() {
            // Java: `"some keys are not strings: " + missed` where `missed` is
            // `List<JsonElement>`; each key renders via Gson's compact
            // `JsonElement.toString()` (`JsonPrimitive(7)` → `"7"`), which
            // `Value`'s `Display` matches for every primitive kind.
            let rendered: Vec<String> = missed.iter().map(|k| k.to_string()).collect();
            DataResult::error_with_partial(
                format!("some keys are not strings: [{}]", rendered.join(", ")),
                Value::Object(output),
            )
        } else {
            DataResult::success(Value::Object(output))
        }
    }

    fn get_map_values(&self, input: &Value) -> DataResult<Vec<Pair<Value, Value>>> {
        match input {
            Value::Object(object) => DataResult::success(
                object
                    .iter()
                    .map(|(k, v)| Pair::of(Value::String(k.clone()), v.clone()))
                    .collect(),
            ),
            _ => DataResult::error(format!("Not a JSON object: {input}")),
        }
    }

    fn get_map_entries(
        &self,
        input: &Value,
    ) -> DataResult<Box<dyn Fn(&mut dyn FnMut(&Value, &Value))>> {
        match input {
            Value::Object(object) => {
                let entries: Vec<(String, Value)> =
                    object.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
                DataResult::success(Box::new(move |consumer: &mut dyn FnMut(&Value, &Value)| {
                    for (k, v) in &entries {
                        consumer(&Value::String(k.clone()), v);
                    }
                }))
            }
            _ => DataResult::error(format!("Not a JSON object: {input}")),
        }
    }

    fn get_map(&self, input: &Value) -> DataResult<Box<dyn MapLike<Value>>> {
        match input {
            Value::Object(object) => DataResult::success(Box::new(JsonMapLike {
                map: object.clone(),
            })),
            _ => DataResult::error(format!("Not a JSON object: {input}")),
        }
    }

    fn create_map(&self, map: Vec<Pair<Value, Value>>) -> Value {
        let mut result = Map::new();
        for entry in map {
            let key = match JsonOps::primitive_key_string(&entry.first) {
                Some(k) => k,
                // Java's `createMap` stringifies any primitive key; object,
                // array and null keys are invalid (Gson `getAsString` throws on
                // object/array; `null` would silently key on "null" — rejected
                // here deliberately, matching the `NbtOps` panic convention).
                None => panic!(
                    "Cannot create map with non-primitive key: {:?}",
                    entry.first
                ),
            };
            result.insert(key, entry.second);
        }
        Value::Object(result)
    }

    fn get_stream(&self, input: &Value) -> DataResult<Vec<Value>> {
        match input {
            Value::Array(array) => DataResult::success(array.clone()),
            _ => DataResult::error(format!("Not a json array: {input}")),
        }
    }

    fn get_list(&self, input: &Value) -> DataResult<Box<dyn Fn(&mut dyn FnMut(&Value))>> {
        match input {
            Value::Array(array) => {
                let items = array.clone();
                DataResult::success(Box::new(move |consumer: &mut dyn FnMut(&Value)| {
                    for v in &items {
                        consumer(v);
                    }
                }))
            }
            _ => DataResult::error(format!("Not a json array: {input}")),
        }
    }

    fn create_list(&self, input: Vec<Value>) -> Value {
        Value::Array(input)
    }

    fn get_byte_buffer(&self, input: &Value) -> DataResult<Vec<u8>> {
        // Java `DynamicOps.getByteBuffer` default: every stream element must be
        // a number (narrowed to byte).
        self.get_stream(input).map_or_else(
            |elements| {
                let mut buffer = Vec::with_capacity(elements.len());
                let mut all_numbers = true;
                for e in elements {
                    match self.get_number_value(e).result() {
                        // Java `Number.byteValue()`.
                        Some(n) => buffer.push(n.byte_value() as u8),
                        None => {
                            all_numbers = false;
                            break;
                        }
                    }
                }
                if all_numbers {
                    DataResult::success(buffer)
                } else {
                    DataResult::error(format!("Some elements are not bytes: {input}"))
                }
            },
            |error| {
                DataResult::error_with_lifecycle(error.message().to_string(), error.lifecycle())
            },
        )
    }

    fn create_byte_list(&self, input: &[u8]) -> Value {
        Value::Array(input.iter().map(|v| self.create_byte(*v as i8)).collect())
    }

    fn get_int_stream(&self, input: &Value) -> DataResult<Vec<i32>> {
        // Java `DynamicOps.getIntStream` default — same shape as
        // `getByteBuffer` but casting to int.
        self.get_stream(input).map_or_else(
            |elements| {
                let mut stream = Vec::with_capacity(elements.len());
                let mut all_numbers = true;
                for e in elements {
                    match self.get_number_value(e).result() {
                        // Java `Number.intValue()`.
                        Some(n) => stream.push(n.int_value()),
                        None => {
                            all_numbers = false;
                            break;
                        }
                    }
                }
                if all_numbers {
                    DataResult::success(stream)
                } else {
                    DataResult::error(format!("Some elements are not ints: {input}"))
                }
            },
            |error| {
                DataResult::error_with_lifecycle(error.message().to_string(), error.lifecycle())
            },
        )
    }

    fn create_int_list(&self, input: Vec<i32>) -> Value {
        Value::Array(input.iter().map(|v| self.create_int(*v)).collect())
    }

    fn get_long_stream(&self, input: &Value) -> DataResult<Vec<i64>> {
        // Java `DynamicOps.getLongStream` default — same shape as
        // `getByteBuffer` but casting to long.
        self.get_stream(input).map_or_else(
            |elements| {
                let mut stream = Vec::with_capacity(elements.len());
                let mut all_numbers = true;
                for e in elements {
                    match self.get_number_value(e).result() {
                        // Java `Number.longValue()`.
                        Some(n) => stream.push(n.long_value()),
                        None => {
                            all_numbers = false;
                            break;
                        }
                    }
                }
                if all_numbers {
                    DataResult::success(stream)
                } else {
                    DataResult::error(format!("Some elements are not longs: {input}"))
                }
            },
            |error| {
                DataResult::error_with_lifecycle(error.message().to_string(), error.lifecycle())
            },
        )
    }

    fn create_long_list(&self, input: Vec<i64>) -> Value {
        Value::Array(input.iter().map(|v| self.create_long(*v)).collect())
    }

    fn remove(&self, input: Value, key: &str) -> Value {
        match input {
            Value::Object(mut object) => {
                object.remove(key);
                Value::Object(object)
            }
            other => other,
        }
    }

    fn compress_maps(&self) -> bool {
        self.compressed
    }

    fn map_builder(&self) -> Box<dyn RecordBuilder<Output = Value> + '_> {
        Box::new(JsonRecordBuilder::new(self))
    }
}

/// The Java `JsonOps.JsonRecordBuilder` — `AbstractStringBuilder<JsonElement,
/// JsonObject>`: accumulates string-keyed entries (errors propagate via the
/// `DataResult` state) and merges into a prefix on `build`.
struct JsonRecordBuilder<'a> {
    ops: &'a JsonOps,
    builder: DataResult<Map<String, Value>>,
}

impl<'a> std::fmt::Debug for JsonRecordBuilder<'a> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "JsonRecordBuilder")
    }
}

impl<'a> JsonRecordBuilder<'a> {
    /// `new JsonRecordBuilder(JsonOps)`.
    fn new(ops: &'a JsonOps) -> Self {
        JsonRecordBuilder {
            ops,
            builder: DataResult::success_with_lifecycle(Map::new(), Lifecycle::stable()),
        }
    }

    /// `AbstractStringBuilder.build(R builder, T prefix)`.
    fn build_inner(&self, builder: Map<String, Value>, prefix: Option<Value>) -> DataResult<Value> {
        match prefix {
            None | Some(Value::Null) => DataResult::success(Value::Object(builder)),
            Some(Value::Object(prefix)) => {
                // Prefix entries first, then builder entries overwrite.
                let mut result = prefix;
                for (k, v) in builder {
                    result.insert(k, v);
                }
                DataResult::success(Value::Object(result))
            }
            Some(other) => DataResult::error_with_partial(
                format!("mergeToMap called with not a map: {other}"),
                other,
            ),
        }
    }
}

impl<'a> RecordBuilder for JsonRecordBuilder<'a> {
    type Output = Value;

    /// `AbstractBuilder.build(T prefix)` — resets the accumulated state.
    fn build(&mut self, prefix: Option<Value>) -> DataResult<Value> {
        let builder = self.builder.clone();
        let result = builder.flat_map(|b| self.build_inner(b, prefix));
        self.builder = DataResult::success_with_lifecycle(Map::new(), Lifecycle::stable());
        result
    }

    /// `AbstractStringBuilder.add(T key, T value)` — the key must resolve
    /// through `getStringValue`; a failing key replaces the builder state with
    /// the error (Java `ops().getStringValue(key).flatMap(...)`).
    fn add(&mut self, key: Value, value: Value) {
        let key_result = self.ops.get_string_value(&key);
        let prev = self.builder.clone();
        self.builder = key_result.flat_map(move |k| {
            prev.map_owned(move |mut b| {
                b.insert(k.clone(), value.clone());
                b
            })
        });
    }

    /// `AbstractStringBuilder.add(String key, T value)`.
    fn add_string(&mut self, key: &str, value: Value) {
        let prev = self.builder.clone();
        let k = key.to_string();
        self.builder = prev.map_owned(move |mut b| {
            b.insert(k.clone(), value);
            b
        });
    }

    /// `AbstractStringBuilder.add(T key, DataResult<T> value)`.
    fn add_result(&mut self, key: Value, value: DataResult<Value>) {
        let key_result = self.ops.get_string_value(&key);
        let prev = self.builder.clone();
        self.builder = key_result.flat_map(move |k| {
            prev.apply2_stable(
                move |b: &Map<String, Value>, v: &Value| {
                    let mut b = b.clone();
                    b.insert(k.clone(), v.clone());
                    b
                },
                value,
            )
        });
    }

    /// `AbstractStringBuilder.add(DataResult<T> key, DataResult<T> value)`.
    fn add_result_result(&mut self, key: DataResult<Value>, value: DataResult<Value>) {
        let key_string = key.flat_map(|k| self.ops.get_string_value(&k));
        let prev = self.builder.clone();
        self.builder = key_string.flat_map(move |k| {
            prev.apply2_stable(
                move |b: &Map<String, Value>, v: &Value| {
                    let mut b = b.clone();
                    b.insert(k.clone(), v.clone());
                    b
                },
                value,
            )
        });
    }

    /// `AbstractStringBuilder.add(String key, DataResult<T> value)`.
    fn add_string_result(&mut self, key: &str, value: DataResult<Value>) {
        let prev = self.builder.clone();
        let k = key.to_string();
        self.builder = prev.apply2_stable(
            move |b: &Map<String, Value>, v: &Value| {
                let mut b = b.clone();
                b.insert(k.clone(), v.clone());
                b
            },
            value,
        );
    }

    /// `AbstractBuilder.withErrorsFrom(DataResult<?>)`.
    fn with_errors_from(&mut self, result: &DataResult<()>) {
        let r = result.clone();
        self.builder = self.builder.clone().flat_map(|v| r.map(|_| v));
    }

    /// `AbstractBuilder.setLifecycle(Lifecycle)`.
    fn set_lifecycle(&mut self, lifecycle: Lifecycle) {
        self.builder = self.builder.clone().set_lifecycle(lifecycle);
    }

    /// `AbstractBuilder.mapError(UnaryOperator<String>)`.
    fn map_error(&mut self, on_error: Box<dyn Fn(String) -> String>) {
        self.builder = self.builder.clone().map_error(on_error);
    }
}

/// The two BigDecimal operations used by Gson and DFU. Gson's `intValue` and
/// `longValue` truncate and wrap. DFU's `convertTo` uses `longValueExact`
/// instead, falling back to floating point on either overflow or a fraction.
struct DecimalLong {
    truncated: i64,
    exact: bool,
}

/// Read the original digits before rounding to a binary float. The input is
/// a JSON number token, so the mantissa already consists of decimal digits.
fn decimal_long(text: &str) -> Option<DecimalLong> {
    let unsigned = text.strip_prefix('-').unwrap_or(text);
    let (mantissa, exponent) = match unsigned.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, exponent.parse::<i32>().ok()?),
        None => (unsigned, 0),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    if !whole
        .bytes()
        .chain(fraction.bytes())
        .all(|d| d.is_ascii_digit())
    {
        return None;
    }
    let scale = i32::try_from(fraction.len()).ok()?.checked_sub(exponent)?;
    // Gson 2.14.0 NumberLimits.parseBigDecimal.
    if scale.unsigned_abs() >= 10_000 {
        return None;
    }
    let mut digits = whole.bytes().chain(fraction.bytes());
    if scale <= -64 {
        // The implicit factor 10^64 is zero modulo 2^64.
        return Some(DecimalLong {
            truncated: 0,
            exact: digits.all(|d| d == b'0'),
        });
    }
    let integer_digits = (whole.len() as i32 + exponent).max(0) as usize;
    let mut truncated = 0i64;
    let mut exact = true;
    // Accumulate signed digits so i64::MIN itself fits without overflowing.
    let sign = if text.starts_with('-') { -1 } else { 1 };
    for digit in digits
        .by_ref()
        .chain(std::iter::repeat(b'0'))
        .take(integer_digits)
    {
        let (shifted, mul_overflow) = truncated.overflowing_mul(10);
        let (next, add_overflow) = shifted.overflowing_add(sign * i64::from(digit - b'0'));
        truncated = next;
        exact &= !mul_overflow && !add_overflow;
    }
    exact &= digits.all(|d| d == b'0');
    Some(DecimalLong { truncated, exact })
}

fn exact_integral(number: &JsonNumber) -> Option<i64> {
    if let Some(integer) = number.as_i64() {
        return Some(integer);
    }
    let decimal = decimal_long(number.as_str()).expect("Not a Gson BigDecimal");
    decimal.exact.then_some(decimal.truncated)
}

/// Gson's JsonReader.peekNumber falls back to an unquoted string when the
/// token fills its buffer, or when the accumulated long is zero before
/// another integer digit. The latter also happens after long overflow.
fn is_gson_number(text: &str) -> bool {
    if text.len() >= 1024 {
        return false;
    }
    // A valid JSON integer prefix cannot wrap to zero before 20 digits.
    if text.len() <= 20 {
        return true;
    }
    let unsigned = text.strip_prefix('-').unwrap_or(text);
    let mut value = 0u64;
    for (i, digit) in unsigned.bytes().take_while(u8::is_ascii_digit).enumerate() {
        if i > 0 && value == 0 {
            return false;
        }
        value = value.wrapping_mul(10).wrapping_add(u64::from(digit - b'0'));
    }
    true
}

fn parse_floating<F: std::str::FromStr>(number: &JsonNumber) -> DataResult<F> {
    let text = number.as_str();
    if is_gson_number(text)
        && let Ok(value) = text.parse()
    {
        DataResult::success(value)
    } else {
        DataResult::error(format!("Not a number: {text}"))
    }
}

fn number_from_json(number: &JsonNumber) -> Option<Number> {
    let text = number.as_str();
    if !is_gson_number(text) {
        return None;
    }
    if let Some(integer) = number.as_i64()
        && text != "-0"
    {
        return Some(match i32::try_from(integer) {
            Ok(value) => Number::Int(value),
            Err(_) => Number::Long(integer),
        });
    }
    // serde_json's as_f64 filters out infinities, including overflow from
    // finite tokens. Gson Float.parseFloat also avoids rounding through f64.
    let double = text.parse::<f64>().ok()?;
    if matches!(text, "Infinity" | "-Infinity" | "NaN") {
        return Some(Number::Double(double));
    }
    let float = text.parse::<f32>().ok()?;
    let long = decimal_long(text)?.truncated;
    if double as i64 == long
        && double as i32 == long as i32
        && (double as f32).to_bits() == float.to_bits()
    {
        Some(Number::Double(double))
    } else {
        Some(Number::Json {
            long,
            float,
            double,
        })
    }
}

/// Gson's JsonElement adapter writes the boxed number with its own toString.
/// Only Java formatter output is passed to the raw-number constructor.
fn json_from_number(number: Number) -> Value {
    Value::Number(match number {
        Number::Byte(v) => JsonNumber::from(v),
        Number::Short(v) => JsonNumber::from(v),
        Number::Int(v) => JsonNumber::from(v),
        Number::Long(v) => JsonNumber::from(v),
        Number::Float(v) => {
            JsonNumber::from_string_unchecked(crate::float_format::java_float_to_string(v))
        }
        Number::Double(v) | Number::Json { double: v, .. } => {
            JsonNumber::from_string_unchecked(crate::float_format::java_double_to_string(v))
        }
    })
}
