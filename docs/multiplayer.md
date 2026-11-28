# LAN multiplayer

NEWorld's multiplayer is **LAN co-op over TCP**: one player hosts a
world from the in-game pause menu, everyone else connects from the title
screen with the host's address. There is no account system, no matchmaking
and no central server — a session is a direct socket between the host and
each client.

## Playing

Host:

1. Load a world (singleplayer flow).
2. Press **Esc** → **Open to LAN**.
3. The pause menu now shows `Hosting on <ip>:<port>`; share that address
   with the other players. The default port is `25764`; edit
   `mp_port` in `configs/options.toml` to change it (port `0` asks the OS
   for a free port).
4. **Close multiplayer** stops the listener and disconnects everyone.

Join:

1. From the title screen click **Multiplayer**.
2. Enter the host's address (`192.168.1.7:25764`, `192.168.1.7`, or a
   hostname — the default port is appended when omitted).
3. Enter a display name and click **Join game**.

Both instances must run the same build (matching `PROTOCOL_VERSION`).
On first use Windows Firewall will ask whether to allow inbound TCP for
`neworld.exe`; allow it on private networks or friends cannot connect.
Players must be reachable on the LAN (no NAT / port-forwarding logic is
implemented).

## What is synchronised

| Data | Direction | Notes |
|------|-----------|-------|
| World seed + spawn pose | host → client | client generates identical base terrain locally |
| Pre-existing block edits | host → client | modified chunks are downloaded lazily as they load (see below) |
| Player pose (10 Hz) | both directions | remote bodies are interpolated to render rate |
| Block break / place | client → host → everyone | host is authoritative and relays the edit |
| Chat lines | client → host → everyone | slash commands stay local |
| In-game clock | host → clients | sent every 5 s; clients snap when drift > 60 ticks |
| Join / leave | host → clients | roster updates |

Deliberately **not** synchronised in v1:

* random block ticks (grass spread, etc.) run independently on each peer
  and may drift apart over long sessions;
* inventories and held items are local to each player;
* slash commands (`/gamemode`, …) affect only the issuing client;
* entity/mob state — pigs are simulated locally on every peer and are not
  synchronised yet; two players standing in the same meadow may see
  different herds.

Known v1 edges:

* A client edit lands only if the host can load the target chunk (resident
  or stored on disk). Edits in chunks the host has never generated are
  dropped, leaving that client's copy locally modified.
* A client whose session drops keeps playing in its local copy; open the
  pause menu and use **Close multiplayer** to clear the stale session, or
  return to the title screen. There is no automatic reconnect.
* Re-joining downloads a fresh local cache from the host (the previous
  cache directory for that address+seed is deleted), so host edits always
  win over anything left over from an earlier session. Cache directories
  live under `worlds/mpcache_<address>_<seed>/` and are hidden from the
  singleplayer world list; they are safe to delete when not playing.

## Modified chunks

Terrain generation is deterministic from the world seed, so the client
only needs chunks whose blocks differ from fresh terrain. `World` records
every chunk a write transaction touches in `<world>/netdirty.bin`
(persisted across sessions). On join the host sends that list in the
`Welcome` packet; the client requests a compressed canonical snapshot for
each of those chunks as it loads them, and the host answers from its
resident chunk or its on-disk store.

Block edits made after the join are relayed directly. If a client receives
an edit for a chunk it has not loaded yet, it remembers the chunk and
downloads a snapshot when it does load.

> **Compatibility note.** `netdirty.bin` starts accumulating when this
> build first writes a world. A world saved by an older build has no
> sidecar, so block edits made *before* that world was first opened with
> this build cannot be replicated to clients — new edits are tracked from
> then on. Regenerating the world is the clean way to start hosting it.

Snapshots travel in the host's *canonical* block-id space (indexed by the
internal block names in `world.dat`). The client resolves each name
against its own registry, so a client whose block ids differ — a
different mod load order, for example — still reads the right blocks.
Unknown names fall back to air and are logged.

## Architecture

```
core/net/                  transport, no GPU
  protocol.rs              bincode message enums + versioned handshake
  transport.rs             u32-LE length framing, address parsing, errors
  server.rs                threaded TCP listener (accept + reader + writer)
  client.rs                threaded TCP connector (reader + writer)
  session.rs               remote-player interpolation + UI status types

client/game/net.rs         Game glue: welcomes, roster/state broadcast,
                           chunk snapshots, block/chat replication
client/render/player_rendering.rs + shaders/player.wgsl
                           instanced box avatars + nametags (HUD)
client/menus/multiplayer_menu.rs
                           direct-connect form
```

Threading is strict: sockets live on dedicated I/O threads, and the game
thread only exchanges channel messages, so a slow peer can never stall
the render loop. The host's `NetServer` and the client's `NetClient` both
poll non-blocking event queues once per simulation tick.

The protocol is a serde enum encoded with **bincode 2** behind a 4-byte
length prefix (8 MiB frame cap). `PROTOCOL_VERSION` is exchanged in
`Hello` / `Welcome`; bincode has no field names or schema, so a mismatched
peer is kicked instead of risking a silently mis-decoded message.

## Security model

This is **trusted-LAN co-op**, not a public server:

* no authentication — anyone who can reach the port can join;
* no server-side placement validation — clients can request arbitrary
  block writes within their loaded chunks (the host still applies them
  through the normal simulation path);
* frames, player names and chat lines are size/clamp checked, and chunk
  snapshots are validated by the chunk codec (magic/version/zstd length);
* bind is `0.0.0.0` on the configured port. Do not expose it to the
  public internet.

## Tests

* `tests/net.rs` — real loopback handshake, welcome, chat, state relay,
  protocol-mismatch kick, disconnect.
* `tests/multiplayer_world.rs` — modified-chunk tracking and its
  persistence, canonical snapshot transfer between registries with
  different block ids, codec round-trip.
* Unit tests in `core/net/{transport,session}.rs`,
  `client/render/player_rendering.rs`, `client/game/hud.rs` (nametag
  projection).
