//! `net.minecraft.network.protocol.login.ClientboundLoginDisconnectPacket`.
//! Login uses a lenient JSON component under the empty registry context.
//! The common configuration/play disconnect uses network NBT.
use std::sync::OnceLock;

use rivet_serialization::json_ops::JsonOps;
use rivet_text::{Component, component_serialization};

use super::packet_types::clientbound_login_disconnect;
use crate::codec::byte_buf_codecs::{from_codec, lenient_json};
use crate::codec::{StreamCodec, apply, composite_1};
use crate::friendly_byte_buf::{FriendlyByteBuf, MAX_COMPONENT_STRING_LENGTH};
use crate::protocol::packet::Packet;
use crate::protocol::packet_type::PacketType;

#[derive(Clone, Debug, PartialEq)]
pub struct ClientboundLoginDisconnectPacket {
    reason: Component,
}

impl ClientboundLoginDisconnectPacket {
    pub fn new(reason: Component) -> Self {
        Self { reason }
    }

    pub fn reason(&self) -> &Component {
        &self.reason
    }

    pub fn stream_codec() -> StreamCodec<FriendlyByteBuf, Self> {
        // Cache ComponentSerialization's recursive codec graph once, as for status.
        static CODEC: OnceLock<StreamCodec<FriendlyByteBuf, ClientboundLoginDisconnectPacket>> =
            OnceLock::new();
        CODEC
            .get_or_init(|| {
                let component = apply(
                    lenient_json(MAX_COMPONENT_STRING_LENGTH),
                    from_codec(JsonOps::INSTANCE, component_serialization::codec()),
                );
                composite_1(component, |packet: &Self| packet.reason.clone(), Self::new)
            })
            .clone()
    }
}

impl Packet for ClientboundLoginDisconnectPacket {
    fn packet_type(&self) -> PacketType {
        clientbound_login_disconnect()
    }
}
