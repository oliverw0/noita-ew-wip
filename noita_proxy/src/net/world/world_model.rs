use std::num::NonZeroU16;
use std::sync::Arc;

use bitcode::{Decode, Encode};
use chunk::{Chunk, CompactPixel, Pixel, PixelFlags};
use encoding::{Header, NoitaWorldUpdate, PixelRun, PixelRunner, RawPixel};
use rustc_hash::{FxHashMap, FxHashSet};
use tracing::{info, warn};

/// Number of pixels in a chunk. Run lengths decoded from the network are
/// clamped against this: `Chunk` stores a fixed `[u16; CHUNK_AREA]`, so a run
/// set that sums past it would index out of bounds and panic the net thread.
const CHUNK_AREA: usize = CHUNK_SIZE * CHUNK_SIZE;

pub(crate) mod chunk;
pub mod encoding;

pub(crate) const CHUNK_SIZE: usize = 128;

#[derive(Debug, Encode, Decode, Clone, Copy, Hash, PartialEq, Eq)]
pub struct ChunkCoord(pub i32, pub i32);

#[derive(Default)]
pub(crate) struct WorldModel {
    chunks: FxHashMap<ChunkCoord, Chunk>,
    /// Tracks chunks which we written to.
    /// This includes any write, not just those that actually changed at least one pixel.
    updated_chunks: FxHashSet<ChunkCoord>,
    /// Chunks that `apply_noita_update` was handed data for, whether or not any
    /// pixel in them actually changed. The authority bookkeeping (priority
    /// changes, hand-overs) has to run for these too: on terrain that isn't
    /// moving nothing ever lands in `updated_chunks`, so a player walking up to
    /// a chunk another peer holds would never get to take it over.
    touched_chunks: FxHashSet<ChunkCoord>,
    /// Chunks that were written by `apply_chunk_data`, i.e. a whole-chunk
    /// snapshot, and so must be handed to the game in full rather than as the
    /// pixels that changed. Only meaningful for the inbound model, which is the
    /// only one that gets serialized back to Noita.
    full_write_chunks: FxHashSet<ChunkCoord>,
}

/// Contains full info abount a chunk, RLE encoded.
/// Kinda close to ChunkDelta, but doesn't assume we know anything about the chunk.
#[derive(Debug, Encode, Decode, Clone)]
pub(crate) struct ChunkData {
    pub runs: Vec<PixelRun<CompactPixel>>,
}

/// Contains a diff, only pixels that were updated, for a given chunk.
#[derive(Debug, Encode, Decode, Clone)]
pub(crate) struct ChunkDelta {
    pub chunk_coord: ChunkCoord,
    runs: Arc<Vec<PixelRun<Option<CompactPixel>>>>,
}

impl ChunkData {
    pub(crate) fn make_random() -> Self {
        let mut runner = PixelRunner::new();
        for i in 0..CHUNK_SIZE * CHUNK_SIZE {
            runner.put_pixel(
                Pixel {
                    flags: PixelFlags::Normal,
                    material: (i as u16) % 512,
                }
                .to_compact(),
            )
        }
        let runs = runner.build();
        ChunkData { runs }
    }

    #[cfg(test)]
    pub(crate) fn new(mat: u16) -> Self {
        let mut runner = PixelRunner::new();
        for _ in 0..CHUNK_SIZE * CHUNK_SIZE {
            runner.put_pixel(
                Pixel {
                    flags: PixelFlags::Normal,
                    material: mat,
                }
                .to_compact(),
            )
        }
        let runs = runner.build();
        ChunkData { runs }
    }

