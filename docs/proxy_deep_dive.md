# Proxy deep dive (Dec 2026)

Line numbers in sections 1–4 are from before the fixes (`ui-redesign`, 2026-12-02).

## Status (2026-12-02)
| Item | State |
|---|---|
| A. Positions and voice reliable | **Fixed**: both sent unreliable |
| A. Steam lanes | **Not done**: steamworks-rs 0.11 can't set a message's lane. Needs a crate upgrade or raw `sys` calls |
| B. Backlog replays history | **Fixed**: `WorldManager::set_backlogged` holds deltas to a backed-up peer, then sends one full chunk per held chunk (`ListenInitialResponse`) when it recovers. Test: `sim_backlogged_listener_gets_one_resync` |
| B. Steam send limits | **Fixed**: `SendRateMax` and `SendBufferSize` set to 4 MB on every connection |
| C. Flush before sleep | **Fixed**: flush moved to the end of the loop pass |
| D. Rollback on peer drop | **Fixed**: listeners ignore the host's stored copy for 10s after their writer leaves, and publish their own. Test: `sim_writer_leaving_does_not_roll_back_terrain` |
| E. Host leaving ends the lobby | **Not done**: this is the server-box / host-migration decision |
| F. Map thread | **Fixed**: thread ends with the session, nothing is drawn while the map is off, and the host's net-thread → image-thread → net-thread round trip is gone |
| G. Lua string copies per chunk | **Fixed**: `ewext.send_world_chunk(x, y)` encodes and sends natively. Layout is pinned by tests on both sides |
| H. Clone, per-peer re-encode | **Fixed**: `send` moves the buffer, and `send_to` encodes once for several peers |
| Simplification 1, 2, 4 | **Done** |
| Simplification 3 (typed protocol) | **Not done**: no speed gain, touches every Lua reader, and can't be tested here without two Noitas |

None of this has been run in a real two-player game yet; everything above is covered only by the in-memory sim tests.

### Second pass (fresh read, same day)
| Finding | State |
|---|---|
| A player's **Noita crashes** but their proxy stays in the lobby: nothing freed the chunks they wrote, so everyone else stayed stuck listening to a writer that had stopped | **Fixed**: `NoitaDisconnected` now frees the chunks like a peer leaving (net.rs, both the receive side and the host's own game) |
| My Steam limits were per-connection options. A rejected option would fail `connect_p2p`, which is an `expect`, so the net thread would panic | **Fixed**: set once as global defaults through `steamworks-sys`; a rejection only logs a warning |
| Unreliable sends bypass the backlog, so a full Steam buffer would log a warning for every position and voice frame | **Fixed**: `LimitExceeded` on an unreliable send is a silent drop |
| **One Opus decoder shared by every speaker** (audio.rs). With 3+ players, or when your own voice comes back through loopback, decoder state from one stream corrupts another | **Fixed**: one decoder per speaker |
| DES `DeleteEntity` removed the entity before taking it out of the R-tree, so the tree entry stayed. A later `RequestAuthority` then handed out authority over a deleted entity | **Fixed**, with test `deleted_entity_leaves_the_tree` |
| Saves were `fs::write` straight over the old file; a crash mid-write left a truncated save that loads as an empty world | **Fixed**: write a temp file, then rename |
| Host saves world, entities and flags only when the proxy shuts down cleanly. A crash or kill loses the run's storage | Open: periodic save (e.g. every few minutes) |
| Tangled host sends to clients one after another in a single task, awaiting each stream. One slow client delays everyone, and the DashMap shard lock is held across `.await` | Open: only matters in non-Steam (QUIC) mode |
| `net.update()` in Lua drains every queued message in one frame. After a stall, the catch-up frame takes a long time | Open: cap messages per frame, if a frame-time measurement shows it |
| Proxy indexes local mod messages without length checks (`raw_msg[0]`, `data[1..]`, `NoitaWorldUpdate::load` asserts); a malformed message panics the net thread | Open: low risk, since only the local mod sends these |

## 1. What runs where

