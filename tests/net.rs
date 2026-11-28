//! Integration tests for the LAN multiplayer transport.
//!
//! These exercise real loopback TCP sockets through the public
//! `core::net` API — no GPU, no window, no game state. Timing is
//! bounded by generous deadlines because CI machines can be slow to
//! schedule the I/O threads.

use std::net::TcpStream;
use std::thread;
use std::time::{Duration, Instant};

use neworld::core::game::player::GameMode;
use neworld::core::net::client::{ClientEvent, NetClient};
use neworld::core::net::protocol::{
    ClientMessage, HOST_PEER_ID, PROTOCOL_VERSION, PeerInfo, Pose, ServerMessage, Welcome,
};
use neworld::core::net::server::{NetServer, ServerEvent};
use neworld::core::net::transport::{read_frame, write_frame};

/// Poll `f` until it returns `Some`, up to five seconds.
fn wait_for<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(value) = f() {
            return value;
        }
        if Instant::now() >= deadline {
            panic!("timed out waiting for {what}");
        }
        thread::sleep(Duration::from_millis(5));
    }
}

fn host_peer() -> PeerInfo {
    PeerInfo {
        id: HOST_PEER_ID,
        name: "Host".to_owned(),
        pose: Pose::new([0.0, 128.0, 0.0], 0.0, 0.0),
        game_mode: GameMode::Survival,
    }
}

fn welcome_for(id: u64, name: &str) -> Welcome {
    Welcome {
        protocol: PROTOCOL_VERSION,
        player_id: id,
        world_name: "transport-test".to_owned(),
        seed: 0xC0FF_EE00,
        spawn: Pose::new([2.0, 128.0, 0.0], 0.5, -0.25),
        game_time: 1234,
        players: vec![
            host_peer(),
            PeerInfo {
                id,
                name: name.to_owned(),
                pose: Pose::new([2.0, 128.0, 0.0], 0.5, -0.25),
                game_mode: GameMode::Survival,
            },
        ],
        modified_chunks: vec![[0, 0, 0], [1, 0, -1]],
        block_mapping: vec!["empty".to_owned(), "base:stone".to_owned()],
    }
}

#[test]
fn handshake_welcome_and_chat_roundtrip() {
    let server = NetServer::start("127.0.0.1:0".parse().expect("bind addr")).expect("start server");
    let addr = server.local_addr();
    assert_eq!(server.peer_count(), 0);

    let client = NetClient::connect(addr, "Tester".to_owned());
    let id = wait_for("peer connect", || {
        server.poll().into_iter().find_map(|event| match event {
            ServerEvent::PeerConnected { id, name, .. } => {
                assert_eq!(name, "Tester");
                Some(id)
            }
            _ => None,
        })
    });
    assert_eq!(server.peer_count(), 1);
    assert_eq!(server.peer_list(), vec![(id, "Tester".to_owned())]);

    assert!(server.send_to(id, &ServerMessage::Welcome(welcome_for(id, "Tester"))));
    let welcome = wait_for("welcome", || {
        client.poll().into_iter().find_map(|event| match event {
            ClientEvent::Message(ServerMessage::Welcome(welcome)) => Some(welcome),
            ClientEvent::Disconnected(reason) => panic!("client disconnected: {reason}"),
            _ => None,
        })
    });
    assert_eq!(welcome.player_id, id);
    assert_eq!(welcome.seed, 0xC0FF_EE00);
    assert_eq!(welcome.modified_chunks.len(), 2);
    assert_eq!(welcome.block_mapping[1], "base:stone");

    // Client → server chat. `send` only reports "queued"; retry briefly
    // because the writer slot is published just before the welcome.
    wait_for("client send ready", || {
        client
            .send(&ClientMessage::Chat {
                text: "hello hosts".to_owned(),
            })
            .then_some(())
    });
    let got = wait_for("server chat", || {
        server.poll().into_iter().find_map(|event| match event {
            ServerEvent::Message {
                id: from,
                message: ClientMessage::Chat { text },
            } if from == id => Some(text),
            _ => None,
        })
    });
    assert_eq!(got, "hello hosts");

    // Server → client broadcast chat.
    server.broadcast(&ServerMessage::Chat {
        name: "Host".to_owned(),
        text: "welcome".to_owned(),
    });
    let got = wait_for("client chat", || {
        client.poll().into_iter().find_map(|event| match event {
            ClientEvent::Message(ServerMessage::Chat { text, .. }) => Some(text),
            _ => None,
        })
    });
    assert_eq!(got, "welcome");

    // Player state is forwarded verbatim.
    assert!(client.send(&ClientMessage::PlayerState {
        pose: Pose::new([1.0, 2.0, 3.0], 0.25, 0.5),
        game_mode: GameMode::Creative,
    }));
    let state = wait_for("player state", || {
        server.poll().into_iter().find_map(|event| match event {
            ServerEvent::Message {
                message: ClientMessage::PlayerState { pose, game_mode },
                ..
            } => Some((pose, game_mode)),
            _ => None,
        })
    });
    assert_eq!(state.0.pos, [1.0, 2.0, 3.0]);
    assert_eq!(state.1, GameMode::Creative);

    drop(client);
    let reason = wait_for("peer disconnect", || {
        server.poll().into_iter().find_map(|event| match event {
            ServerEvent::PeerDisconnected { id: gone, reason } if gone == id => Some(reason),
            _ => None,
        })
    });
    assert!(!reason.is_empty());
    assert_eq!(server.peer_count(), 0);
}

