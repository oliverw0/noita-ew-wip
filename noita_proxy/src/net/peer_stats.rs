//! Per-peer health: how fast each peer's game is actually running, and whether
//! the peers' mod lists agree.
//!
//! Noita slows its simulation down when the frame rate drops, so a peer at 24
//! fps is not just choppy: its world runs at 40% of real time. Each proxy
//! measures its own game's speed from how often the mod's `cam_pos` message
//! arrives (proxy_info.lua sends one every 4th game frame), so this needs no
//! extra work in the game. Once a second the result is shared with the other
//! peers in a few bytes, for display.
//!
//! Everything here is cheap on purpose: a counter per `cam_pos` message and a
//! little arithmetic once a second.

use bitcode::{Decode, Encode};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Noita's target simulation rate.
const NOITA_FPS: f32 = 60.0;
/// proxy_info.lua sends `cam_pos` when `GameGetFrameNum() % 4 == 2`.
const FRAMES_PER_CAM_POS: f32 = 4.0;
/// Speed is averaged over this long, so a single hitch does not demote anyone.
const WINDOW: Duration = Duration::from_secs(10);
/// No reading until we have seen the game for at least this long.
const MIN_SAMPLE: Duration = Duration::from_secs(2);
/// A game that has sent nothing for this long is stalled (loading, paused, frozen).
const STALL_AFTER: Duration = Duration::from_secs(3);

/// At or above this game speed a peer is Fast (or at the slow limit, if that
/// is set higher).
const FAST_THRESHOLD: f32 = 0.9;

/// The adjustable limits of ranking by game speed. Lobby-wide, from the host's
/// game settings. The defaults are placeholders until real two-PC session
/// numbers say otherwise.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct RankingLimits {
    /// Below this game speed a peer is Slow.
    pub(crate) slow_below: f32,
    /// A new tier must hold this long before it replaces the current one.
    pub(crate) tier_hold: Duration,
    /// Minimum time before a chunk can change writer again because of ranking.
    pub(crate) handover_cooldown: Duration,
}

impl Default for RankingLimits {
    fn default() -> Self {
        Self {
            slow_below: 0.6,
            tier_hold: Duration::from_secs(10),
            handover_cooldown: Duration::from_secs(5),
        }
    }
}

impl RankingLimits {
    pub(crate) fn from_settings(settings: &crate::GameSettings) -> Self {
        let def = Self::default();
        Self {
            slow_below: settings
                .rank_slow_below_pct
                .map_or(def.slow_below, |p| p as f32 / 100.0),
            tier_hold: settings
                .rank_tier_hold_secs
                .map_or(def.tier_hold, |s| Duration::from_secs(s.into())),
            handover_cooldown: settings
                .rank_handover_cooldown_secs
                .map_or(def.handover_cooldown, |s| Duration::from_secs(s.into())),
        }
    }
}

/// Measures game frames per real second from `cam_pos` arrivals.
#[derive(Default)]
pub(crate) struct GameSpeedMeter {
    arrivals: VecDeque<Instant>,
    first: Option<Instant>,
}

impl GameSpeedMeter {
    pub(crate) fn tick(&mut self, now: Instant) {
        self.first.get_or_insert(now);
        self.arrivals.push_back(now);
        self.trim(now);
    }

    fn trim(&mut self, now: Instant) {
        while let Some(&t) = self.arrivals.front() {
            if now.duration_since(t) > WINDOW {
                self.arrivals.pop_front();
            } else {
                break;
            }
        }
    }

    /// Game seconds per real second (1.0 = full speed), or None while there
    /// is not enough data yet.
    pub(crate) fn speed(&mut self, now: Instant) -> Option<f32> {
        let first = self.first?;
        self.trim(now);
        let span = now.duration_since(first).min(WINDOW);
        if span < MIN_SAMPLE {
            return None;
        }
        let frames = self.arrivals.len() as f32 * FRAMES_PER_CAM_POS;
        Some(frames / (NOITA_FPS * span.as_secs_f32()))
    }

