//! Port of `java.lang.Number` — the smallest DFU-relevant typed numeric box.
//!
//! NBT's `NumericTag.box()` returns one of the six primitive wrappers. Gson's
//! `LazilyParsedNumber` converts the original decimal independently to each
//! requested width. Its integer conversions truncate toward zero and wrap,
//! and its `floatValue()` rounds directly to binary32.
//!
//! For the six primitive wrappers, Rust's `as` casts reproduce Java's JLS
//! 5.1.3 narrowing semantics:
//! - integral variants (`Byte`/`Short`/`Int`/`Long`): narrowing truncates the
//!   high bits (wrap) for `byteValue`/`shortValue`/`intValue` (e.g.
//!   `Long(300).byteValue()` == 44), sign-extends when widening.
//! - `Float`/`Double`: `intValue`/`longValue` truncate toward zero and
//!   saturate to the target's min/max when out of range (`NaN` → 0), while
//!   `byteValue`/`shortValue` go through `(byte)(int)`/`(short)(int)` — truncate
//!   to `int` first, *then* wrap (`Double(300).byteValue()` == 44, NOT the
//!   saturated `f64 as i8`).
//!
//! Equality follows Java `Number.equals`: same-variant value equality with
//! `Float.compare`/`Double.compare` semantics (`NaN == NaN`, `0.0 != -0.0`),
//! and mixed variants are unequal (`Integer(5) != Long(5)`).

/// A typed numeric value — `java.lang.Number`.
#[derive(Debug, Clone, Copy)]
pub enum Number {
    /// `java.lang.Byte`.
    Byte(i8),
    /// `java.lang.Short`.
    Short(i16),
    /// `java.lang.Integer`.
    Int(i32),
    /// `java.lang.Long`.
    Long(i64),
    /// `java.lang.Float`.
    Float(f32),
    /// `java.lang.Double`.
    Double(f64),
    /// Gson projections when a single primitive cannot represent them all.
    /// `intValue()`, `shortValue()` and `byteValue()` use the low bits of `long`.
    Json { long: i64, float: f32, double: f64 },
}

impl Number {
    /// `Number.byteValue()` — `(byte)` narrowing.
    pub fn byte_value(&self) -> i8 {
        self.int_value() as i8
    }

    /// `Number.shortValue()` — `(short)` narrowing.
    pub fn short_value(&self) -> i16 {
        self.int_value() as i16
    }

    /// `Number.intValue()` — `(int)` narrowing.
    pub fn int_value(&self) -> i32 {
        match self {
            Number::Byte(v) => *v as i32,
            Number::Short(v) => *v as i32,
            Number::Int(v) => *v,
            Number::Long(v) | Number::Json { long: v, .. } => *v as i32,
            // JLS 5.1.3: NaN → 0, out-of-range saturates, else truncate toward
            // zero — identical to Rust `f64 as i32` / `f32 as i32`.
            Number::Float(v) => *v as i32,
            Number::Double(v) => *v as i32,
        }
    }

    /// `Number.longValue()` — `(long)` narrowing.
    pub fn long_value(&self) -> i64 {
        match self {
            Number::Byte(v) => *v as i64,
            Number::Short(v) => *v as i64,
            Number::Int(v) => *v as i64,
            Number::Long(v) | Number::Json { long: v, .. } => *v,
            Number::Float(v) => *v as i64,
            Number::Double(v) => *v as i64,
        }
    }

    /// `Number.floatValue()` — `(float)` narrowing.
    pub fn float_value(&self) -> f32 {
        match self {
            Number::Byte(v) => *v as f32,
            Number::Short(v) => *v as f32,
            Number::Int(v) => *v as f32,
            Number::Long(v) => *v as f32,
            Number::Float(v) | Number::Json { float: v, .. } => *v,
            Number::Double(v) => *v as f32,
        }
    }

    /// `Number.doubleValue()` — `(double)` widening.
    pub fn double_value(&self) -> f64 {
        match self {
            Number::Byte(v) => *v as f64,
            Number::Short(v) => *v as f64,
            Number::Int(v) => *v as f64,
            Number::Long(v) => *v as f64,
            Number::Float(v) => *v as f64,
            Number::Double(v) | Number::Json { double: v, .. } => *v,
        }
    }
}

impl From<i8> for Number {
    fn from(value: i8) -> Self {
        Number::Byte(value)
    }
}

impl From<i16> for Number {
    fn from(value: i16) -> Self {
        Number::Short(value)
    }
}

impl From<i32> for Number {
    fn from(value: i32) -> Self {
        Number::Int(value)
    }
}

impl From<i64> for Number {
    fn from(value: i64) -> Self {
        Number::Long(value)
    }
}

impl From<f32> for Number {
    fn from(value: f32) -> Self {
        Number::Float(value)
    }
}

impl From<f64> for Number {
    fn from(value: f64) -> Self {
        Number::Double(value)
    }
}

impl PartialEq for Number {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Number::Byte(a), Number::Byte(b)) => a == b,
            (Number::Short(a), Number::Short(b)) => a == b,
            (Number::Int(a), Number::Int(b)) => a == b,
            (Number::Long(a), Number::Long(b)) => a == b,
            (Number::Float(a), Number::Float(b)) => float_eq(*a, *b),
            (Number::Double(a), Number::Double(b)) => double_eq(*a, *b),
            (Number::Json { .. }, Number::Json { .. }) => {
                self.long_value() == other.long_value()
                    && float_eq(self.float_value(), other.float_value())
                    && double_eq(self.double_value(), other.double_value())
            }
            _ => false,
        }
    }
}

impl Eq for Number {}

/// `Float.compare(value, that) == 0` — `NaN == NaN`, `0.0 != -0.0`, equal by
/// magnitude otherwise (the tag structs' `PartialEq` convention).
fn float_eq(a: f32, b: f32) -> bool {
    if a.is_nan() && b.is_nan() {
        return true;
    }
    if a == 0.0 && b == 0.0 {
        return a.is_sign_negative() == b.is_sign_negative();
    }
    a == b
}

/// `Double.compare(value, that) == 0` — `NaN == NaN`, `0.0 != -0.0`.
fn double_eq(a: f64, b: f64) -> bool {
    if a.is_nan() && b.is_nan() {
        return true;
    }
    if a == 0.0 && b == 0.0 {
        return a.is_sign_negative() == b.is_sign_negative();
    }
    a == b
}
