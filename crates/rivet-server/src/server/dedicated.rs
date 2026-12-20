//! DedicatedServerProperties and the server-list settings loaded at startup.
use std::collections::HashMap;
use std::fs;
use std::io::{self, BufReader};
use std::path::Path;

use rivet_protocol::protocol::status::Favicon;

use super::players::StoredPlayerLists;

#[derive(Clone, Debug)]
pub struct DedicatedServerProperties {
    pub motd: String,
    pub max_players: i32,
    pub enable_status: bool,
    pub hide_online_players: bool,
    /// DedicatedPlayerList loads these once, before the first login.
    pub player_lists: Box<StoredPlayerLists>,
    /// SpigotConfig.playerSample, from spigot.yml.
    pub sample_count: usize,
    /// CraftServer.getServerIcon(), after loading server-icon.png.
    pub favicon: Option<Favicon>,
}

impl Default for DedicatedServerProperties {
    fn default() -> Self {
        Self {
            motd: "A Minecraft Server".into(),
            max_players: 20,
            enable_status: true,
            hide_online_players: false,
            player_lists: Box::default(),
            sample_count: 12,
            favicon: None,
        }
    }
}

impl DedicatedServerProperties {
    pub fn load(directory: &Path) -> io::Result<Self> {
        let mut values = match fs::read(directory.join("server.properties")) {
            Ok(bytes) => load_properties(bytes)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => HashMap::new(),
            Err(error) => return Err(error),
        };
        let mut properties = Self::default();
        if let Some(motd) = values.remove("motd") {
            properties.motd = motd;
        }
        if let Some(max) = values.get("max-players").and_then(|v| v.parse().ok()) {
            properties.max_players = max;
        }
        if let Some(enabled) = values.get("enable-status") {
            properties.enable_status = enabled.eq_ignore_ascii_case("true");
        }
        if let Some(hide) = values.get("hide-online-players") {
            properties.hide_online_players = hide.eq_ignore_ascii_case("true");
        }
        let whitelist = values
            .get("white-list")
            .is_some_and(|value| value.eq_ignore_ascii_case("true"));
        let mut whitelist_message = None;
        match fs::read(directory.join("spigot.yml")) {
            Ok(yaml) => {
                let spigot: serde_yaml_ng::Value =
                    serde_yaml_ng::from_slice(&yaml).map_err(io::Error::other)?;
                if let Some(count) = spigot["settings"]["sample-count"].as_i64() {
                    properties.sample_count = (count as i32).max(0) as usize;
                }
                whitelist_message = spigot["messages"]["whitelist"]
                    .as_str()
                    .map(transform_message);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        properties.player_lists = Box::new(StoredPlayerLists::load(
            directory,
            whitelist,
            whitelist_message,
        )?);
        let icon = directory.join("server-icon.png");
        if icon.is_file() {
            match load_server_icon(&icon) {
                Ok(favicon) => properties.favicon = Some(favicon),
                Err(error) => tracing::warn!(%error, "Couldn't load server icon"),
            }
        }
        Ok(properties)
    }
}

/// SpigotConfig.transform, including ChatColor.translateAlternateColorCodes.
fn transform_message(value: &str) -> String {
    let mut chars = value.chars().peekable();
    let mut result = String::with_capacity(value.len());
    while let Some(c) = chars.next() {
        if c == '&'
            && let Some(code) =
                chars.next_if(|code| "0123456789abcdefklmnorx".contains(code.to_ascii_lowercase()))
        {
            result.push('§');
            result.push(code.to_ascii_lowercase());
        } else {
            result.push(c);
        }
    }
    result.replace("\\n", "\n")
}

/// Settings.loadFromFile tries UTF-8 first, then ISO-8859-1. Follow
/// Properties.load0's logical lines, escaped separators and UTF-16 escapes.
/// A pair of \uXXXX escapes represents one supplementary character.
fn load_properties(bytes: Vec<u8>) -> io::Result<HashMap<String, String>> {
    let text = String::from_utf8(bytes)
        .unwrap_or_else(|error| error.into_bytes().into_iter().map(char::from).collect());
    let mut properties = HashMap::new();
    let mut logical = String::new();
    let mut continued = false;
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    for line in normalized.split('\n').chain(std::iter::once("")) {
        let line = line.trim_start_matches(property_space);
        if !continued && (line.is_empty() || line.starts_with(['#', '!'])) {
            continue;
        }
        logical.push_str(line);
        continued = line.bytes().rev().take_while(|b| *b == b'\\').count() % 2 == 1;
        if continued {
            logical.pop();
            continue;
        }
        let mut escaped = false;
        let key_end = logical
            .find(|c| {
                let end = !escaped && (c == '=' || c == ':' || property_space(c));
                escaped = c == '\\' && !escaped;
                end
            })
            .unwrap_or(logical.len());
        let (key, value) = logical.split_at(key_end);
        let value = value.trim_start_matches(property_space);
        let value = value
            .strip_prefix(['=', ':'])
            .unwrap_or(value)
            .trim_start_matches(property_space);
        properties.insert(unescape(key)?, unescape(value)?);
        logical.clear();
    }
    Ok(properties)
}

fn property_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\x0c')
}

fn unescape(raw: &str) -> io::Result<String> {
    let mut units = Vec::with_capacity(raw.len());
    let mut chars = raw.encode_utf16();
    while let Some(c) = chars.next() {
        if c != u16::from(b'\\') {
            units.push(c);
            continue;
        }
        let Some(next) = chars.next() else {
            break;
        };
        let unit = match char::from_u32(u32::from(next)) {
            Some('n') => 10,
            Some('r') => 13,
            Some('t') => 9,
            Some('f') => 12,
            Some('u') => {
                let mut value = 0;
                for _ in 0..4 {
                    let digit = chars
                        .next()
                        .and_then(|c| char::from_u32(u32::from(c)))
                        .and_then(|c| c.to_digit(16))
                        .ok_or_else(|| {
                            io::Error::new(
                                io::ErrorKind::InvalidData,
                                "malformed properties Unicode escape",
                            )
                        })?;
                    value = value * 16 + digit as u16;
                }
                value
            }
            _ => next,
        };
        units.push(unit);
    }
    Ok(String::from_utf16_lossy(&units))
}

/// CraftServer.loadServerIcon0 reads the image, checks the dimensions and
/// re-encodes the pixels with ImageIO's PNGImageWriter. Its default compression
/// quality gives Deflater level 4. RowFilter uses filter 0 for non-palette PNGs.
fn load_server_icon(path: &Path) -> io::Result<Favicon> {
    let decoder = png::Decoder::new(BufReader::new(fs::File::open(path)?));
    let mut reader = decoder.read_info().map_err(io::Error::other)?;
    if reader.info().size() != (64, 64) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "server icon must be 64x64",
        ));
    }
    let mut pixels = vec![
        0;
        reader
            .output_buffer_size()
            .ok_or_else(|| io::Error::other("image too large"))?
    ];
    let image = reader.next_frame(&mut pixels).map_err(io::Error::other)?;
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, image.width, image.height);
    encoder.set_color(image.color_type);
    encoder.set_depth(image.bit_depth);
    encoder.set_deflate_compression(png::DeflateCompression::Level(4));
    if let Some(palette) = &reader.info().palette {
        encoder.set_palette(palette.as_ref());
    } else {
        encoder.set_filter(png::Filter::NoFilter);
    }
    if let Some(transparency) = &reader.info().trns {
        encoder.set_trns(transparency.as_ref());
    }
    let mut writer = encoder.write_header().map_err(io::Error::other)?;
    writer
        .write_image_data(&pixels[..image.buffer_size()])
        .map_err(io::Error::other)?;
    writer.finish().map_err(io::Error::other)?;
    Ok(Favicon::new(bytes))
}
