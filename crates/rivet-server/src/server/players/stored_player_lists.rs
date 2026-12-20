//! The admission-facing parts of StoredUserList, BanListEntry and
//! DedicatedPlayerList. Entries are keyed by the UUID, not display name.
//! Expiry is checked at load and again whenever a login consults the list.
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::net::SocketAddr;
use std::path::Path;

use jiff::{Timestamp, tz::TimeZone};
use rivet_text::contents::{TranslatableArg, TranslatableContents};
use rivet_text::{Component, ComponentContents};
use rivet_util::mth::Uuid;
use serde_json::Value;

use crate::server::status::legacy_motd;

#[derive(Clone, Debug)]
struct BanListEntry {
    reason: Option<String>,
    expires: Option<Timestamp>,
}

impl BanListEntry {
    fn from_json(object: &Value) -> Option<Self> {
        let expires = object["expires"]
            .as_str()
            .and_then(|text| Timestamp::strptime("%Y-%m-%d %H:%M:%S %z", text).ok());
        if expires.is_some_and(|date| date <= Timestamp::now()) {
            return None;
        }
        Some(Self {
            reason: object["reason"].as_str().map(str::to_owned),
            expires,
        })
    }

    fn disconnect(&self, key: &str) -> Component {
        let reason = self.reason.as_deref().map_or_else(
            || Component::translatable("multiplayer.disconnect.banned.reason.default"),
            Component::literal,
        );
        let mut message = translated(
            &format!("{key}.reason"),
            TranslatableArg::Component(Box::new(reason)),
        );
        if let Some(date) = self.expires {
            let display = date
                .to_zoned(TimeZone::system())
                .strftime("%Y-%m-%d at %H:%M:%S %Z")
                .to_string();
            message.append_component(translated(
                &format!("{key}.expiration"),
                TranslatableArg::String(display),
            ));
        }
        message
    }
}

fn translated(key: &str, arg: TranslatableArg) -> Component {
    Component::create(ComponentContents::Translatable(TranslatableContents::new(
        key.to_owned(),
        None,
        vec![arg],
    )))
}

#[derive(Clone, Debug)]
pub struct StoredPlayerLists {
    bans: HashMap<Uuid, BanListEntry>,
    ip_bans: HashMap<String, BanListEntry>,
    ops: HashMap<Uuid, bool>,
    whitelist: HashSet<Uuid>,
    pub using_whitelist: bool,
    pub whitelist_message: Component,
}

impl Default for StoredPlayerLists {
    fn default() -> Self {
        Self {
            bans: HashMap::new(),
            ip_bans: HashMap::new(),
            ops: HashMap::new(),
            whitelist: HashSet::new(),
            using_whitelist: false,
            whitelist_message: Component::literal("You are not whitelisted on this server!"),
        }
    }
}

impl StoredPlayerLists {
    pub(crate) fn load(
        directory: &Path,
        using_whitelist: bool,
        whitelist_message: Option<String>,
    ) -> io::Result<Self> {
        let mut lists = Self {
            using_whitelist,
            ..Self::default()
        };
        if let Some(message) = whitelist_message {
            lists.whitelist_message = legacy_motd::deserialize(&message);
        }
        // UserBanListEntry accepts a UUID-only Bukkit ban. NameAndId.fromJson
        // requires both fields for whitelist and op entries.
        for row in entries(directory, "banned-players.json")? {
            if let Some(uuid) = uuid(&row)
                && let Some(ban) = BanListEntry::from_json(&row)
            {
                lists.bans.insert(uuid, ban);
            }
        }
        for row in entries(directory, "banned-ips.json")? {
            if let Some(ip) = row["ip"].as_str()
                && let Some(ban) = BanListEntry::from_json(&row)
            {
                lists.ip_bans.insert(ip.to_owned(), ban);
            }
        }
        for row in entries(directory, "whitelist.json")? {
            if row["name"].is_string()
                && let Some(uuid) = uuid(&row)
            {
                lists.whitelist.insert(uuid);
            }
        }
        for row in entries(directory, "ops.json")? {
            if row["name"].is_string()
                && let Some(uuid) = uuid(&row)
            {
                let bypass = &row["bypassesPlayerLimit"];
                let bypasses_limit = bypass.as_bool().unwrap_or_else(|| {
                    bypass
                        .as_str()
                        .is_some_and(|value| value.eq_ignore_ascii_case("true"))
                });
                lists.ops.insert(uuid, bypasses_limit);
            }
        }
        Ok(lists)
    }

    pub(super) fn user_ban(&mut self, uuid: Uuid) -> Option<Component> {
        active_ban(&mut self.bans, &uuid, "multiplayer.disconnect.banned")
    }

    pub(super) fn ip_ban(&mut self, address: SocketAddr) -> Option<Component> {
        if self.ip_bans.is_empty() {
            return None;
        }
        // IpBanList.getIpFromAddress strips the slash and everything from
        // the first colon in InetSocketAddress.toString(). Java prints an
        // IPv6 socket as /[h:h:h:h:h:h:h:h]:port (uncompressed groups).
        let key = match address.ip() {
            std::net::IpAddr::V4(ip) => ip.to_string(),
            std::net::IpAddr::V6(ip) => format!("[{:x}", ip.segments()[0]),
        };
        active_ban(&mut self.ip_bans, &key, "multiplayer.disconnect.banned_ip")
    }

    pub(super) fn is_op(&self, uuid: Uuid) -> bool {
        self.ops.contains_key(&uuid)
    }

    pub(super) fn can_bypass_player_limit(&self, uuid: Uuid) -> bool {
        self.ops.get(&uuid).copied().unwrap_or(false)
    }

    pub(super) fn is_whitelisted(&self, uuid: Uuid) -> bool {
        !self.using_whitelist || self.is_op(uuid) || self.whitelist.contains(&uuid)
    }
}

fn active_ban<K: std::hash::Hash + Eq>(
    bans: &mut HashMap<K, BanListEntry>,
    key: &K,
    message: &str,
) -> Option<Component> {
    let entry = bans.get(key)?;
    if entry.expires.is_some_and(|date| date < Timestamp::now()) {
        bans.remove(key);
        return None;
    }
    Some(entry.disconnect(message))
}

fn uuid(row: &Value) -> Option<Uuid> {
    Uuid::from_string(row["uuid"].as_str()?).ok()
}

fn entries(directory: &Path, file: &str) -> io::Result<Vec<Value>> {
    match fs::read(directory.join(file)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| {
            io::Error::new(io::ErrorKind::InvalidData, format!("{file}: {error}"))
        }),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}
