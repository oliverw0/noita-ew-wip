//! In-memory multi-peer simulation of world sync.
//!
//! Wires several `WorldManager`s together by routing their emitted messages,
//! and gives each one a fake "game" (a pixel grid per chunk) that is fed to the
//! manager the way the Lua side does - a full chunk encode every frame - and
//! that has the manager's inbound updates applied back to it. That is enough to
//! exercise authority hand-offs, listener updates and convergence with no Noita
//! and no Steam, and to count how much traffic a scenario generates.
//!
//! Run with `cargo test --release sim_ -- --nocapture` to see the traffic
//! numbers.

use super::*;
use crate::net::world::world_model::encoding::{PixelRunner, RawPixel};
use bitcode::encode;

const CS: usize = CHUNK_SIZE;
const AREA: usize = CS * CS;
const HOST: OmniPeerId = OmniPeerId(1);
const CLIENT: OmniPeerId = OmniPeerId(2);

struct FakeGame {
    chunks: FxHashMap<ChunkCoord, Vec<u16>>,
}

impl FakeGame {
    fn new() -> Self {
        Self {
            chunks: Default::default(),
        }
    }
    fn chunk_mut(&mut self, c: ChunkCoord) -> &mut Vec<u16> {
        self.chunks.entry(c).or_insert_with(|| vec![0; AREA])
    }
    fn set(&mut self, c: ChunkCoord, x: usize, y: usize, mat: u16) {
        self.chunk_mut(c)[x + y * CS] = mat;
    }
    fn get(&self, c: ChunkCoord, x: usize, y: usize) -> u16 {
        self.chunks.get(&c).map_or(0, |v| v[x + y * CS])
    }
    /// What `send_chunks` in world_sync.lua does: encode the whole chunk.
    fn encode(&self, c: ChunkCoord) -> NoitaWorldUpdate {
        let mut runner = PixelRunner::new();
        let empty = vec![0u16; AREA];
        let px = self.chunks.get(&c).unwrap_or(&empty);
        for &m in px.iter() {
            runner.put_pixel(RawPixel {
                material: m,
                flags: 0,
            });
        }
        runner.into_noita_update(
            c.0 * CS as i32,
            c.1 * CS as i32,
            (CS - 1) as u8,
            (CS - 1) as u8,
        )
    }
    /// What world.decode does with an update from the proxy.
    fn apply(&mut self, bytes: &[u8]) {
        let up = NoitaWorldUpdate::load(bytes);
        let h = up.header;
        let (mut x, mut y) = (0i32, 0i32);
        for run in &up.runs {
            for _ in 0..run.length {
                // u16::MAX is the "no data here" marker (-1 as i16).
                if run.data.material != u16::MAX {
                    let wx = h.x + x;
                    let wy = h.y + y;
                    let c = ChunkCoord(wx.div_euclid(CS as i32), wy.div_euclid(CS as i32));
                    let (lx, ly) = (wx.rem_euclid(CS as i32), wy.rem_euclid(CS as i32));
                    self.set(c, lx as usize, ly as usize, run.data.material);
                }
                x += 1;
                if x == i32::from(h.w) + 1 {
                    x = 0;
                    y += 1;
                }
            }
        }
    }
}

struct SimPeer {
    id: OmniPeerId,
    mgr: WorldManager,
    game: FakeGame,
    /// Chunk the player stands in; priority 0 for it.
    pos: ChunkCoord,
    chunks_watched: Vec<(ChunkCoord, u8)>,
    /// Upload one watched chunk per frame, in turn, instead of all of them -
    /// what the Lua's ring rotation does to everything but the centre chunk.
    round_robin: bool,
    frame: usize,
}

#[derive(Default)]
struct Traffic {
    messages: usize,
    bytes: usize,
}

struct Sim {
    peers: Vec<SimPeer>,
    traffic: Traffic,
    /// Message hops delivered per frame. None: the network settles every frame.
    hops_per_frame: Option<usize>,
}