    pub(crate) fn stalled(&self, now: Instant) -> bool {
        match (self.first, self.arrivals.back()) {
            (None, _) => false,
            (Some(_), Some(&last)) => now.duration_since(last) > STALL_AFTER,
            (Some(first), None) => now.duration_since(first) > STALL_AFTER,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, Default)]
pub(crate) enum SpeedTier {
    Fast,
    /// Also used before there is any measurement: behave exactly as before.
    #[default]
    Steady,
    Slow,
    Stalled,
}

impl SpeedTier {
    pub(crate) fn from_speed(speed: Option<f32>, stalled: bool, limits: &RankingLimits) -> Self {
        if stalled {
            return SpeedTier::Stalled;
        }
        match speed {
            None => SpeedTier::Steady,
            Some(s) if s >= FAST_THRESHOLD.max(limits.slow_below) => SpeedTier::Fast,
            Some(s) if s >= limits.slow_below => SpeedTier::Steady,
            Some(_) => SpeedTier::Slow,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            SpeedTier::Fast => "Fast",
            SpeedTier::Steady => "Steady",
            SpeedTier::Slow => "Slow: world behind",
            SpeedTier::Stalled => "Stalled",
        }
    }

    /// Added to `3 * ring priority` when ranking is on (lower wins). Chosen
    /// so that ring still comes first: a peer two rings closer always wins,
    /// and tier only decides between peers within one ring of each other:
    /// - same ring: Fast beats Steady beats Slow;
    /// - one ring further out: Fast or Steady beats Slow, otherwise the
    ///   nearest peer wins as before.
    ///
    /// The ring-0 exception (a slow player always keeps the chunk they stand
    /// in) is applied by the caller, not here.
    fn bias(self) -> u8 {
        match self {
            SpeedTier::Fast => 0,
            SpeedTier::Steady => 1,
            // Slow and Stalled lose to a faster peer one ring further out
            // (3 + 1 < 5) but not two rings out (5 < 6).
            SpeedTier::Slow | SpeedTier::Stalled => 5,
        }
    }

    /// Map the ring priority Lua sends (0 = the chunk the player stands in) to
    /// the value used for authority decisions. Every peer in a lobby must use
    /// the same mapping, which is why ranking is a lobby-wide setting.
    pub(crate) fn effective_priority(self, ring: u8) -> u8 {
        if ring == 0 {
            // Own chunk: never lose it for being slow, or local sand and
            // liquid would rubber-band (listeners do not publish their edits).
            return 0;
        }
        ring.saturating_mul(3).saturating_add(self.bias())
    }
}

/// Applies a tier only after it has held for the hold time. Stalling counts
/// immediately; recovering from it does not.
#[derive(Default)]
pub(crate) struct TierTracker {
    current: SpeedTier,
    pending: Option<(SpeedTier, Instant)>,
}

impl TierTracker {
    pub(crate) fn update(&mut self, raw: SpeedTier, now: Instant, hold: Duration) -> SpeedTier {
        if raw == self.current {
            self.pending = None;
        } else if raw == SpeedTier::Stalled {
            self.current = raw;
            self.pending = None;
        } else {
            match self.pending {
                Some((tier, since)) if tier == raw => {
                    if now.duration_since(since) >= hold {
                        self.current = raw;
                        self.pending = None;
                    }
                }
                _ => self.pending = Some((raw, now)),
            }
        }
        self.current
    }
}

/// What a peer tells everyone else about itself once a second.
#[derive(Debug, Clone, Copy, Encode, Decode, Default, PartialEq)]
pub(crate) struct PeerHealth {
    /// Game speed in percent of real time, if measured yet.
    pub(crate) game_speed_pct: Option<u16>,
    /// Tier after hysteresis; the one used for authority when ranking is on.
    pub(crate) tier: SpeedTier,
    /// Chunks this peer is currently the single writer for.
    pub(crate) chunks_written: u16,
}

impl PeerHealth {
    pub(crate) fn new(speed: Option<f32>, tier: SpeedTier, chunks_written: usize) -> Self {
        Self {
            game_speed_pct: speed.map(|s| (s * 100.0).round().clamp(0.0, 999.0) as u16),
            tier,
            chunks_written: chunks_written.min(u16::MAX as usize) as u16,
        }
    }
}

/// What a peer tells each other peer when they connect, and again once its
/// game has loaded the material list.
#[derive(Debug, Clone, Encode, Decode, Default, PartialEq)]
pub(crate) struct PeerSetup {
    /// Proxy version, e.g. "v1.6.8".
    pub(crate) version: String,
    /// Enabled mods in load order.
    pub(crate) mods: Vec<String>,
    /// Hash of the game's material table, once the game has started.
    pub(crate) material_fingerprint: Option<u64>,
}

/// How two ordered mod lists differ. Material ids follow mod load order, so a
/// different order is as bad as a missing mod: terrain arrives garbled.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct ModListDiff {
    pub(crate) only_mine: Vec<String>,
    pub(crate) only_theirs: Vec<String>,
    pub(crate) order_differs: bool,
}

