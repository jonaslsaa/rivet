//! Syntax of the compound matches embedded in selectors and NBT paths.
//!
//! Both use TagParser.parseCompoundAsArgument. The text codec retains the
//! original input and consumes only the match, leaving the selector/path
//! delimiters for Brigadier. Building tags here would introduce a cycle
//! through rivet-nbt's TextComponentTagVisitor.

use rivet_brigadier::{ImmutableStringReader, StringReader};
use rivet_util::mth::Uuid;

use super::compilable::take;

#[derive(Clone, Copy, PartialEq)]
enum Container {
    Compound,
    List,
    IntegerArray(u32),
}

impl Container {
    fn end(self) -> char {
        if self == Self::Compound { '}' } else { ']' }
    }

    fn list(reader: &mut StringReader) -> Self {
        reader.skip_whitespace();
        if reader.can_read() && matches!(reader.peek(), 'B' | 'I' | 'L') {
            let start = reader.get_cursor();
            let width = match reader.read() {
                'B' => 8,
                'I' => 32,
                _ => 64,
            };
            reader.skip_whitespace();
            if take(reader, ';') {
                return Self::IntegerArray(width);
            }
            reader.set_cursor(start);
        }
        Self::List
    }
}

/// SnbtGrammar.mapEntries/listEntries accept one trailing comma. Use an
/// explicit stack so matching at the maximum depth does not exhaust the
/// caller's stack.
pub(super) fn compound(reader: &mut StringReader) -> Option<()> {
    reader.expect('{').ok()?;
    let mut parents = vec![Container::Compound];
    while let Some(&current) = parents.last() {
        reader.skip_whitespace();
        if take(reader, current.end()) {
            parents.pop();
        } else {
            if current == Container::Compound {
                if string(reader)?.is_empty() {
                    return None;
                }
                reader.skip_whitespace();
                reader.expect(':').ok()?;
                reader.skip_whitespace();
            }
            if let Container::IntegerArray(width) = current {
                integer(&reader.read_unquoted_string(), Some(width))?;
            } else if reader.can_read() && matches!(reader.peek(), '{' | '[') {
                if parents.len() == 512 {
                    return None;
                }
                let child = if reader.read() == '{' {
                    Container::Compound
                } else {
                    Container::list(reader)
                };
                parents.push(child);
                continue;
            } else {
                scalar(reader)?;
            }
        }
        if let Some(parent) = parents.last() {
            reader.skip_whitespace();
            if !take(reader, ',') && (!reader.can_read() || reader.peek() != parent.end()) {
                return None;
            }
        }
    }
    Some(())
}

/// Built-ins each take exactly one argument. bool accepts numbers (including
/// true/false), uuid takes a string and produces an int array.
fn scalar(reader: &mut StringReader) -> Option<()> {
    let mut booleans = 0;
    loop {
        reader.skip_whitespace();
        if !reader.can_read() {
            return None;
        }
        if StringReader::is_quoted_string_start(reader.peek()) {
            string(reader)?;
            return (booleans == 0).then_some(());
        }
        let token = reader.read_unquoted_string();
        let first = token.chars().next()?;
        if first.is_ascii_digit() || matches!(first, '+' | '-' | '.') {
            number(&token)?;
        } else {
            reader.skip_whitespace();
            if take(reader, '(') {
                match token.as_str() {
                    "bool" => {
                        booleans += 1;
                        continue;
                    }
                    "uuid" if booleans == 0 => {
                        reader.skip_whitespace();
                        Uuid::from_string(&string(reader)?).ok()?;
                        return end_argument(reader);
                    }
                    _ => return None,
                }
            }
            if booleans != 0
                && !token.eq_ignore_ascii_case("true")
                && !token.eq_ignore_ascii_case("false")
            {
                return None;
            }
        }
        for _ in 0..booleans {
            end_argument(reader)?;
        }
        return Some(());
    }
}

fn end_argument(reader: &mut StringReader) -> Option<()> {
    reader.skip_whitespace();
    if take(reader, ',') {
        reader.skip_whitespace();
    }
    reader.expect(')').ok()
}

/// SnbtGrammar permits underscores inside runs of digits only.
fn digits(text: &str, radix: u32) -> Option<String> {
    if text.starts_with('_')
        || text.ends_with('_')
        || text.is_empty()
        || !text.chars().all(|c| c == '_' || c.is_digit(radix))
    {
        return None;
    }
    Some(text.replace('_', ""))
}