impl Sim {
    fn new(n: u64) -> Self {
        let mut peers = Vec::new();
        for i in 1..=n {
            let id = OmniPeerId(i);
            let dir = format!("/tmp/ew_sim_save_{i}");
            let (mgr, _, _, _, _) = WorldManager::new(i == 1, id, SaveState::new(dir));
            peers.push(SimPeer {
                id,
                mgr,
                game: FakeGame::new(),
                pos: ChunkCoord(0, 0),
                chunks_watched: Vec::new(),
                round_robin: false,
                frame: 0,
            });
        }
        Sim {
            peers,
            traffic: Default::default(),
            hops_per_frame: None,
        }
    }
    fn peer(&mut self, id: OmniPeerId) -> &mut SimPeer {
        self.peers.iter_mut().find(|p| p.id == id).unwrap()
    }

    /// Deliver every emitted message until the network is quiet.
    fn pump(&mut self) {
        let rounds = self.hops_per_frame.unwrap_or(64);
        for _ in 0..rounds {
            let mut outbox = Vec::new();
            for p in self.peers.iter_mut() {
                for m in p.mgr.get_emitted_msgs() {
                    outbox.push((p.id, m));
                }
            }
            if outbox.is_empty() {
                return;
            }
            for (src, req) in outbox {
                self.traffic.messages += 1;
                self.traffic.bytes += encode(&req.msg).len();
                let targets: Vec<OmniPeerId> = match req.dst {
                    Destination::Host => vec![HOST],
                    Destination::Peer(p) => vec![p],
                    Destination::Peers(ps) => ps,
                    Destination::Broadcast => self
                        .peers
                        .iter()
                        .map(|p| p.id)
                        .filter(|&p| p != src)
                        .collect(),
                };
                for t in targets {
                    if t == src {
                        continue;
                    }
                    self.peer(t).mgr.handle_msg(src, req.msg.clone());
                }
            }
        }
        if self.hops_per_frame.is_none() {
            panic!("network did not go quiet in 64 rounds: message storm");
        }
    }

    /// One game frame for every peer: upload watched chunks, tick, deliver,
    /// apply whatever the proxy hands back to the fake game.
    fn frame(&mut self) {
        for i in 0..self.peers.len() {
            let (watched, pos) = {
                let p = &mut self.peers[i];
                p.frame += 1;
                let mut w = p.chunks_watched.clone();
                if p.round_robin && !w.is_empty() {
                    w = vec![w[p.frame % w.len()]];
                }
                (w, p.pos)
            };
            for (c, pri) in watched {
                let up = self.peers[i].game.encode(c);
                let p = &mut self.peers[i];
                p.mgr.add_update(up);
                p.mgr.add_end(pri, &[pos.0, pos.1, pos.0, pos.1, 0, 0]);
            }
            self.peers[i].mgr.update();
        }
        self.pump();
        for p in self.peers.iter_mut() {
            for bytes in p.mgr.get_noita_updates() {
                p.game.apply(&bytes);
            }
        }
    }

    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.frame();
        }
    }
}

fn near(c: ChunkCoord) -> Vec<(ChunkCoord, u8)> {
    // The player's own chunk at priority 0 and its neighbours at 1, roughly
    // what get_all_chunks does over a few frames.
    let mut v = vec![(c, 0)];
    for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
        v.push((ChunkCoord(c.0 + dx, c.1 + dy), 1));
    }
    v
}

/// The simplest case: the host digs, the client sees it.
#[test]
fn sim_host_edit_reaches_client() {
    let mut sim = Sim::new(2);
    let c = ChunkCoord(0, 0);
    for id in [HOST, CLIENT] {
        sim.peer(id).chunks_watched = near(c);
    }
    sim.frames(8);
    sim.peer(HOST).game.set(c, 10, 10, 7);
    sim.frames(8);
    assert_eq!(sim.peer(CLIENT).game.get(c, 10, 10), 7);
}

/// The client is the authority for its own chunk (it stands in it, the host is
/// only nearby) and its changes reach the host.
#[test]
fn sim_client_authority_edit_reaches_host() {
    let mut sim = Sim::new(2);
    let c = ChunkCoord(0, 0);
    sim.peer(CLIENT).chunks_watched = vec![(c, 0)];
    sim.peer(HOST).chunks_watched = vec![(c, 2)];
    sim.frames(8);
    sim.peer(CLIENT).game.set(c, 20, 30, 9);
    sim.frames(8);
    assert_eq!(sim.peer(HOST).game.get(c, 20, 30), 9);
}