impl ModListDiff {
    pub(crate) fn compare(mine: &[String], theirs: &[String]) -> Self {
        let only_mine: Vec<String> = mine
            .iter()
            .filter(|m| !theirs.contains(m))
            .cloned()
            .collect();
        let only_theirs: Vec<String> = theirs
            .iter()
            .filter(|m| !mine.contains(m))
            .cloned()
            .collect();
        let common_mine = mine.iter().filter(|m| theirs.contains(m));
        let common_theirs = theirs.iter().filter(|m| mine.contains(m));
        let order_differs = !common_mine.eq(common_theirs);
        Self {
            only_mine,
            only_theirs,
            order_differs,
        }
    }

    pub(crate) fn matches(&self) -> bool {
        self.only_mine.is_empty() && self.only_theirs.is_empty() && !self.order_differs
    }

    /// One plain-language line, or None when the lists match.
    pub(crate) fn describe(&self, peer_name: &str) -> Option<String> {
        if self.matches() {
            return None;
        }
        let mut parts = Vec::new();
        if !self.only_theirs.is_empty() {
            parts.push(format!("you are missing {}", self.only_theirs.join(", ")));
        }
        if !self.only_mine.is_empty() {
            parts.push(format!(
                "{peer_name} is missing {}",
                self.only_mine.join(", ")
            ));
        }
        if self.order_differs {
            parts.push("load order differs".to_string());
        }
        Some(format!(
            "Mods differ from {peer_name}: {}",
            parts.join("; ")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(meter: &mut GameSpeedMeter, start: Instant, secs: f32, per_sec: f32) -> Instant {
        let n = (secs * per_sec) as u32;
        let step = Duration::from_secs_f32(1.0 / per_sec);
        let mut t = start;
        for _ in 0..n {
            t += step;
            meter.tick(t);
        }
        t
    }

    #[test]
    fn full_speed_reads_about_100_percent() {
        let mut m = GameSpeedMeter::default();
        let t0 = Instant::now();
        // 60 fps / 4 frames per message = 15 messages a second.
        let t = feed(&mut m, t0, 12.0, 15.0);
        let s = m.speed(t).unwrap();
        assert!((s - 1.0).abs() < 0.05, "{s}");
        assert_eq!(
            SpeedTier::from_speed(Some(s), m.stalled(t), &RankingLimits::default()),
            SpeedTier::Fast
        );
    }

    #[test]
    fn slow_game_reads_about_40_percent() {
        let mut m = GameSpeedMeter::default();
        let t0 = Instant::now();
        // 24 fps -> 6 messages a second.
        let t = feed(&mut m, t0, 12.0, 6.0);
        let s = m.speed(t).unwrap();
        assert!((s - 0.4).abs() < 0.05, "{s}");
        assert_eq!(
            SpeedTier::from_speed(Some(s), false, &RankingLimits::default()),
            SpeedTier::Slow
        );
    }

    #[test]
    fn no_reading_before_min_sample() {
        let mut m = GameSpeedMeter::default();
        let t0 = Instant::now();
        let t = feed(&mut m, t0, 1.0, 15.0);
        assert_eq!(m.speed(t), None);
        assert_eq!(
            SpeedTier::from_speed(m.speed(t), false, &RankingLimits::default()),
            SpeedTier::Steady
        );
    }

    #[test]
    fn silence_is_a_stall() {
        let mut m = GameSpeedMeter::default();
        let t0 = Instant::now();
        let t = feed(&mut m, t0, 5.0, 15.0);
        assert!(!m.stalled(t));
        assert!(m.stalled(t + Duration::from_secs(4)));
    }

    const HOLD: Duration = Duration::from_secs(10);

    #[test]
    fn slow_limit_is_adjustable() {
        let limits = RankingLimits {
            slow_below: 0.95,
            ..Default::default()
        };
        assert_eq!(
            SpeedTier::from_speed(Some(0.92), false, &limits),
            SpeedTier::Slow
        );
        assert_eq!(
            SpeedTier::from_speed(Some(0.96), false, &limits),
            SpeedTier::Fast
        );
    }

    #[test]
    fn tier_needs_to_hold_before_it_changes() {
        let mut tr = TierTracker::default();
        let t0 = Instant::now();
        assert_eq!(tr.update(SpeedTier::Slow, t0, HOLD), SpeedTier::Steady);
        assert_eq!(
            tr.update(SpeedTier::Slow, t0 + Duration::from_secs(5), HOLD),
            SpeedTier::Steady
        );
        // A wobble back resets the clock.
        assert_eq!(
            tr.update(SpeedTier::Steady, t0 + Duration::from_secs(6), HOLD),
            SpeedTier::Steady
        );
        assert_eq!(
            tr.update(SpeedTier::Slow, t0 + Duration::from_secs(7), HOLD),
            SpeedTier::Steady
        );
        assert_eq!(
            tr.update(SpeedTier::Slow, t0 + Duration::from_secs(17), HOLD),
            SpeedTier::Slow
        );
    }

    #[test]
    fn stall_counts_immediately_recovery_does_not() {
        let mut tr = TierTracker::default();
        let t0 = Instant::now();
        assert_eq!(tr.update(SpeedTier::Stalled, t0, HOLD), SpeedTier::Stalled);
        assert_eq!(
            tr.update(SpeedTier::Fast, t0 + Duration::from_secs(1), HOLD),
            SpeedTier::Stalled
        );
        assert_eq!(
            tr.update(SpeedTier::Fast, t0 + Duration::from_secs(11), HOLD),
            SpeedTier::Fast
        );
    }

    #[test]
    fn effective_priority_rules() {
        use SpeedTier::*;
        let e = |t: SpeedTier, r: u8| t.effective_priority(r);
        // Own chunk is never lost for being slow.
        assert!(e(Slow, 0) < e(Fast, 1));
        // Within one ring, the faster peer wins.
        assert!(e(Fast, 2) < e(Slow, 1));
        assert!(e(Steady, 2) < e(Slow, 1));
        // Same ring: tier decides.
        assert!(e(Fast, 1) < e(Steady, 1));
        assert!(e(Steady, 1) < e(Slow, 1));
        // Two rings apart: ring still wins.
        assert!(e(Slow, 1) < e(Fast, 3));
        assert!(e(Slow, 1) < e(Steady, 3));
        // Steady vs Fast one ring out: nearest still wins.
        assert!(e(Steady, 1) < e(Fast, 2));
        // No overflow at the top of Lua's range.
        assert_eq!(e(Slow, 255), 255);
    }

    #[test]
    fn mod_list_diff() {
        let s = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let a = s(&["quant.ew", "Apotheosis", "grahamsperks"]);
        assert!(ModListDiff::compare(&a, &a).matches());
        assert_eq!(ModListDiff::compare(&a, &a).describe("B"), None);

        let reordered = s(&["quant.ew", "grahamsperks", "Apotheosis"]);
        let d = ModListDiff::compare(&a, &reordered);
        assert!(d.order_differs && d.only_mine.is_empty() && d.only_theirs.is_empty());

        let missing = s(&["quant.ew", "Apotheosis"]);
        let d = ModListDiff::compare(&a, &missing);
        assert_eq!(d.only_mine, s(&["grahamsperks"]));
        assert!(!d.order_differs);
        assert_eq!(
            d.describe("B").unwrap(),
            "Mods differ from B: B is missing grahamsperks"
        );
    }
}