```
 Noita.exe (32-bit, one sim thread)                    noita_proxy.exe (separate process)
 ┌──────────────────────────────┐   TCP 127.0.0.1:21251  ┌──────────────────────────────────────────┐
 │ Lua mod (quant.ew)           │  len-prefixed bitcode  │ net thread: NetManager::start_inner loop │
 │   world_sync.lua ─ encode ──►│ ewext (Rust DLL)       │   every 8ms:                             │
 │   player_sync, inventory...  │  MessageSocket         │   1 flush writes to Noita                │
 │ ewext: entity_sync (DES),    │  + reader thread  ◄───►│   2 kick/ban                             │
 │   world decode, net          │                        │   3 Steam/QUIC recv → handle_net_msg     │
 └──────────────────────────────┘                        │   4 Noita recv → handle_mod_message_2    │
                                                         │   5 health/speed share (1/s)             │
                                                         │   6 WorldManager emit → send             │
                                                         │   7 world.update() (unload/request)      │
                                                         │   8 inbound deltas → write to Noita      │
                                                         │   9 DES pending → send                   │
                                                         │  10 voice capture → broadcast            │
                                                         │  11 chunk map images                     │
                                                         │ map-image thread (16ms poll, never ends) │
                                                         │ audio threads (cpal/opus)                │
                                                         │ UI thread (egui)                         │
                                                         └──────────────┬───────────────────────────┘
                                                                        │ lz4(bitcode(NetMsg))
                                         Steam: full mesh P2P, 1 connection per peer, 1 lane
                                         Tangled (QUIC): star, every packet relayed by the host
```

### The two transports
- **Steam** ([steam_networking.rs](../noita_proxy/src/net/steam_networking.rs)): every peer `connect_p2p`s every other peer (line 377). Peer-to-peer data goes direct (or via Valve relays); only "to host" messages go to the host. Reliable sends that hit `LimitExceeded` go into a per-peer backlog. If the backlog stays stuck for 30s (line 126), the host kicks that peer, or a client leaves.
- **Tangled** ([tangled/src/lib.rs:29](../noita_proxy/tangled/src/lib.rs)): QUIC (quinn), clients connect only to the host, and the host forwards all client-to-client traffic.

### Host-only jobs (everything with `Destination::Host` or `is_host`)
| Job | Where | What breaks if the host stalls |
|---|---|---|
| Chunk authority directory (`authority_map`) | world.rs:824-1019 | Nobody can start writing a newly loaded chunk |
| Storage for unloaded chunks (`chunk_storage`) | world.rs:954-1019 | Terrain reverts to what was last stored |
| Entity storage for out-of-range entities (DES) | net/des.rs:108 | Enemies and items don't hand over |
| Spawn-once flags (chests, bosses, moons) | net.rs:953-1002 | Every flag check waits on a round trip to the host |
| Game settings, run end, new seed | net.rs:1360, 1664 | — |
| Host leaves | net.rs:783-785 | **Everyone is thrown out** (`back_out`) |

### Lifecycle of one terrain change (Steam)
1. Every 4 frames, Lua calls the native `ewext.encode_area` for the player's chunk, and for the neighbouring chunks on a slower rotation ([world_sync.lua:146](../quant.ew/files/system/world_sync/world_sync.lua)). Each scan is a **full 128×128 RLE of the chunk**, copied into a Lua string (`ffi.string`), concatenated with a prefix (`net.proxy_bin_send`), then copied again by `netmanager_send` and bitcode. That's 3–4 copies of up to about 82 KB, all on Noita's frame.
2. The proxy diffs it against `outbound_model` (`add_update`, world.rs:351). On `KEY_WORLD_END` (`add_end`, world.rs:388) it builds a delta for each chunk it is the authority on and sends it as a **reliable** `ChunkPacket` to each listener.
3. On the receiving side, `ChunkPacket` goes into `inbound_model` (world.rs:1153). `get_noita_updates` then writes it to the Noita socket buffer (net.rs:616-619).
4. The buffer is flushed at the **top of the next loop pass**, after the 8ms sleep (net.rs:531 vs 698-703).
5. Lua or ewext decodes it into the world.

### Authority hand-over (when ranking or priority decides someone else should own a chunk)
Listener → `LoseAuthority` → owner → `ListenUpdate{take_auth}` → listener → `RequestAuthority` → **host** → `GetAuthorityFrom` → listener → `RequestAuthorityTransfer` → owner → `TransferOk` (+ `UpdateStorage` → host).
That's **six one-way trips**, two of them through the host. A brand-new chunk needs one host round trip (`RequestAuthority` → `GotAuthority`/`AuthorityAlreadyTaken` → `ListenRequest` → `ListenInitialResponse`). Until it completes, the chunk sits in `WaitingForAuthority` and **its local changes aren't sent**.

## 2. Where it falls short (concrete)

Ranked by likely payoff for "friction when performance or network goes bad".

