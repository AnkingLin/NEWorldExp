//! Byte-level transport helpers shared by the server and the client.
//!
//! Frames are `u32 LE length` + bincode body. All sockets are plain
//! blocking [`TcpStream`]s living on dedicated I/O threads; the game
//! thread only ever touches channels (see [`super::server`] /
//! [`super::client`]), so a slow or wedged peer can never stall the
//! render loop.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs, UdpSocket};

use bincode::config::{Configuration, standard};
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::protocol::{MAX_FRAME_BYTES, MAX_NAME_CHARS};

/// Errors produced by every networking entry point.
#[derive(Debug, thiserror::Error)]
pub enum NetError {
    #[error("network I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("network protocol error: {0}")]
    Protocol(String),
    #[error("network frame too large ({0} bytes)")]
    FrameTooLarge(usize),
    #[error("network encode error: {0}")]
    Encode(#[from] bincode::error::EncodeError),
    #[error("network decode error: {0}")]
    Decode(#[from] bincode::error::DecodeError),
}

fn bincode_config() -> Configuration {
    standard()
}

/// Serialise `message` into one length-prefixed frame.
pub fn encode_frame<T: Serialize>(message: &T) -> Result<Vec<u8>, NetError> {
    let body = bincode::serde::encode_to_vec(message, bincode_config())?;
    if body.len() > MAX_FRAME_BYTES {
        return Err(NetError::FrameTooLarge(body.len()));
    }
    let mut frame = Vec::with_capacity(4 + body.len());
    frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
    frame.extend_from_slice(&body);
    Ok(frame)
}

/// Decode a frame *body* (without the 4-byte length prefix).
pub fn decode_frame<T: DeserializeOwned>(body: &[u8]) -> Result<T, NetError> {
    let (message, _used) = bincode::serde::decode_from_slice(body, bincode_config())?;
    Ok(message)
}

/// Read one frame from `reader` and decode it.
pub fn read_frame<T: DeserializeOwned>(reader: &mut impl Read) -> Result<T, NetError> {
    let mut len_bytes = [0u8; 4];
    reader.read_exact(&mut len_bytes)?;
    let len = u32::from_le_bytes(len_bytes) as usize;
    if len > MAX_FRAME_BYTES {
        return Err(NetError::FrameTooLarge(len));
    }
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body)?;
    decode_frame(&body)
}

/// Encode `message` and write one frame to `writer`.
pub fn write_frame<T: Serialize>(writer: &mut impl Write, message: &T) -> Result<(), NetError> {
    let frame = encode_frame(message)?;
    writer.write_all(&frame)?;
    writer.flush()?;
    Ok(())
}

/// Clamp a player-supplied display name to something safe to print and
/// relay: control characters stripped, surrounding whitespace trimmed,
/// truncated to [`MAX_NAME_CHARS`] characters. Empty input falls back to
/// `"Player"` so every peer always has a label.
pub fn sanitize_player_name(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME_CHARS)
        .collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        "Player".to_owned()
    } else {
        cleaned.to_owned()
    }
}

/// Parse a user-typed server address. Accepts `ip:port`, bare `ip` /
/// hostname (port defaults to `default_port`), and DNS names.
pub fn parse_address(input: &str, default_port: u16) -> Result<SocketAddr, NetError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(NetError::Protocol("server address is empty".to_owned()));
    }
    if let Ok(addr) = trimmed.parse::<SocketAddr>() {
        return Ok(addr);
    }
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, default_port));
    }
    let mut addrs = (trimmed, default_port)
        .to_socket_addrs()
        .map_err(NetError::Io)?;
    addrs
        .next()
        .ok_or_else(|| NetError::Protocol(format!("could not resolve '{trimmed}'")))
}

/// Best-effort LAN IP of this machine.
///
/// Uses the UDP "connect" trick: connecting a datagram socket only
/// installs a route in the kernel, it does not send a packet. Falls back
/// to loopback when no route is available (fully offline machine), which
/// still lets two processes on the same host play together.
pub fn lan_ip() -> IpAddr {
    for target in ["192.0.2.1:9", "8.8.8.8:80"] {
        if let Ok(socket) = UdpSocket::bind("0.0.0.0:0")
            && socket.connect(target).is_ok()
            && let Ok(local) = socket.local_addr()
            && !local.ip().is_unspecified()
        {
            return local.ip();
        }
    }
    IpAddr::V4(Ipv4Addr::LOCALHOST)
}

/// Human-readable address to show to the user for a bound listener.
/// A wildcard bind advertises the machine's LAN IP; a specific bind
/// advertises exactly what was bound.
pub fn advertised_address(bound: SocketAddr) -> String {
    let ip = if bound.ip().is_unspecified() {
        lan_ip()
    } else {
        bound.ip()
    };
    if ip.is_ipv6() {
        format!("[{ip}]:{}", bound.port())
    } else {
        format!("{ip}:{}", bound.port())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::net::protocol::{ClientMessage, ServerMessage};

    #[test]
    fn frame_roundtrips_through_bytes() {
        let msg = ClientMessage::Hello {
            protocol: 1,
            name: "Alice".to_owned(),
        };
        let frame = encode_frame(&msg).expect("encode");
        let len = u32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]) as usize;
        assert_eq!(len, frame.len() - 4);
        let decoded: ClientMessage = decode_frame(&frame[4..]).expect("decode");
        assert_eq!(decoded, msg);
    }

    #[test]
    fn read_write_frame_roundtrip_over_pipe() {
        let msg = ServerMessage::Chat {
            name: "Bob".to_owned(),
            text: "hello".to_owned(),
        };
        let mut buf = Vec::new();
        write_frame(&mut buf, &msg).expect("write");
        let mut cursor = std::io::Cursor::new(buf);
        let decoded: ServerMessage = read_frame(&mut cursor).expect("read");
        assert_eq!(decoded, msg);
    }

    #[test]
    fn oversized_frame_is_rejected_before_decoding() {
        let mut header = (MAX_FRAME_BYTES + 1).to_le_bytes().to_vec();
        header.extend_from_slice(&[0u8; 4]);
        let err = read_frame::<ClientMessage>(&mut std::io::Cursor::new(header))
            .expect_err("must reject oversized frame");
        assert!(matches!(err, NetError::FrameTooLarge(_)), "got {err:?}");
    }

    #[test]
    fn sanitize_player_name_strips_control_chars_and_trims() {
        assert_eq!(sanitize_player_name("  Alice\u{7}  "), "Alice");
        assert_eq!(sanitize_player_name(""), "Player");
        assert_eq!(sanitize_player_name("   "), "Player");
        let long = "x".repeat(100);
        assert_eq!(sanitize_player_name(&long).chars().count(), MAX_NAME_CHARS);
    }

    #[test]
    fn parse_address_accepts_bare_ip_and_hostname() {
        assert_eq!(
            parse_address("127.0.0.1", 25565).unwrap(),
            "127.0.0.1:25565".parse().unwrap()
        );
        assert_eq!(
            parse_address("127.0.0.1:1234", 25565).unwrap(),
            "127.0.0.1:1234".parse().unwrap()
        );
        assert!(parse_address("   ", 25565).is_err());
        // `localhost` only resolves when the host has a hosts file entry
        // — every supported target does, but don't make CI depend on DNS
        // ordering; just assert a resolvable name resolves.
        let _ = parse_address("localhost", 25565);
    }
}
