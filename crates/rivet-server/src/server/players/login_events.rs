//! Synchronous admission event state from PlayerList and CraftEventFactory.
//! The connection and profile are borrowed from the tick owner. Each callback
//! sees the preceding callback's edits, including an exception listener.
use std::net::SocketAddr;

use rivet_registry::core::GameProfile;
use rivet_text::Component;

use crate::server::level::structure_spawn_events::{
    NativeListenerError, NativeListenerId, NativePluginMetadata,
};
use crate::server::network::connection_id::ConnectionId;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginEventKind {
    ProfileWhitelistVerify,
    PlayerServerFullCheck,
    PlayerConnectionValidateLogin,
    PlayerLogin,
}

impl LoginEventKind {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::ProfileWhitelistVerify => "ProfileWhitelistVerifyEvent",
            Self::PlayerServerFullCheck => "PlayerServerFullCheckEvent",
            Self::PlayerConnectionValidateLogin => "PlayerConnectionValidateLoginEvent",
            Self::PlayerLogin => "PlayerLoginEvent",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginPhase {
    Login,
    Configuration,
}

#[derive(Debug)]
pub struct LoginContext<'a> {
    pub id: ConnectionId,
    pub profile: &'a GameProfile,
    /// Direct connections use the actual socket peer for both address getters.
    pub remote: SocketAddr,
    pub phase: LoginPhase,
}

/// org.bukkit.event.player.PlayerLoginEvent.Result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginResult {
    Allowed,
    KickFull,
    KickBanned,
    KickWhitelist,
    KickOther,
}

/// Writable fields correspond to the setters of the four Paper events.
/// PlayerLogin is only fired in login, after PlayerConnectionValidateLogin.
pub enum LoginEvent<'a> {
    ProfileWhitelistVerify {
        whitelist_enabled: bool,
        is_op: bool,
        whitelisted: &'a mut bool,
        kick_message: &'a mut Option<Component>,
    },
    PlayerServerFullCheck {
        allowed: &'a mut bool,
        kick_message: &'a mut Component,
    },
    PlayerConnectionValidateLogin {
        kick_message: &'a mut Option<Component>,
    },
    PlayerLogin {
        hostname: &'a str,
        result: &'a mut LoginResult,
        kick_message: &'a mut Option<Component>,
    },
}

impl LoginEvent<'_> {
    pub fn kind(&self) -> LoginEventKind {
        match self {
            Self::ProfileWhitelistVerify { .. } => LoginEventKind::ProfileWhitelistVerify,
            Self::PlayerServerFullCheck { .. } => LoginEventKind::PlayerServerFullCheck,
            Self::PlayerConnectionValidateLogin { .. } => {
                LoginEventKind::PlayerConnectionValidateLogin
            }
            Self::PlayerLogin { .. } => LoginEventKind::PlayerLogin,
        }
    }
}

pub type LoginListener =
    dyn Fn(&LoginContext<'_>, &mut LoginEvent<'_>) -> Result<(), NativeListenerError> + Send + Sync;

pub struct LoginListenerFailure {
    pub plugin: NativePluginMetadata,
    pub listener: NativeListenerId,
    pub message: String,
}

pub type LoginExceptionListener = dyn Fn(
        &LoginListenerFailure,
        &LoginContext<'_>,
        &mut LoginEvent<'_>,
    ) -> Result<(), NativeListenerError>
    + Send
    + Sync;