    pub(crate) fn apply_to_chunk(&self, chunk: &mut Chunk) {
        let nil = CompactPixel(NonZeroU16::new(4095).unwrap());
        let mut offset = 0;
        for run in &self.runs {
            let len = (run.length as usize).min(CHUNK_AREA - offset);
            if len != run.length as usize {
                warn!("Truncating over-long chunk data from peer");
            }
            let pixel = run.data;
            if pixel != nil {
                for _ in 0..len {
                    chunk.set_compact_pixel(offset, pixel);
                    offset += 1;
                }
            } else {
                offset += len
            }
            if offset >= CHUNK_AREA {
                break;
            }
        }
    }
    pub(crate) fn apply_delta(&mut self, delta: ChunkData) {
        let nil = CompactPixel(NonZeroU16::new(4095).unwrap());
        let mut chunk = Chunk::default();
        self.apply_to_chunk(&mut chunk);
        let mut offset = 0;
        for run in delta.runs.iter() {
            let len = (run.length as usize).min(CHUNK_AREA - offset);
            if len != run.length as usize {
                warn!("Truncating over-long chunk delta from peer");
            }
            if run.data != nil {
                for _ in 0..len {
                    chunk.set_compact_pixel(offset, run.data);
                    offset += 1;
                }
            } else {
                offset += len
            }
            if offset >= CHUNK_AREA {
                break;
            }
        }
        *self = chunk.to_chunk_data()
    }
}

/// Raw-keyed runs from `Chunk::runs` as the game's pixel format.
fn raw_runs(runs: Vec<PixelRun<u16>>) -> Vec<PixelRun<RawPixel>> {
    runs.into_iter()
        .map(|r| PixelRun {
            length: r.length,
            data: Pixel::from_compact(CompactPixel::from_raw(r.data)).to_raw(),
        })
        .collect()
}

/// A whole-chunk update for the game.
fn chunk_update(x: i32, y: i32, runs: Vec<PixelRun<RawPixel>>) -> NoitaWorldUpdate {
    NoitaWorldUpdate {
        header: Header {
            x,
            y,
            w: (CHUNK_SIZE - 1) as u8,
            h: (CHUNK_SIZE - 1) as u8,
            run_count: runs.len() as u16,
        },
        runs,
    }
}

impl WorldModel {
    fn get_chunk_coords(x: i32, y: i32) -> (ChunkCoord, usize) {
        let chunk_x = x.div_euclid(CHUNK_SIZE as i32);
        let chunk_y = y.div_euclid(CHUNK_SIZE as i32);
        let x = x.rem_euclid(CHUNK_SIZE as i32) as usize;
        let y = y.rem_euclid(CHUNK_SIZE as i32) as usize;
        let offset = x + y * CHUNK_SIZE;
        (ChunkCoord(chunk_x, chunk_y), offset)
    }

    /*fn set_pixel(&mut self, x: i32, y: i32, pixel: Pixel) {
        let (chunk_coord, offset) = Self::get_chunk_coords(x, y);
        let chunk = self.chunks.entry(chunk_coord).or_default();
        let current = chunk.pixel(offset);
        if current != pixel {
            chunk.set_pixel(offset, pixel);
        }
        self.updated_chunks.insert(chunk_coord);
    }*/