/// Characterisation, not a wish: pixel changes made by a peer that is only
/// *listening* to a chunk are not published. Terrain damage reaches other peers
/// through the cut_through_world messages instead. If this ever starts failing
/// the sync model has changed and the other sim tests need rethinking.
#[test]
fn sim_listener_edit_is_not_published() {
    let mut sim = Sim::new(2);
    let c = ChunkCoord(0, 0);
    sim.peer(HOST).chunks_watched = vec![(c, 0)];
    sim.peer(CLIENT).chunks_watched = vec![(c, 2)];
    sim.frames(8);
    sim.peer(CLIENT).game.set(c, 20, 30, 9);
    sim.frames(8);
    assert_eq!(sim.peer(HOST).game.get(c, 20, 30), 0);
}

/// Each player is authority for the chunk they stand in, and both have the
/// other's chunk loaded. After a lot of edits on both sides the games agree.
#[test]
fn sim_two_players_own_chunks_converge() {
    let mut sim = Sim::new(2);
    let (a, b) = (ChunkCoord(0, 0), ChunkCoord(1, 0));
    sim.peer(HOST).chunks_watched = vec![(a, 0), (b, 1)];
    sim.peer(CLIENT).chunks_watched = vec![(b, 0), (a, 1)];
    sim.frames(10);
    for i in 0..40usize {
        sim.peer(HOST).game.set(a, i, 5, 3);
        sim.peer(CLIENT).game.set(b, i, 100, 4);
        sim.frame();
    }
    sim.frames(10);
    for i in 0..40usize {
        assert_eq!(sim.peer(CLIENT).game.get(a, i, 5), 3, "host edit {i} lost");
        assert_eq!(
            sim.peer(HOST).game.get(b, i, 100),
            4,
            "client edit {i} lost"
        );
    }
}

/// A player walks into a chunk someone else has authority for. Authority moves
/// to the player with the better priority and later edits flow from the new
/// authority to the old one.
#[test]
fn sim_priority_handover_converges() {
    let mut sim = Sim::new(2);
    let c = ChunkCoord(0, 0);
    sim.peer(HOST).chunks_watched = vec![(c, 2)];
    sim.peer(CLIENT).chunks_watched = vec![(c, 2)];
    sim.frames(6);
    // The client walks into the chunk: lower number is higher priority.
    sim.peer(CLIENT).chunks_watched = vec![(c, 0)];
    sim.frames(6);
    sim.peer(CLIENT).game.set(c, 2, 2, 6);
    sim.frames(8);
    assert_eq!(
        sim.peer(HOST).game.get(c, 2, 2),
        6,
        "new authority's edit lost"
    );
    // ... and keeps flowing the other way when the host becomes the closer one.
    sim.peer(HOST).chunks_watched = vec![(c, 0)];
    sim.peer(CLIENT).chunks_watched = vec![(c, 3)];
    sim.frames(8);
    sim.peer(HOST).game.set(c, 3, 3, 8);
    sim.frames(8);
    assert_eq!(
        sim.peer(CLIENT).game.get(c, 3, 3),
        8,
        "authority handed back, edit lost"
    );
}

/// Nothing changes, every frame the games still re-upload every watched chunk
/// (that is what the Lua does). The proxy must not turn that into traffic.
#[test]
fn sim_static_world_costs_nothing() {
    let mut sim = Sim::new(2);
    let c = ChunkCoord(0, 0);
    for id in [HOST, CLIENT] {
        sim.peer(id).chunks_watched = near(c);
    }
    // Some non-empty terrain so there is something to (not) re-send.
    for x in 0..CS {
        sim.peer(HOST).game.set(c, x, 64, 2);
    }
    sim.frames(30);
    let before = (sim.traffic.messages, sim.traffic.bytes);
    sim.frames(100);
    let msgs = sim.traffic.messages - before.0;
    let bytes = sim.traffic.bytes - before.1;
    println!("static world, 100 frames: {msgs} messages, {bytes} bytes");
    assert_eq!(msgs, 0, "idle world generated {msgs} messages");
}