### A. Everything is reliable on one ordered stream → a single lost packet stalls everything
- All world messages are reliable: `emit_msg` hardcodes `Reliability::Reliable` (world.rs:764).
- Player positions are sent **reliable**, 15×/s, to everyone and to ourselves (net.rs:1466-1471). Positions go stale within 66ms, so they're the textbook case for unreliable.
- Voice is broadcast **reliable** (net.rs:674). Lost voice frames get retransmitted late and arrive as a burst.
- Steam has one connection per peer with no lanes configured, so all of the above share one ordered reliable stream. After a drop, chunk deltas wait behind retransmitted voice and position packets, and the other way round.
- **Fix:** positions and voice → `Unreliable` (2 lines). Then give world, entity and voice their own Steam lanes (`ConfigureConnectionLanes`) so one stalled stream doesn't block the others. Lanes need checking against what steamworks-rs 0.11 exposes.

### B. The backlog replays history instead of state
- When Steam's buffer is full, `SendBacklog` queues every message and replays them in order (steam_networking.rs:394-420). For world deltas that means delivering seconds of intermediate terrain states the receiver will overwrite straight away. That makes the backlog bigger and recovery slower, and it can hit the 30s kick.
- **Fix:** while a peer is backlogged, keep only the newest delta per chunk (or mark the chunk dirty and send a full `ChunkData` once there's room). Entity position updates can be coalesced the same way.
- Also, nothing raises Steam's send-rate limits. Valve's defaults are a low few-hundred-KB/s cap and a 512 KB send buffer (to verify against the SDK). A join that sends `MapData` with every stored chunk in one reliable message (net.rs:758-761), or a burst of `GotAuthority`/`TransferOk` full chunks, can trip `LimitExceeded`. **Fix:** set `SendRateMin/Max` and `SendBufferSize` once at startup.

### C. Up to 8ms of extra delay on everything going into Noita
- The flush is at the start of the loop (net.rs:531). Everything written during the pass (world updates at 618, DES at 944, mod messages at 899) waits through the sleep at 698-703 before Noita sees it.
- **Fix:** move the flush to the end of the pass, just before the sleep. It's a one-block move.

### D. A peer leaving can roll back terrain
- When a peer drops, the host broadcasts `ListenAuthorityRelinquished` for its chunks (world.rs:1338-1347). Listeners unload, re-request, and get the host's `chunk_storage` copy back. That copy is whatever was last relinquished or transferred, so everything changed since is lost: dug tunnels come back, liquids reset.
- **Fix:** whoever was listening already has the latest state in `inbound_model`. Let the first re-requester's `RequestAuthority` carry "I have data", and grant without sending stale storage (or have the host ask that listener for `UpdateStorage` first, the way the `GetChunk` path already does).

### E. Host disconnect kills the lobby
- `PeerDisconnected(host)` → `back_out` (net.rs:783-785), and a stuck backlog to the host does the same (net.rs:793-797). A Noita crash or alt-F4 on the host's PC doesn't kill the proxy, but the host restarting the **proxy**, or losing the network, ends it for everyone.
- This is the main reason for a server box (section 4).

### F. Map-image thread
- It never exits: the `loop` at world.rs:251-267 has no break, and send errors are ignored. Each new session or lobby leaks another thread that wakes every 16ms.
- It renders every chunk to an image even when the chunk map is off: `no_chunkmap` only skips the insert (net.rs:681), not the work.
- On the host, chunk data goes net thread → `tx` → image thread → `tsx` → back to the net thread (world.rs:255-258 and net.rs:687-695) just to be broadcast. That's a round trip through another thread for data the net thread already had.
- **Fix:** blocking `recv()` so the thread exits when the channel closes; skip rendering when `no_chunkmap`; on the host, broadcast `MapData` straight from `UpdateStorage`/`RelinquishAuthority`.

### G. Copies on Noita's frame (world send path)
- encode → `ffi.string` → `..` concat → `netmanager_send` → bitcode, per chunk, every few frames (world_sync.lua:146-157, net.lua:231). On a slow PC this is pure game-speed loss.
- **Fix:** one `ewext.send_chunk(cx, cy)` that encodes straight into the socket buffer. That's fewer lines than today, and no Lua strings.

### H. Small stuff
- `send()` clones the compressed buffer before sending (net.rs:339): `encoded.clone()` can just be `encoded`.
- Multi-peer `RemoteMsg` re-encodes and recompresses once per peer (net.rs:1322-1328). Encode once, then `send` the bytes to each.
- `handle_message_to_proxy` parses a whitespace text protocol for `cam_pos` (15×/s), `material_list`, and the `cut_through_*` messages (net.rs:1434-1637). Unknown keys get logged, and malformed numbers become defaults. See simplification 3.

## 3. Simplifications (less code, same behaviour)
1. **`WorldManager::new`** (world.rs:274-344): two 35-line struct literals that differ only in `tx`. Build one and pick `tx`/`fx` with a single `if`. About −35 lines.
2. **Map-image thread** (F above): with blocking recv and no host round trip, the `tsx`/`recv2` channel disappears and the 5-tuple return from `new` shrinks to 3.
3. **Three framing layers into one.** Today: bitcode `NoitaOutbound::Raw(Vec<u8>)` → first byte `& 0b11` picks the route → for "to proxy", a UTF-8 string split on spaces, or a binary key byte. The other way: `ws_encode_proxy` builds `"key value"` strings with a `2` prefix byte (net.rs:54-75), and the bulk of `on_ms_connection` (net.rs:1053-1256) is 200 lines of `try_ws_write_option`. `shared` already has typed `NoitaOutbound`/`NoitaInbound` enums. Adding variants (`CamPos{..}`, `MaterialList(Vec<..>)`, `CutThroughWorld{..}`, `Settings(GameSettings)`) removes the string parsing on both sides and most of `handle_message_to_proxy`. This one touches Lua too (the readers in `net_handling.lua`), so it's the largest of the three.
4. **`chunk_updated_locally`/`update`** call `should_kill(self.my_pos, self.cam_pos, ...)` with the same five arguments four times (world.rs:631-696). Compute it once at the top of each loop iteration.

## 4. Co-hosting vs. a server box (on paper)

### What "host" costs the host's PC today
- **CPU:** the proxy is its own process, so it only costs Noita when the machine runs out of cores. The heavy proxy work is diffing (`apply_noita_update`), explosions and map images, and it's the same on every peer. The host-only extra (authority directory, storage, DES, flags) is cheap.
- **Upload:** in Steam mode the host doesn't relay. In **Tangled mode it relays everything** (star), so its upload is (N−1)× everyone's traffic.
- **Latency advantage:** the host's own authority requests are function calls (`emit_msg` short-circuits, world.rs:754). Everyone else pays a round trip. With two players, the non-host's new chunks start syncing one RTT later, and every hand-over includes two trips through the host.
- **Single point of failure:** section 2E.

### Two players + a third machine (the lab box)
What would move there: the authority directory, chunk storage, DES storage, flags, settings and run lifecycle. None of these need Noita; they're all proxy state. The work is separating "host" from "has a Noita". Today `is_host` assumes both, e.g. `on_ms_connection` only runs once a local Noita connects, and `accept_local` gates on it.

| | Today (Oliver hosts) | Lab box hosts, Steam | Lab box hosts, Tangled/QUIC |
|---|---|---|---|
| Oliver ↔ friend deltas, entities | direct P2P | direct P2P (unchanged) | friend → lab → Oliver over LAN, adds <1ms |
| Friend's authority and flags RTT | friend ↔ Oliver | friend ↔ lab (same internet path) | same |
| Oliver's authority RTT | 0 | ~1ms LAN | ~1ms LAN |
| Oliver's PC crashes or restarts | **lobby ends** | friend keeps playing, Oliver rejoins | same |
| Steam account on the server | — | **needs a logged-in Steam client**, or the GameServer API | not needed, but friend needs to reach it (port forward or Tailscale) |
| Fairness | host-favoured | equal | equal |

**The extra hop costs almost nothing here.** The box is on Oliver's LAN, so the friend's packets take the same internet path they take today; they just stop at the lab box instead of Oliver's PC. The real gains are that **the lobby survives either player's PC** and **world and entity storage stay on one always-up machine**. Neither player's game speed improves. The slowest Noita still simulates the chunks it owns, which is what ranking (already built) addresses.

**What a server box doesn't fix:** packet loss between the two players (section 2A–B), terrain rollback on drop (2D, which needs the fix either way), or a slow PC dragging shared areas.

## 5. Suggested order
1. Quick wins, about an hour, low risk: flush at end of loop (C), positions and voice unreliable (A), drop the `clone` (H), map thread exit and skip (F).
2. Network resilience: Steam send-rate config (B), coalesce the backlog per chunk (B), lanes (A).
3. No rollback on peer drop (D).
4. Measure: game-frame ms spent in world send (G) before and after `ewext.send_chunk`.
5. Simplifications 1, 2 and 4 alongside the above. Do 3 (typed protocol) only if we're touching the Lua side anyway.
6. Only then decide on a headless host. It's mostly splitting `is_host` from "has a Noita", plus the Steam-account question.
