//! LegacyQueryHandler runs once before TCP VarInt framing. A non-ping first
//! read continues unchanged into the normal handshake decoder.
use bytes::{BufMut, Bytes, BytesMut};
use rivet_protocol::protocol::status::ServerStatus;
use tokio::sync::watch;

use crate::server::status::{SERVER_VERSION, legacy_motd};

pub(super) fn response(
    first_read: &[u8],
    current: &watch::Receiver<ServerStatus>,
) -> Option<Bytes> {
    // The pinned Paper handler tests *inequality* with CUSTOM_PAYLOAD_PACKET_ID.
    // Both FE 01 and the standard 1.6 FE 01 FA MC|PingHost use the 127 response
    // with the unbranded server version and the full formatted MOTD.
    let old = match first_read {
        [0xfe] => true,
        [0xfe, 1] | [0xfe, 1, 0xfa, ..] => false,
        _ => return None,
    };
    let status = current.borrow();
    let players = status.players()?;
    let online = players.online();
    let max = players.max();
    let body = if old {
        // PaperLegacyStatusClient.getUnformattedMotd strips the delimiter
        // even when it did not introduce a valid formatting code.
        let plain = status.description().get_string().replace('§', "");
        let first_line = plain.split('\n').next().unwrap_or_default();
        format!("{first_line}§{online}§{max}")
    } else {
        let motd = legacy_motd::serialize(status.description());
        format!(
            "§1\0{protocol}\0{SERVER_VERSION}\0{motd}\0{online}\0{max}",
            protocol = i8::MAX
        )
    };
    let mut result = BytesMut::with_capacity(3 + body.len() * 2);
    result.put_u8(0xff);
    result.put_u16(body.encode_utf16().count() as u16);
    for unit in body.encode_utf16() {
        result.put_u16(unit);
    }
    Some(result.freeze())
}