    pub fn apply_noita_update(
        &mut self,
        update: &NoitaWorldUpdate,
        changed: &mut FxHashSet<ChunkCoord>,
    ) {
        fn set_pixel(pixel: Pixel, chunk: &mut Chunk, offset: usize) -> bool {
            let current = chunk.pixel(offset);
            if current != pixel {
                chunk.set_pixel(offset, pixel);
                true
            } else {
                false
            }
        }
        let header = &update.header;
        let runs = &update.runs;
        // Everything the game sends is exactly one chunk-aligned chunk, so skip
        // the per-pixel coordinate math and Pixel round-trips for that shape.
        if usize::from(header.w) == CHUNK_SIZE - 1
            && usize::from(header.h) == CHUNK_SIZE - 1
            && header.x.rem_euclid(CHUNK_SIZE as i32) == 0
            && header.y.rem_euclid(CHUNK_SIZE as i32) == 0
        {
            let (chunk_coord, _) = Self::get_chunk_coords(header.x, header.y);
            let chunk = self.chunks.entry(chunk_coord).or_default();
            self.touched_chunks.insert(chunk_coord);
            let mut offset = 0;
            let mut dirty = false;
            for run in runs {
                let len = (run.length as usize).min(CHUNK_AREA - offset);
                let pixel = Pixel {
                    material: run.data.material,
                    flags: if run.data.flags > 0 {
                        PixelFlags::Fluid
                    } else {
                        PixelFlags::Normal
                    },
                };
                dirty |= chunk.set_compact_run(offset, len, pixel.to_compact());
                offset += len;
                if offset == CHUNK_AREA {
                    break;
                }
            }
            if dirty {
                self.updated_chunks.insert(chunk_coord);
                changed.remove(&chunk_coord);
            }
            return;
        }
        let mut x = 0;
        let mut y = 0;
        // The declared rectangle bounds how many pixels this update may write.
        // Runs come off the wire, so without this a run set that sums past
        // (w+1)*(h+1) would keep writing into rows below the rectangle - i.e.
        // into unrelated neighbouring chunks.
        let capacity = (i64::from(header.w) + 1) * (i64::from(header.h) + 1);
        let mut written: i64 = 0;
        let (mut chunk_coord, _) = Self::get_chunk_coords(header.x, header.y);
        let mut chunk = self.chunks.entry(chunk_coord).or_default();
        self.touched_chunks.insert(chunk_coord);
        // Both sets below are keyed by chunk, so touching them per pixel was
        // 2-3 hash operations per changed pixel. Accumulate and flush on chunk
        // transition instead.
        let mut chunk_dirty = false;
        'outer: for run in runs {
            let flags = if run.data.flags > 0 {
                PixelFlags::Fluid
            } else {
                PixelFlags::Normal
            };
            for _ in 0..run.length {
                if written >= capacity {
                    break 'outer;
                }
                written += 1;
                let xs = header.x + x;
                let ys = header.y + y;
                let (new_chunk_coord, offset) = Self::get_chunk_coords(xs, ys);
                if chunk_coord != new_chunk_coord {
                    if chunk_dirty {
                        self.updated_chunks.insert(chunk_coord);
                        changed.remove(&chunk_coord);
                        chunk_dirty = false;
                    }
                    chunk_coord = new_chunk_coord;
                    chunk = self.chunks.entry(chunk_coord).or_default();
                    self.touched_chunks.insert(chunk_coord);
                }
                if set_pixel(
                    Pixel {
                        material: run.data.material,
                        flags,
                    },
                    chunk,
                    offset,
                ) {
                    chunk_dirty = true;
                }
                x += 1;
                if x == i32::from(header.w) + 1 {
                    x = 0;
                    y += 1;
                }
            }
        }
        if chunk_dirty {
            self.updated_chunks.insert(chunk_coord);
            changed.remove(&chunk_coord);
        }
    }

    /// Serialize one whole chunk. Callers always want chunk-aligned,
    /// CHUNK_SIZE-square regions, so this indexes the chunk directly instead of
    /// going through a hash lookup per pixel.
    fn get_chunk_noita_update(&self, chunk_coord: ChunkCoord) -> NoitaWorldUpdate {
        let x = chunk_coord.0 * (CHUNK_SIZE as i32);
        let y = chunk_coord.1 * (CHUNK_SIZE as i32);
        // Offsets are laid out as `x + y * CHUNK_SIZE`, so a linear walk
        // visits pixels in the same order as the old row-major loop.
        let runs = match self.chunks.get(&chunk_coord) {
            Some(chunk) => raw_runs(chunk.runs(|p, _| p)),
            None => vec![PixelRun {
                length: CHUNK_AREA as u32,
                data: Pixel::default().to_raw(),
            }],
        };
        chunk_update(x, y, runs)
    }

    /// Serialize only the pixels marked changed since the last emission, with
    /// every other pixel encoded as Unknown. Both decoders skip a pixel whose
    /// material is -1 (the Lua one in `world_sync/world.lua` and the native one
    /// in `ewext/src/noita/decode.rs`), so this writes the delta and leaves the
    /// rest of the chunk as the game has it.
    ///
    /// Returns None when nothing changed, so a delta that turned out to be a
    /// no-op costs the game nothing.
    fn get_changed_noita_update(&self, chunk_coord: ChunkCoord) -> Option<NoitaWorldUpdate> {
        let chunk = self.chunks.get(&chunk_coord)?;
        // Unchanged pixels key as Unknown, which is also what an Unknown pixel
        // converts to, so the two still merge into one run - and a chunk that is
        // a single Unknown run would be skipped whole by the game anyway.
        let runs = chunk.runs(|p, c| if c { p } else { CompactPixel::UNKNOWN_RAW });
        if runs.len() == 1 && runs[0].data == CompactPixel::UNKNOWN_RAW {
            return None;
        }
        Some(chunk_update(
            chunk_coord.0 * (CHUNK_SIZE as i32),
            chunk_coord.1 * (CHUNK_SIZE as i32),
            raw_runs(runs),
        ))
    }

    /// Everything written since the last `reset_change_tracking()`, as updates
    /// for the game.
    ///
    /// Chunks that got a whole-chunk snapshot are written in full; chunks that
    /// only got deltas are written as just those deltas. Re-asserting a whole
    /// chunk for every delta is what used to revert a listener's local terrain
    /// edits a couple of frames after they happened: the authority's next delta
    /// for any pixel of that chunk dragged its entire cached view along with it.
    pub fn get_all_noita_updates(&self) -> Vec<Vec<u8>> {
        let mut updates = Vec::new();
        for chunk_coord in &self.updated_chunks {
            if self.full_write_chunks.contains(chunk_coord) {
                updates.push(self.get_chunk_noita_update(*chunk_coord).save());
            } else if let Some(update) = self.get_changed_noita_update(*chunk_coord) {
                updates.push(update.save());
            }
        }
        updates
    }

    pub(crate) fn apply_chunk_delta(&mut self, delta: &ChunkDelta) {
        self.updated_chunks.insert(delta.chunk_coord);
        let chunk = self.chunks.entry(delta.chunk_coord).or_default();
        let mut offset = 0;
        for run in delta.runs.iter() {
            let len = (run.length as usize).min(CHUNK_AREA - offset);
            if len != run.length as usize {
                warn!("Truncating over-long chunk delta from peer");
            }
            if let Some(pixel) = run.data {
                for _ in 0..len {
                    chunk.set_compact_pixel(offset, pixel);
                    // Mark unconditionally: the changed bits are what
                    // `get_changed_noita_update` writes to the game, and a
                    // pixel the sender bothered to include should be asserted
                    // even if our cached copy already agrees - the game's own
                    // copy may not. This is safe because only the inbound model
                    // sees deltas; the outbound model's bits, which decide what
                    // gets sent to peers, are set by `apply_noita_update` only.
                    chunk.mark_changed(offset);
                    offset += 1;
                }
            } else {
                offset += len
            }
            if offset >= CHUNK_AREA {
                break;
            }
        }
    }

    pub(crate) fn get_chunk_delta(
        &self,
        chunk_coord: ChunkCoord,
        ignore_changed: bool,
    ) -> Option<ChunkDelta> {
        let chunk = self.chunks.get(&chunk_coord)?;
        // Raw pixels are never 0 (CompactPixel is NonZero), so 0 stands for None.
        let runs = chunk
            .runs(|p, c| if ignore_changed || c { p } else { 0 })
            .into_iter()
            .map(|r| PixelRun {
                length: r.length,
                data: (r.data != 0).then(|| CompactPixel::from_raw(r.data)),
            })
            .collect::<Vec<_>>()
            .into();
        Some(ChunkDelta { chunk_coord, runs })
    }

    pub fn updated_chunks(&self) -> &FxHashSet<ChunkCoord> {
        &self.updated_chunks
    }

    pub fn touched_chunks(&self) -> &FxHashSet<ChunkCoord> {
        &self.touched_chunks
    }

    /// Safe to call right after `get_all_noita_updates()`: that returns updates
    /// already serialized to bytes, so dropping the change tracking afterwards
    /// cannot affect what the caller is about to send.
    pub fn reset_change_tracking(&mut self) {
        for chunk_pos in &self.updated_chunks {
            if let Some(chunk) = self.chunks.get_mut(chunk_pos) {
                chunk.clear_changed();
            }
        }
        self.updated_chunks.clear();
        self.touched_chunks.clear();
        self.full_write_chunks.clear();
    }

    pub fn reset(&mut self) {
        self.chunks.clear();
        self.updated_chunks.clear();
        self.touched_chunks.clear();
        self.full_write_chunks.clear();
        info!("World model reset");
    }

    pub(crate) fn apply_chunk_data(&mut self, chunk: ChunkCoord, chunk_data: &ChunkData) {
        self.updated_chunks.insert(chunk);
        // A snapshot, not a diff: the receiver has no reason to trust its own
        // copy of this chunk, so it has to be written to the game whole.
        self.full_write_chunks.insert(chunk);
        let chunk = self.chunks.entry(chunk).or_default();
        chunk_data.apply_to_chunk(chunk);
    }

    pub(crate) fn get_chunk_data(&self, chunk: ChunkCoord) -> Option<ChunkData> {
        let chunk = self.chunks.get(&chunk)?;
        Some(chunk.to_chunk_data())
    }

    pub(crate) fn forget_chunk(&mut self, chunk: ChunkCoord) {
        self.chunks.remove(&chunk);
        self.updated_chunks.remove(&chunk);
        self.touched_chunks.remove(&chunk);
        self.full_write_chunks.remove(&chunk);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(v: u16) -> CompactPixel {
        CompactPixel(NonZeroU16::new(v).unwrap())
    }

    /// Run lengths arrive from peers and are not otherwise validated; a run set
    /// summing past the chunk used to index a fixed [u16; 16384] out of bounds
    /// and take down the net thread.
    #[test]
    fn over_long_runs_are_clamped() {
        let data = ChunkData {
            runs: vec![
                PixelRun {
                    length: u32::MAX,
                    data: px(42),
                },
                PixelRun {
                    length: u32::MAX,
                    data: px(43),
                },
            ],
        };
        let mut chunk = Chunk::default();
        data.apply_to_chunk(&mut chunk);

        let mut model = WorldModel::default();
        model.apply_chunk_delta(&ChunkDelta {
            chunk_coord: ChunkCoord(0, 0),
            runs: Arc::new(vec![PixelRun {
                length: u32::MAX,
                data: Some(px(42)),
            }]),
        });

        let mut target = ChunkData {
            runs: vec![PixelRun {
                length: (CHUNK_SIZE * CHUNK_SIZE) as u32,
                data: px(7),
            }],
        };
        target.apply_delta(data);
    }

    /// The declared rectangle bounds how many pixels an update may write, so
    /// excess runs must not spill into neighbouring chunks.
    #[test]
    fn noita_update_respects_declared_rect() {
        // w/h are width/height minus one, so this declares an 8x8 = 64 pixel
        // rectangle while supplying 4096 pixels of runs.
        let update = NoitaWorldUpdate {
            header: Header {
                x: 0,
                y: 0,
                w: 7,
                h: 7,
                run_count: 1,
            },
            runs: vec![PixelRun {
                length: 4096,
                data: RawPixel {
                    material: 1,
                    flags: 0,
                },
            }],
        };
        let mut model = WorldModel::default();
        let mut changed = FxHashSet::default();
        model.apply_noita_update(&update, &mut changed);
        // 8x8 declared; nothing outside chunk (0,0) may have been touched.
        assert!(
            model.updated_chunks.iter().all(|c| *c == ChunkCoord(0, 0)),
            "update escaped its declared rectangle: {:?}",
            model.updated_chunks
        );
    }

    const UNKNOWN: u16 = u16::MAX;

    fn compact(material: u16) -> CompactPixel {
        Pixel {
            flags: PixelFlags::Normal,
            material,
        }
        .to_compact()
    }

    /// Materials of every pixel of a serialized update, in chunk order.
    fn materials(update: &[u8]) -> Vec<u16> {
        let update = NoitaWorldUpdate::load(update);
        assert_eq!(update.header.w, (CHUNK_SIZE - 1) as u8);
        assert_eq!(update.header.h, (CHUNK_SIZE - 1) as u8);
        let mut out = Vec::new();
        for run in &update.runs {
            for _ in 0..run.length {
                out.push(run.data.material);
            }
        }
        assert_eq!(out.len(), CHUNK_AREA);
        out
    }

    fn only_update(model: &WorldModel) -> Vec<u16> {
        let updates = model.get_all_noita_updates();
        assert_eq!(updates.len(), 1, "expected exactly one chunk update");
        materials(&updates[0])
    }

    /// A delta must reach the game as just its own pixels. Everything else has
    /// to be Unknown, which both decoders skip - otherwise the sender's cached
    /// view of the whole chunk overwrites terrain the receiver changed locally.
    #[test]
    fn delta_emits_unknown_outside_the_delta() {
        let mut model = WorldModel::default();
        let coord = ChunkCoord(0, 0);
        model.apply_chunk_data(coord, &ChunkData::new(5));
        model.reset_change_tracking();

        model.apply_chunk_delta(&ChunkDelta {
            chunk_coord: coord,
            runs: Arc::new(vec![
                PixelRun {
                    length: 3,
                    data: Some(compact(7)),
                },
                // Same material the chunk already holds: still part of the
                // delta, so it still gets asserted at the game.
                PixelRun {
                    length: 1,
                    data: Some(compact(5)),
                },
                PixelRun {
                    length: (CHUNK_AREA - 4) as u32,
                    data: None,
                },
            ]),
        });

        let got = only_update(&model);
        assert_eq!(&got[..4], &[7, 7, 7, 5]);
        assert!(
            got[4..].iter().all(|m| *m == UNKNOWN),
            "pixels outside the delta must be Unknown"
        );
        // The cached copy still holds the whole chunk - ray casting reads it.
        assert_eq!(model.chunks[&coord].pixel(100).material, 5);
    }

    /// A snapshot has to install the whole chunk.
    #[test]
    fn chunk_data_emits_the_full_chunk() {
        let mut model = WorldModel::default();
        model.apply_chunk_data(ChunkCoord(1, -2), &ChunkData::new(5));

        assert!(only_update(&model).iter().all(|m| *m == 5));
    }

    /// Snapshot wins over a delta landing in the same tick: the receiver has no
    /// trustworthy copy of that chunk yet, so a partial write would leave the
    /// rest of it at whatever the game happened to have.
    #[test]
    fn delta_after_chunk_data_still_emits_the_full_chunk() {
        let mut model = WorldModel::default();
        let coord = ChunkCoord(0, 0);
        model.apply_chunk_data(coord, &ChunkData::new(5));
        model.apply_chunk_delta(&ChunkDelta {
            chunk_coord: coord,
            runs: Arc::new(vec![
                PixelRun {
                    length: 2,
                    data: Some(compact(7)),
                },
                PixelRun {
                    length: (CHUNK_AREA - 2) as u32,
                    data: None,
                },
            ]),
        });

        let got = only_update(&model);
        assert_eq!(&got[..2], &[7, 7]);
        assert!(
            got[2..].iter().all(|m| *m == 5),
            "chunk was not written whole"
        );
    }

    /// Nothing may leak into the next tick: a chunk emitted once must not be
    /// re-emitted, and a forgotten chunk must not come back as a full write.
    #[test]
    fn emission_state_is_cleared() {
        let mut model = WorldModel::default();
        let coord = ChunkCoord(0, 0);
        model.apply_chunk_data(coord, &ChunkData::new(5));
        model.reset_change_tracking();
        assert!(model.get_all_noita_updates().is_empty());

        model.apply_chunk_data(coord, &ChunkData::new(5));
        model.forget_chunk(coord);
        assert!(model.get_all_noita_updates().is_empty());
        assert!(model.full_write_chunks.is_empty());
    }
}