fn number(token: &str) -> Option<()> {
    let value = token.trim_start_matches(['+', '-']);
    if value
        .strip_prefix('0')
        .is_some_and(|v| v.starts_with(['x', 'X', 'b', 'B']))
    {
        return integer(token, None);
    }
    if token.ends_with(['f', 'F', 'd', 'D']) || token.contains(['.', 'e', 'E']) {
        let raw = token.strip_suffix(['f', 'F', 'd', 'D']).unwrap_or(token);
        for part in raw.split(['.', 'e', 'E', '+', '-']) {
            if !part.is_empty() {
                digits(part, 10)?;
            }
        }
        let raw = raw.replace('_', "");
        return if token.ends_with(['f', 'F']) {
            raw.parse::<f32>().ok()?.is_finite().then_some(())
        } else {
            raw.parse::<f64>().ok()?.is_finite().then_some(())
        };
    }
    integer(token, None)
}

/// IntegerLiteral.create and ArrayPrefix.computeType. Binary and hex literals
/// default to unsigned, decimal to signed. An array limits the suffix width.
fn integer(token: &str, array: Option<u32>) -> Option<()> {
    let negative = token.starts_with('-');
    let value = token.strip_prefix(['+', '-']).unwrap_or(token);
    let (radix, value) = if let Some(hex) = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
    {
        (16, hex)
    } else if let Some(binary) = value
        .strip_prefix("0b")
        .or_else(|| value.strip_prefix("0B"))
        .filter(|s| !s.is_empty())
    {
        (2, binary)
    } else {
        (10, value)
    };
    let end = value
        .find(|ch: char| !ch.is_digit(radix) && ch != '_')
        .unwrap_or(value.len());
    let (literal, suffix) = value.split_at(end);
    if radix == 10 && literal.len() > 1 && literal.starts_with('0') {
        return None;
    }
    let suffix = suffix.to_ascii_lowercase();
    let (signed, suffix) = match suffix.as_bytes() {
        [b'u', _] => (false, &suffix[1..]),
        [b's', _] => (true, &suffix[1..]),
        _ => (radix == 10, suffix.as_str()),
    };
    let width = match suffix {
        "" => array.unwrap_or(32),
        "b" => 8,
        "s" => 16,
        "i" => 32,
        "l" => 64,
        _ => return None,
    };
    if array.is_some_and(|limit| width > limit) || (!signed && negative) {
        return None;
    }
    let value = u64::from_str_radix(&digits(literal, radix)?, radix).ok()?;
    let sign_bit = 1_u64 << (width - 1);
    if signed {
        (value < sign_bit || (negative && value == sign_bit)).then_some(())
    } else {
        (value <= (u64::MAX >> (64 - width))).then_some(())
    }
}

fn string(reader: &mut StringReader) -> Option<String> {
    if !reader.can_read() {
        return None;
    }
    if !StringReader::is_quoted_string_start(reader.peek()) {
        return Some(reader.read_unquoted_string());
    }
    let quote = reader.read();
    let mut value = String::new();
    while reader.can_read() {
        let c = reader.read();
        if c == quote {
            return Some(value);
        }
        if c == '\\' {
            value.push(escape(reader)?);
        } else {
            value.push(c);
        }
    }
    None
}

fn escape(reader: &mut StringReader) -> Option<char> {
    if !reader.can_read() {
        return None;
    }
    match reader.read() {
        'b' => Some('\u{8}'),
        's' => Some(' '),
        't' => Some('\t'),
        'n' => Some('\n'),
        'r' => Some('\r'),
        'f' => Some('\u{c}'),
        c @ ('\\' | '"' | '\'') => Some(c),
        c @ ('x' | 'u' | 'U') => {
            let count = match c {
                'x' => 2,
                'u' => 4,
                _ => 8,
            };
            if !reader.can_read_with_length(count) {
                return None;
            }
            let mut cp = 0;
            for _ in 0..count {
                cp = (cp << 4) | reader.read().to_digit(16)?;
            }
            char::from_u32(cp)
        }
        'N' => {
            reader.expect('{').ok()?;
            let mut name = String::new();
            while reader.can_read() && reader.peek() != '}' {
                let c = reader.read();
                if !c.is_ascii_alphanumeric() && !matches!(c, ' ' | '-') {
                    return None;
                }
                name.push(c);
            }
            reader.expect('}').ok()?;
            (!name.is_empty()).then_some('\u{fffd}')
        }
        _ => None,
    }
}