#[test]
fn welcome_lists_every_player_and_snapshots_chunk_coords() {
    let server = NetServer::start("127.0.0.1:0".parse().expect("bind addr")).expect("server");
    let client = NetClient::connect(server.local_addr(), "Second".to_owned());
    let id = wait_for("peer connect", || {
        server.poll().into_iter().find_map(|event| match event {
            ServerEvent::PeerConnected { id, .. } => Some(id),
            _ => None,
        })
    });
    let welcome = welcome_for(id, "Second");
    assert_eq!(welcome.players.len(), 2);
    assert_eq!(welcome.players[0].id, HOST_PEER_ID);
    assert_eq!(welcome.players[1].name, "Second");

    server.send_to(
        id,
        &ServerMessage::ChunkSnapshot {
            coord: [0, 0, 0],
            data: vec![1, 2, 3, 4],
        },
    );
    let snapshot = wait_for("chunk snapshot", || {
        client.poll().into_iter().find_map(|event| match event {
            ClientEvent::Message(ServerMessage::ChunkSnapshot { coord, data }) => {
                Some((coord, data))
            }
            _ => None,
        })
    });
    assert_eq!(snapshot, ([0, 0, 0], vec![1, 2, 3, 4]));
}

#[test]
fn protocol_mismatch_is_kicked_during_handshake() {
    let server = NetServer::start("127.0.0.1:0".parse().expect("bind addr")).expect("server");
    let mut raw = TcpStream::connect(server.local_addr()).expect("connect");
    raw.set_read_timeout(Some(Duration::from_secs(5)))
        .expect("read timeout");
    write_frame(
        &mut raw,
        &ClientMessage::Hello {
            protocol: PROTOCOL_VERSION + 999,
            name: "Future".to_owned(),
        },
    )
    .expect("write hello");
    let reply: ServerMessage = read_frame(&mut raw).expect("read kick");
    match reply {
        ServerMessage::Kicked { reason } => {
            assert!(reason.contains("protocol mismatch"), "reason = {reason}");
        }
        other => panic!("expected Kicked, got {other:?}"),
    }
    // The server never announced a peer.
    thread::sleep(Duration::from_millis(50));
    assert_eq!(server.peer_count(), 0);
}

#[test]
fn address_parsing_defaults_and_errors() {
    use neworld::core::net::transport::parse_address;

    assert_eq!(
        parse_address("127.0.0.1", 25764).expect("bare ip"),
        "127.0.0.1:25764".parse().expect("addr")
    );
    assert_eq!(
        parse_address("127.0.0.1:1", 25764).expect("ip:port"),
        "127.0.0.1:1".parse().expect("addr")
    );
    assert!(parse_address("", 25764).is_err());
}