#[cfg(test)]
mod bench {
    use super::*;
    use std::hint::black_box;
    use std::time::Instant;

    fn terrain(seed: u32) -> NoitaWorldUpdate {
        let mut r = PixelRunner::new();
        let mut s = seed.wrapping_mul(2654435761) | 1;
        let mut left = 0;
        let mut mat = 0;
        for _ in 0..CHUNK_AREA {
            if left == 0 {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                left = 3 + s % 40;
                mat = (s >> 8) % 30;
            }
            left -= 1;
            r.put_pixel(RawPixel {
                material: mat as u16,
                flags: 0,
            });
        }
        r.into_noita_update(0, 0, 127, 127)
    }

    /// The run-based encoders must produce exactly what pushing every pixel
    /// through a PixelRunner did, and the whole-chunk fast path must land the
    /// same pixels and change bits as the general one.
    #[test]
    fn run_encoders_match_per_pixel() {
        let c = ChunkCoord(0, 0);
        for seed in 0..50 {
            let mut fast = WorldModel::default();
            let mut slow = WorldModel::default();
            let mut set = FxHashSet::default();
            fast.apply_noita_update(&terrain(seed), &mut set);
            fast.reset_change_tracking();
            fast.apply_noita_update(&terrain(seed + 1000), &mut set);
            // 127x128 then 1x128 forces the general path for the same pixels.
            let full = terrain(seed + 1000);
            let mut px = Vec::new();
            for r in &full.runs {
                px.extend(std::iter::repeat_n(r.data, r.length as usize));
            }
            slow.apply_noita_update(&terrain(seed), &mut set);
            slow.reset_change_tracking();
            for (x0, w) in [(0usize, 127usize), (127, 1)] {
                let mut r = PixelRunner::new();
                for y in 0..CHUNK_SIZE {
                    for x in x0..x0 + w {
                        r.put_pixel(px[x + y * CHUNK_SIZE]);
                    }
                }
                slow.apply_noita_update(
                    &r.into_noita_update(x0 as i32, 0, (w - 1) as u8, 127),
                    &mut set,
                );
            }
            let (fc, sc) = (&fast.chunks[&c], &slow.chunks[&c]);
            for i in 0..CHUNK_AREA {
                assert_eq!(fc.pixel(i), sc.pixel(i));
                assert_eq!(fc.changed(i), sc.changed(i));
            }

            let ch = &fast.chunks[&c];
            let mut r = PixelRunner::new();
            for i in 0..CHUNK_AREA {
                r.put_pixel(ch.pixel(i).to_compact());
            }
            assert_eq!(ch.to_chunk_data().runs, r.build());
            let mut r = PixelRunner::new();
            for i in 0..CHUNK_AREA {
                r.put_pixel(ch.changed(i).then(|| ch.pixel(i).to_compact()));
            }
            assert_eq!(*fast.get_chunk_delta(c, false).unwrap().runs, r.build());
            let mut r = PixelRunner::new();
            for i in 0..CHUNK_AREA {
                let p = if ch.changed(i) {
                    ch.pixel(i)
                } else {
                    Pixel::default()
                };
                r.put_pixel(p.to_raw());
            }
            assert_eq!(fast.get_changed_noita_update(c).unwrap().runs, r.build());
            let mut r = PixelRunner::new();
            for i in 0..CHUNK_AREA {
                r.put_pixel(ch.pixel(i).to_raw());
            }
            assert_eq!(fast.get_chunk_noita_update(c).runs, r.build());
        }
    }

