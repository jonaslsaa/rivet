//! PlayerList.canPlayerLogin, CraftEventFactory.handleLoginResult and
//! ServerLoginPacketListenerImpl's WAITING_FOR_DUPE_DISCONNECT state.
//! The same tick-owned UUID index backs the capacity and duplicate checks.
use std::sync::Arc;

use rivet_registry::core::GameProfile;
use rivet_text::Component;
use rivet_util::mth::Uuid;
use tokio::sync::oneshot;

use super::StoredPlayerLists;
use super::login_events::{LoginContext, LoginEvent, LoginPhase, LoginResult};
use crate::server::level::structure_spawn_events::{
    NativeStructureEventRegistry, StructureSpawnDispatchError, TracingStructureEventDiagnostics,
};
use crate::server::level::world_events::NativeWorldEventHost;
use crate::server::network::connection_id::ConnectionId;
use crate::server::network::packet_listener::DisconnectReason;
use crate::server::player::PlayerIndices;
use crate::server::tick::TickContext;
use crate::server::tick::channels::{LoginCheck, LoginDecision};
use crate::server::tick::registry::ConnectionRegistry;

pub(crate) struct PlayerList {
    pub(crate) indices: PlayerIndices,
    pub(crate) native_events: Option<Arc<NativeWorldEventHost>>,
    lists: StoredPlayerLists,
    max_players: i32,
    waiting: Vec<WaitingLogin>,
}

struct WaitingLogin {
    id: ConnectionId,
    uuid: Uuid,
    compression_sent: Option<oneshot::Receiver<()>>,
    finished: oneshot::Sender<Result<Uuid, DisconnectReason>>,
}

impl PlayerList {
    pub(crate) fn new(lists: StoredPlayerLists, max_players: i32) -> Self {
        Self {
            lists,
            max_players,
            indices: PlayerIndices::default(),
            native_events: None,
            waiting: Vec::new(),
        }
    }

    /// Runs in both the dedicated server and login-only library boots. Each
    /// returned connection needs one play disconnect through the normal sender.
    pub(crate) fn tick_logins(&mut self, ctx: &mut TickContext) -> Vec<ConnectionId> {
        self.native_events.get_or_insert_with(|| {
            let host = NativeWorldEventHost::start_on_current_thread(
                Arc::new(TracingStructureEventDiagnostics),
                Arc::clone(&ctx.shutdown),
            );
            // The native plugin load list at dedicated server startup is empty.
            host.finish_loading();
            Arc::new(host)
        });
        let mut disconnect = Vec::new();
        let connections = &mut *ctx.connections;
        self.waiting.retain_mut(|waiting| {
            if waiting.finished.is_closed() || !connections.contains(waiting.id) {
                return false;
            }
            if let Some(compression) = &mut waiting.compression_sent {
                match compression.try_recv() {
                    Err(oneshot::error::TryRecvError::Closed) => return false,
                    Err(oneshot::error::TryRecvError::Empty) => return true,
                    Ok(()) => waiting.compression_sent = None,
                }
                if let Some(old) = self.indices.connection_for(&waiting.uuid) {
                    disconnect.push(old);
                }
            }
            true
        });
        // Complete after removal from the world, not just when the disconnect
        // has been enqueued. Every waiter keeps its own socket deadline.
        let mut i = 0;
        while i < self.waiting.len() {
            let waiting = &self.waiting[i];
            if waiting.compression_sent.is_none()
                && self.indices.connection_for(&waiting.uuid).is_none()
            {
                let waiting = self.waiting.swap_remove(i);
                let _ = waiting.finished.send(connections.session_id());
            } else {
                i += 1;
            }
        }
        for LoginCheck {
            id,
            profile,
            hostname,
            reply,
        } in connections.take_login_checks()
        {
            if reply.is_closed() || !connections.contains(id) {
                continue;
            }
            let decision = self.verify_login(connections, id, &profile, &hostname);
            let _ = reply.send(decision);
        }
        disconnect
    }

    fn verify_login(
        &mut self,
        connections: &mut ConnectionRegistry,
        id: ConnectionId,
        profile: &GameProfile,
        hostname: &str,
    ) -> Result<LoginDecision, DisconnectReason> {
        let context = LoginContext {
            id,
            profile,
            remote: connections.get(id).expect("registered login").remote(),
            phase: LoginPhase::Login,
        };
        let (message, legacy_allow) = self
            .handle_login_result(&context, Some(hostname))
            .map_err(|error| DisconnectReason::Unsupported(error.to_string()))?;
        if let Some(message) = message {
            return Ok(LoginDecision::Rejected(Box::new(message)));
        }
        if legacy_allow {
            connections.remember_legacy_allow(id);
        }
        // In direct offline mode the profile's UUID is the duplicate key.
        // Paper checks capacity before asking the old player to disconnect.
        if self.indices.connection_for(&profile.id()).is_some() {
            let (compression_sent, ready) = oneshot::channel();
            let (finish, finished) = oneshot::channel();
            self.waiting.push(WaitingLogin {
                id,
                uuid: profile.id(),
                compression_sent: Some(ready),
                finished: finish,
            });
            return Ok(LoginDecision::WaitForDuplicate {
                compression_sent,
                finished,
            });
        }
        Ok(LoginDecision::Accepted(connections.session_id()?))
    }

