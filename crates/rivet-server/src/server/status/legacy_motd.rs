//! Adventure LegacyComponentSerializer.legacySection() as used by
//! MinecraftServer.setMotd and ServerListPingEvent.getMotd.
use ChatFormatting::*;
use rivet_text::{ChatFormatting, Component, ComponentContents, Style, TextColor};

const COLORS: [ChatFormatting; 16] = [
    Black,
    DarkBlue,
    DarkGreen,
    DarkAqua,
    DarkRed,
    DarkPurple,
    Gold,
    Gray,
    DarkGray,
    Blue,
    Green,
    Aqua,
    Red,
    LightPurple,
    Yellow,
    White,
];
const DECORATIONS: [ChatFormatting; 5] = [Obfuscated, Bold, Strikethrough, Underline, Italic];

enum Format {
    Color(TextColor),
    Decoration(ChatFormatting),
    Reset,
}

/// Returns the format and the length in UTF-8 bytes after the section sign.
fn format_code(tail: &str) -> Option<(Format, usize)> {
    let code = tail.chars().next()?.to_ascii_lowercase();
    if code == '#' {
        let hex = tail.get(1..7)?;
        let rgb = i32::from_str_radix(hex, 16).ok()?;
        return Some((Format::Color(TextColor::from_rgb(rgb)), 7));
    }
    if code == 'x' {
        // BungeeCord hex: §x§r§r§g§g§b§b.
        let mut rest = &tail[1..];
        let mut rgb = 0;
        for _ in 0..6 {
            rest = rest.strip_prefix(ChatFormatting::PREFIX_CODE)?;
            let digit = rest.chars().next()?.to_digit(16)?;
            rgb = rgb * 16 + digit as i32;
            rest = &rest[1..];
        }
        return Some((
            Format::Color(TextColor::from_rgb(rgb)),
            tail.len() - rest.len(),
        ));
    }
    let format = if code == Reset.code() {
        Format::Reset
    } else if let Some(color) = COLORS.into_iter().find(|color| color.code() == code) {
        Format::Color(TextColor::from_legacy_format(color)?)
    } else {
        Format::Decoration(
            DECORATIONS
                .into_iter()
                .find(|format| format.code() == code)?,
        )
    };
    Some((format, 1))
}

pub(crate) fn deserialize(input: &str) -> Component {
    let mut codes = Vec::new();
    let mut cursor = 0;
    while let Some(index) = input[cursor..].find(ChatFormatting::PREFIX_CODE) {
        let start = cursor + index;
        cursor = start + ChatFormatting::PREFIX_CODE.len_utf8();
        if let Some((format, length)) = format_code(&input[cursor..]) {
            cursor += length;
            codes.push((start, cursor, format));
        }
    }

    // Adventure builds right-to-left. A color or reset completes a sibling,
    // while a decoration inherits from the preceding segment as a child.
    let mut parts = Vec::new();
    let mut current = None;
    let mut reset = false;
    let mut end = input.len();
    for (start, from, format) in codes.into_iter().rev() {
        if from != end {
            let mut part = Component::literal(&input[from..end]);
            if let Some(child) = current.take() {
                if reset {
                    parts.push(child);
                    reset = false;
                } else {
                    part.append_component(child);
                }
            }
            current = Some(part);
        }
        let part = current.get_or_insert_with(Component::empty);
        if !reset {
            match format {
                Format::Decoration(code) => {
                    part.set_style(part.get_style().apply_format(code));
                }
                Format::Color(color) => {
                    part.set_style(part.get_style().with_color(Some(color)));
                    reset = true;
                }
                Format::Reset => reset = true,
            }
        }
        end = start;
    }
    if let Some(part) = current {
        if end == 0 && parts.is_empty() {
            return part;
        }
        parts.push(part);
    }
    let mut result = Component::literal(&input[..end]);
    for part in parts.into_iter().rev() {
        if part != Component::empty() {
            result.append_component(part);
        }
    }
    result
}

pub(crate) fn serialize(component: &Component) -> String {
    let mut output = String::new();
    let mut previous = Style::EMPTY;
    append(component, &Style::EMPTY, &mut previous, &mut output);
    output
}

fn decorations(style: &Style) -> [bool; 5] {
    [
        style.is_obfuscated(),
        style.is_bold(),
        style.is_strikethrough(),
        style.is_underlined(),
        style.is_italic(),
    ]
}

fn append(part: &Component, parent: &Style, previous: &mut Style, output: &mut String) {
    let style = part.get_style().apply_to(parent);
    if let ComponentContents::PlainText(text) = part.get_contents()
        && !text.text().is_empty()
    {
        let mut old = decorations(previous);
        let new = decorations(&style);
        if style.get_color() != previous.get_color()
            || old.iter().zip(new).any(|(was, now)| *was && !now)
        {
            match style.get_color() {
                None => output.push_str(&Reset.to_string()),
                Some(color) => {
                    if let Some(named) = COLORS.into_iter().find(|format| {
                        TextColor::from_legacy_format(*format).as_ref() == Some(color)
                    }) {
                        output.push_str(&named.to_string());
                    } else {
                        output.push_str("§x");
                        for digit in format!("{:06x}", color.get_value()).chars() {
                            output.push(ChatFormatting::PREFIX_CODE);
                            output.push(digit);
                        }
                    }
                }
            }
            old.fill(false);
        }
        for (i, format) in DECORATIONS.iter().enumerate() {
            if new[i] && !old[i] {
                output.push_str(&format.to_string());
            }
        }
        output.push_str(text.text());
        *previous = style.clone();
    }
    for child in part.get_siblings() {
        append(child, &style, previous, output);
    }
}