    #[test]
    #[ignore]
    fn bench_hot_paths() {
        const N: u32 = 2000;
        let ups: Vec<_> = (0..N).map(terrain).collect();
        let mut m = WorldModel::default();
        let mut set = FxHashSet::default();
        let t = Instant::now();
        for u in &ups {
            m.apply_noita_update(u, &mut set);
        }
        println!(
            "apply_noita_update (all px change): {:?}/chunk",
            t.elapsed() / N
        );
        let t = Instant::now();
        for u in &ups[..1] {
            for _ in 0..N {
                m.apply_noita_update(black_box(u), &mut set);
            }
        }
        println!(
            "apply_noita_update (no change):     {:?}/chunk",
            t.elapsed() / N
        );
        let c = ChunkCoord(0, 0);
        let t = Instant::now();
        for _ in 0..N {
            black_box(m.get_chunk_delta(c, false));
        }
        println!(
            "get_chunk_delta:                    {:?}/chunk",
            t.elapsed() / N
        );
        let t = Instant::now();
        for _ in 0..N {
            black_box(m.get_changed_noita_update(c));
        }
        println!(
            "get_changed_noita_update:           {:?}/chunk",
            t.elapsed() / N
        );
        let t = Instant::now();
        for _ in 0..N {
            black_box(m.get_chunk_data(c));
        }
        println!(
            "get_chunk_data:                     {:?}/chunk",
            t.elapsed() / N
        );
        let d = m.get_chunk_delta(c, true).unwrap();
        let t = Instant::now();
        for _ in 0..N {
            m.apply_chunk_delta(black_box(&d));
        }
        println!(
            "apply_chunk_delta (full):           {:?}/chunk",
            t.elapsed() / N
        );
        let t = Instant::now();
        for _ in 0..N {
            m.reset_change_tracking();
            m.updated_chunks.insert(c);
        }
        println!(
            "reset_change_tracking:              {:?}/chunk",
            t.elapsed() / N
        );
        let bytes = ups[0].save();
        let t = Instant::now();
        for _ in 0..N {
            black_box(NoitaWorldUpdate::load(black_box(&bytes)));
        }
        println!(
            "NoitaWorldUpdate::load:             {:?}/chunk ({} runs)",
            t.elapsed() / N,
            ups[0].runs.len()
        );
    }
}