    /// ServerConfigurationPacketListenerImpl.handleConfigurationFinished
    /// changes outbound protocol to PLAY before either check. Duplicate UUID
    /// wins here, even if the server filled during configuration.
    pub(crate) fn check_configuration(
        &mut self,
        connections: &ConnectionRegistry,
        id: ConnectionId,
        profile: &GameProfile,
    ) -> Result<Option<(Component, DisconnectReason)>, StructureSpawnDispatchError> {
        if self.indices.connection_for(&profile.id()).is_some() {
            return Ok(Some((
                duplicate_message(),
                DisconnectReason::DuplicateLogin,
            )));
        }
        let connection = connections.get(id).expect("registered play handoff");
        let context = LoginContext {
            id,
            profile,
            remote: connection.remote(),
            phase: LoginPhase::Configuration,
        };
        let (message, _) = self.handle_login_result(&context, None)?;
        if connection.legacy_login_allowed {
            return Ok(None);
        }
        Ok(message.map(|message| (message, DisconnectReason::LoginRejected)))
    }

    /// The deprecated PlayerLoginEvent only fires in login. When it changed
    /// the result to ALLOWED, Paper saves that override on this connection.
    fn handle_login_result(
        &mut self,
        context: &LoginContext<'_>,
        hostname: Option<&str>,
    ) -> Result<(Option<Component>, bool), StructureSpawnDispatchError> {
        let registry = self
            .native_events
            .as_ref()
            .expect("login tick initialized the native host")
            .registry();
        let (result, mut message) = can_player_login(
            &mut self.lists,
            self.indices.len(),
            self.max_players,
            context,
            registry,
        )?;
        registry.dispatch_login(
            context,
            &mut LoginEvent::PlayerConnectionValidateLogin {
                kick_message: &mut message,
            },
        )?;
        if let Some(hostname) = hostname {
            // HorriblePlayerLoginEventHack.execute returns the validate
            // event's message directly when PlayerLogin has no listeners.
            let original = if message.is_none() {
                LoginResult::Allowed
            } else {
                result
            };
            let mut result = original;
            let fired = registry.dispatch_login(
                context,
                &mut LoginEvent::PlayerLogin {
                    hostname,
                    result: &mut result,
                    kick_message: &mut message,
                },
            )?;
            if fired && result == LoginResult::Allowed {
                return Ok((None, result != original));
            }
        }
        Ok((message, false))
    }
}

pub(crate) fn duplicate_message() -> Component {
    Component::translatable("multiplayer.disconnect.duplicate_login")
}

fn can_player_login(
    lists: &mut StoredPlayerLists,
    online: usize,
    max_players: i32,
    context: &LoginContext<'_>,
    registry: &NativeStructureEventRegistry,
) -> Result<(LoginResult, Option<Component>), StructureSpawnDispatchError> {
    let id = context.profile.id();
    if let Some(ban) = lists.user_ban(id) {
        return Ok((LoginResult::KickBanned, Some(ban)));
    }

    let mut whitelisted = lists.is_whitelisted(id);
    let mut message = Some(lists.whitelist_message.clone());
    registry.dispatch_login(
        context,
        &mut LoginEvent::ProfileWhitelistVerify {
            whitelist_enabled: lists.using_whitelist,
            is_op: lists.is_op(id),
            whitelisted: &mut whitelisted,
            kick_message: &mut message,
        },
    )?;
    if !whitelisted {
        return Ok((
            LoginResult::KickWhitelist,
            message.or_else(|| Some(lists.whitelist_message.clone())),
        ));
    }
    if let Some(ban) = lists.ip_ban(context.remote) {
        return Ok((LoginResult::KickBanned, Some(ban)));
    }

    let mut allowed = (online as i32) < max_players || lists.can_bypass_player_limit(id);
    let mut message = Component::translatable("multiplayer.disconnect.server_full");
    registry.dispatch_login(
        context,
        &mut LoginEvent::PlayerServerFullCheck {
            allowed: &mut allowed,
            kick_message: &mut message,
        },
    )?;
    if allowed {
        Ok((LoginResult::Allowed, None))
    } else {
        Ok((LoginResult::KickFull, Some(message)))
    }
}