/// A steady digging stream; prints the cost per frame.
#[test]
fn sim_digging_traffic() {
    let mut sim = Sim::new(2);
    let c = ChunkCoord(0, 0);
    for id in [HOST, CLIENT] {
        sim.peer(id).chunks_watched = near(c);
    }
    sim.frames(30);
    let before = (sim.traffic.messages, sim.traffic.bytes);
    for i in 0..100usize {
        for k in 0..8 {
            sim.peer(HOST)
                .game
                .set(c, (i + k) % CS, i % CS, 1 + (i % 3) as u16);
        }
        sim.frame();
    }
    let msgs = sim.traffic.messages - before.0;
    let bytes = sim.traffic.bytes - before.1;
    println!(
        "digging 8px/frame x100: {msgs} messages, {bytes} bytes ({} B/frame)",
        bytes / 100
    );
}

/// A chunk the proxy has just unloaded must not be pulled back in by an END
/// packet that arrives after it: that would re-request authority for it.
#[test]
fn sim_forgotten_chunk_is_not_rerequested() {
    let mut sim = Sim::new(2);
    let c = ChunkCoord(0, 0);
    let p = sim.peer(HOST);
    p.game.set(c, 1, 1, 4);
    let up = p.game.encode(c);
    p.mgr.add_update(up);
    p.mgr.outbound_model.forget_chunk(c);
    p.mgr.add_end(0, &[0, 0, 0, 0, 0, 0]);
    assert!(
        !p.mgr.chunk_state.contains_key(&c),
        "forgotten chunk got a state entry again"
    );
}

/// Three players, with one network hop per frame so hand-overs take several
/// frames. The authority keeps digging while a second player walks in and takes
/// the chunk over; the third player, only listening, must see every edit.
#[test]
fn sim_third_listener_sees_edits_during_handover() {
    let c = ChunkCoord(0, 0);
    // Shifts which frames the hand-over messages land on relative to the
    // round-robin uploads.
    for phase in 0..4 {
        let mut sim = Sim::new(3);
        let (a, l, m) = (HOST, CLIENT, OmniPeerId(3));
        sim.peer(a).chunks_watched = vec![(c, 0)];
        sim.peer(l).chunks_watched = vec![(c, 2)];
        sim.peer(m).chunks_watched = vec![(c, 3)];
        sim.hops_per_frame = Some(1);
        sim.frames(20 + phase);
        // A is now only nearby; L walks in. L's batches alternate between this
        // chunk and a neighbour, so its change tracking is reset on frames
        // where this chunk isn't uploaded.
        sim.peer(a).chunks_watched = vec![(c, 1)];
        sim.peer(l).chunks_watched = vec![(c, 0), (ChunkCoord(1, 0), 1)];
        sim.peer(l).round_robin = true;
        for i in 0..30usize {
            sim.peer(a).game.set(c, i, 7, 5);
            sim.frame();
        }
        sim.hops_per_frame = None;
        sim.frames(10);
        for i in 0..30usize {
            assert_eq!(
                sim.peer(m).game.get(c, i, 7),
                sim.peer(l).game.get(c, i, 7),
                "phase={phase} pixel {i}: new authority and listener disagree"
            );
        }
    }
}

/// The old authority walks away while its chunk is being transferred. The
/// remaining listener must not be left listening to a peer that no longer owns
/// the chunk: the new authority's edits have to reach it.
#[test]
fn sim_authority_leaves_mid_transfer() {
    let c = ChunkCoord(0, 0);
    let far = ChunkCoord(50, 50);
    for leave_at in 0..10 {
        let mut sim = Sim::new(3);
        let (a, l, m) = (HOST, CLIENT, OmniPeerId(3));
        sim.peer(a).chunks_watched = vec![(c, 0)];
        sim.peer(l).chunks_watched = vec![(c, 2)];
        sim.peer(m).chunks_watched = vec![(c, 3)];
        sim.hops_per_frame = Some(1);
        sim.frames(20);
        sim.peer(l).chunks_watched = vec![(c, 0)];
        sim.peer(a).chunks_watched = vec![(c, 1)];
        sim.frames(leave_at);
        let pa = sim.peer(a);
        pa.pos = far;
        pa.chunks_watched = vec![(far, 0)];
        sim.frames(30);
        sim.hops_per_frame = None;
        sim.frames(10);
        sim.peer(l).game.set(c, 9, 9, 6);
        sim.frames(10);
        assert_eq!(
            sim.peer(m).game.get(c, 9, 9),
            6,
            "leave_at={leave_at}: listener stopped receiving the new authority's edits"
        );
    }
}
