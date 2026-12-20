//! Java's `String.hashCode`, `Objects.hash`, and `Long.hashCode` algorithms.
//!
//! Brigadier uses `String.hashCode`, `Objects.hash`, `31 * ... + ...` chains, and
//! `Long.hashCode` in `equals`/`hashCode` implementations and in `CommandNode`'s
//! `LinkedHashMap` keys (via `HashMap.hash`). Set iteration is also observable
//! in suggestions and ambiguity callbacks. PORTING.md keeps Java hash
//! algorithms in `rivet-util::java_hash`, but the `java_hash` variants needed by
//! brigadier are a distinct set from `rivet-util`'s (`string_hash` overlaps, the
//! `objects_hash`/`long_hash`/... chains do not), so they live here rather than
//! coupling brigadier to `rivet-util::java_hash`.

/// Java `String.hashCode()`: `s[0]*31^(n-1) + s[1]*31^(n-2) + ... + s[n-1]`,
/// wrapping `i32` arithmetic. Java iterates UTF-16 code units (each char /
/// surrogate code unit), so the hash must use `encode_utf16()`, not UTF-8
/// bytes — non-ASCII input otherwise diverges.
pub fn string_hash(s: &str) -> i32 {
    let mut hash: i32 = 0;
    for unit in s.encode_utf16() {
        hash = hash.wrapping_mul(31).wrapping_add(unit as i32);
    }
    hash
}

/// Iterate a default Java `HashSet` after adding the given values. JDK 25
/// visits buckets from low to high, preserving insertion order within each
/// list bin, even when a resize splits the bin. Brigadier's example and
/// completion sets use list bins (we don't model treeified collision bins).
pub(crate) fn hash_set<T: Eq>(
    values: impl IntoIterator<Item = T>,
    hash_code: impl Fn(&T) -> i32,
) -> Vec<T> {
    let mut buckets: Vec<Vec<(usize, T)>> = Vec::new();
    let mut size = 0;
    for value in values {
        if buckets.is_empty() {
            buckets.resize_with(16, Vec::new);
        }
        let hash = hash_code(&value) as u32;
        let spread = (hash ^ (hash >> 16)) as usize;
        let capacity = buckets.len();
        let bucket = &mut buckets[spread & (capacity - 1)];
        if bucket.iter().any(|(h, v)| *h == spread && *v == value) {
            continue;
        }
        bucket.push((spread, value));
        size += 1;
        // HashMap grows at 75% load, or on the ninth entry in a bin
        // when the table is still below MIN_TREEIFY_CAPACITY.
        if size > capacity * 3 / 4 || (bucket.len() > 8 && capacity < 64) {
            buckets.resize_with(capacity * 2, Vec::new);
            let (low, high) = buckets.split_at_mut(capacity);
            for (lo, hi) in low.iter_mut().zip(high) {
                hi.extend(lo.extract_if(.., |(hash, _)| *hash & capacity != 0));
            }
        }
    }
    buckets
        .into_iter()
        .flatten()
        .map(|(_, value)| value)
        .collect()
}

/// Java `Objects.hash(Object...)`: `Arrays.hashCode(values)` = seed 1, then
/// `31 * hash + element_hash` for each value.
pub fn objects_hash(items: &[i32]) -> i32 {
    let mut hash: i32 = 1;
    for &item in items {
        hash = hash.wrapping_mul(31).wrapping_add(item);
    }
    hash
}

/// Java `Long.hashCode(value)`: `(int) (value ^ (value >>> 32))`.
pub fn long_hash(value: i64) -> i32 {
    ((value as u64) ^ ((value as u64) >> 32)) as i32
}

/// Java `Boolean.hashCode(value)`: `value ? 1231 : 1237`.
pub fn boolean_hash(value: bool) -> i32 {
    if value { 1231 } else { 1237 }
}

/// Java `Double.hashCode(value)`: bits of the `double` then `Long.hashCode`.
pub fn double_hash(value: f64) -> i32 {
    long_hash(value.to_bits() as i64)
}

/// Java `Float.hashCode(value)`: bits of the `float`.
pub fn float_hash(value: f32) -> i32 {
    value.to_bits() as i32
}

/// Java `Objects.hash(Object...)` for a single `String` (used by `ParsedArgument`,
/// `StringRange`, `Suggestion`).
pub fn objects_hash_single_string(s: &str) -> i32 {
    objects_hash(&[string_hash(s)])
}

/// Java `Objects.hash(a, b)` where both are `String`s (used by `ParsedArgument`).
pub fn objects_hash_two_strings(a: &str, b: &str) -> i32 {
    objects_hash(&[string_hash(a), string_hash(b)])
}
