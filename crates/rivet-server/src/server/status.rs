//! MinecraftServer.buildServerStatus and StandardPaperServerListPingEventImpl.
//! The tick thread publishes immutable responses. A ping reads the latest
//! response when handling status_request, even if the handshake was earlier.
use rivet_protocol::protocol::status::{NameAndId, Players, ServerStatus, Version};
use rivet_util::mth::{self, Uuid};
use rivet_util::random::{LegacyRandomSource, random_support};
use rivet_util::util::shuffle;
use tokio::sync::watch;

use super::dedicated::DedicatedServerProperties;
use super::network::server_handshake_packet_listener::PROTOCOL_VERSION;
use super::player::ServerPlayer;

pub(crate) mod legacy_motd;

pub(crate) const SERVER_VERSION: &str = "26.2";
const STATUS_EXPIRE_TIME_NANOS: i64 = 5_000_000_000;

pub struct StatusCache {
    current: watch::Sender<ServerStatus>,
    last_refresh_ns: Option<i64>,
    sample_count: usize,
    hide_online_players: bool,
    random: LegacyRandomSource,
}

impl StatusCache {
    pub fn new(properties: &DedicatedServerProperties) -> Self {
        let initial = ServerStatus::new(
            legacy_motd::deserialize(&properties.motd),
            Some(Players::new(properties.max_players, 0, Vec::new())),
            Some(Version::new(
                format!("Paper {SERVER_VERSION}"),
                PROTOCOL_VERSION,
            )),
            properties.favicon.clone(),
            false,
        );
        Self {
            current: watch::channel(initial).0,
            last_refresh_ns: None,
            sample_count: properties.sample_count,
            hide_online_players: properties.hide_online_players,
            random: LegacyRandomSource::new(random_support::generate_unique_seed()),
        }
    }

    pub fn subscribe(&self) -> watch::Receiver<ServerStatus> {
        self.current.subscribe()
    }

    /// PlayerList.placeNewPlayer invalidates the sample. Disconnect and
    /// changes to allowsListing wait for the normal five-second refresh.
    pub(crate) fn invalidate(&mut self) {
        self.last_refresh_ns = None;
    }

    pub(crate) fn tick<'a>(
        &mut self,
        now_ns: i64,
        players: impl ExactSizeIterator<Item = (&'a ServerPlayer, bool)>,
    ) {
        let count = players.len();
        let refresh = self
            .last_refresh_ns
            .is_none_or(|last| now_ns.wrapping_sub(last) >= STATUS_EXPIRE_TIME_NANOS);
        let status = self.current.borrow();
        let previous = status.players().expect("status includes players");
        if !refresh && previous.online() == count as i32 {
            return;
        }
        // The event uses the current online count even between cache builds.
        let sample = if !refresh {
            previous.sample().to_vec()
        } else if self.hide_online_players {
            Vec::new()
        } else {
            let size = count.min(self.sample_count);
            let offset = mth::next_int(&mut self.random, 0, (count - size) as i32);
            let mut sample = players
                .skip(offset as usize)
                .take(size)
                .map(|(player, listed)| {
                    if listed {
                        NameAndId::new(player.uuid(), player.name().to_owned())
                    } else {
                        NameAndId::new(Uuid { most: 0, least: 0 }, "Anonymous Player".into())
                    }
                })
                .collect::<Vec<_>>();
            shuffle(&mut sample, &mut self.random);
            sample
        };
        if refresh {
            self.last_refresh_ns = Some(now_ns);
        }
        let response = ServerStatus::new(
            status.description().clone(),
            Some(Players::new(previous.max(), count as i32, sample)),
            status.version().cloned(),
            status.favicon().cloned(),
            status.enforces_secure_chat(),
        );
        drop(status);
        self.current.send_replace(response);
    }
}
