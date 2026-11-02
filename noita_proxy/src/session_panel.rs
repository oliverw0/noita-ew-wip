//! The "Session" tab: who is running slow, who writes which chunks, and
//! plain-language alerts about what to fix. It only reads; the one thing it
//! can change is the host's ranking setting. Only built while the tab is open.

use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Color32, CornerRadius, Layout, RichText, Sense, Stroke, Ui, Vec2};

use crate::net::{
    NetManager,
    omni::{OmniPeerId, PeerVariant},
    peer_stats::{ModListDiff, PeerHealth, PeerSetup, SpeedTier},
    world::world_model::ChunkCoord,
};

/// A peer whose last report is older than this is shown as stalled.
const REPORT_STALE_AFTER: Duration = Duration::from_secs(5);
/// Chunks shown around the player in each direction (a peer loads up to 3).
const MAP_RADIUS: i32 = 3;

pub(crate) const GOOD: Color32 = Color32::from_rgb(0x4c, 0xc3, 0x6b);
pub(crate) const WARN: Color32 = Color32::from_rgb(0xf0, 0xb4, 0x29);
pub(crate) const BAD: Color32 = Color32::from_rgb(0xe8, 0x5d, 0x4f);
pub(crate) const ACCENT: Color32 = Color32::from_rgb(0x5b, 0x9b, 0xf0);

/// One colour per player, by join order, for the chunk map.
const PLAYER_COLORS: [Color32; 6] = [
    ACCENT,
    Color32::from_rgb(0xe3, 0x8b, 0x4f),
    Color32::from_rgb(0xa9, 0x7b, 0xe0),
    Color32::from_rgb(0x4f, 0xc1, 0xb8),
    Color32::from_rgb(0xe0, 0x6f, 0xa8),
    Color32::from_rgb(0xb5, 0xc1, 0x4f),
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Level {
    Good,
    Warn,
}

pub(crate) struct PlayerRow {
    pub(crate) id: OmniPeerId,
    pub(crate) name: String,
    pub(crate) is_me: bool,
    pub(crate) is_host: bool,
    pub(crate) health: Option<PeerHealth>,
    pub(crate) latency_ms: Option<i32>,
    pub(crate) color: Color32,
}

impl PlayerRow {
    fn tier(&self) -> Option<SpeedTier> {
        self.health.map(|h| h.tier)
    }

    fn speed_pct(&self) -> Option<u16> {
        self.health.and_then(|h| h.game_speed_pct)
    }
}

/// Everything the tab shows, gathered in one go.
pub(crate) struct SessionView {
    /// Ranking in effect this run.
    pub(crate) ranking: bool,
    /// Ranking as the host has set it for the next run.
    pub(crate) ranking_next: bool,
    pub(crate) is_host: bool,
    /// Fastest first.
    pub(crate) rows: Vec<PlayerRow>,
    pub(crate) alerts: Vec<(Level, String)>,
    /// The chunk our player stands in, and who writes each loaded chunk.
    pub(crate) chunk_map: Option<(ChunkCoord, Vec<(ChunkCoord, OmniPeerId)>)>,
    pub(crate) my_mods: Option<Vec<String>>,
}

pub(crate) enum SessionAction {
    SetRanking(bool),
}

impl SessionView {
    pub(crate) fn from_netman(netman: &NetManager) -> Self {
        let now = Instant::now();
        let nicknames = netman.nicknames.lock().unwrap().clone();
        let health = netman.peer_health.lock().unwrap().clone();
        let latency = latency_by_peer(netman);
        let me = netman.peer.my_id();
        let host = netman.peer.host_id();
        let mut peers = netman.peer.iter_peer_ids();
        peers.sort_by_key(|p| p.0);
        let rows = peers
            .into_iter()
            .enumerate()
            .map(|(i, id)| {
                let health = health.get(&id).map(|(h, at)| {
                    let mut h = *h;
                    if now.duration_since(*at) > REPORT_STALE_AFTER {
                        h.tier = SpeedTier::Stalled;
                    }
                    h
                });
                PlayerRow {
                    id,
                    name: nicknames
                        .get(&id)
                        .cloned()
                        .unwrap_or_else(|| id.to_string()),
                    is_me: id == me,
                    is_host: id == host,
                    health,
                    latency_ms: latency.iter().find(|(p, _)| *p == id).map(|(_, l)| *l),
                    color: PLAYER_COLORS[i % PLAYER_COLORS.len()],
                }
            })
            .collect();
        let (center, writers) = netman.chunk_writers.lock().unwrap().clone();
        let mods_compared = !netman.peer_setup.lock().unwrap().is_empty();
        Self::new(
            netman
                .settings
                .lock()
                .unwrap()
                .rank_by_game_speed
                .unwrap_or(false),
            netman.peer.is_host(),
            rows,
            setup_warnings(netman),
            mods_compared,
            center.map(|c| (c, writers)),
            netman.my_mods(),
        )
    }

    pub(crate) fn new(
        ranking: bool,
        is_host: bool,
        mut rows: Vec<PlayerRow>,
        setup_warnings: Vec<String>,
        mods_compared: bool,
        chunk_map: Option<(ChunkCoord, Vec<(ChunkCoord, OmniPeerId)>)>,
        my_mods: Option<Vec<String>>,
    ) -> Self {
        // Fastest first; peers with no reading yet go last.
        rows.sort_by_key(|r| std::cmp::Reverse(r.speed_pct().map(i32::from).unwrap_or(-1)));
        let alerts = alerts(&rows, &setup_warnings, mods_compared);
        Self {
            ranking,
            ranking_next: ranking,
            is_host,
            rows,
            alerts,
            chunk_map,
            my_mods,
        }
    }
}

fn latency_by_peer(netman: &NetManager) -> Vec<(OmniPeerId, i32)> {
    match &netman.peer {
        PeerVariant::Tangled(_) => Vec::new(),
        PeerVariant::Steam(peer) => peer
            .generate_report()
            .per_peer_statuses
            .into_iter()
            .filter_map(|e| match e.status {
                crate::net::steam_networking::PerPeerStatus::Connected { realtimeinfo } => {
                    Some((e.peer, realtimeinfo.ping()))
                }
                _ => None,
            })
            .collect(),
    }
}

/// Plain-language lines for every peer whose version, mods or materials
/// differ from ours. Shown in the status bar and the Session tab.
pub(crate) fn setup_warnings(netman: &NetManager) -> Vec<String> {
    let mine = netman.my_setup();
    let nicknames = netman.nicknames.lock().unwrap();
    let mut out: Vec<String> = netman
        .peer_setup
        .lock()
        .unwrap()
        .iter()
        .filter_map(|(id, theirs)| {
            let name = nicknames.get(id).cloned().unwrap_or_else(|| id.to_string());
            setup_warning(&name, &mine, theirs)
        })
        .collect();
    out.sort();
    out
}

fn setup_warning(name: &str, mine: &PeerSetup, theirs: &PeerSetup) -> Option<String> {
    if mine.version != theirs.version {
        return Some(format!(
            "{name} runs Entangled Worlds {} (you: {})",
            theirs.version, mine.version
        ));
    }
    if !mine.mods.is_empty()
        && let Some(line) = ModListDiff::compare(&mine.mods, &theirs.mods).describe(name)
    {
        return Some(line);
    }
    match (mine.material_fingerprint, theirs.material_fingerprint) {
        (Some(a), Some(b)) if a != b => Some(format!(
            "Material list differs from {name}: terrain may look garbled"
        )),
        _ => None,
    }
}

fn alerts(
    rows: &[PlayerRow],
    setup_warnings: &[String],
    mods_compared: bool,
) -> Vec<(Level, String)> {
    let mut out = Vec::new();
    for r in rows {
        match r.tier() {
            Some(SpeedTier::Slow) => out.push((
                Level::Warn,
                format!(
                    "{} runs at {}% game speed: their world is behind real time.",
                    r.name,
                    r.speed_pct().unwrap_or(0)
                ),
            )),
            Some(SpeedTier::Stalled) => out.push((
                Level::Warn,
                format!(
                    "{} has stopped reporting: loading, paused or frozen.",
                    r.name
                ),
            )),
            _ => {}
        }
    }
    if !out.iter().any(|(l, _)| *l == Level::Warn) && rows.iter().all(|r| r.health.is_some()) {
        out.push((Level::Good, "Every player's game is keeping up".to_string()));
    }
    for w in setup_warnings {
        out.push((Level::Warn, w.clone()));
    }
    if setup_warnings.is_empty() && mods_compared {
        out.push((Level::Good, "Mod lists match on all players".to_string()));
    }
    out
}

fn fmt_speed(r: &PlayerRow) -> String {
    r.speed_pct().map_or("-".to_string(), |s| format!("{s}%"))
}

fn fmt_latency(r: &PlayerRow) -> String {
    if r.is_me {
        "local".to_string()
    } else {
        r.latency_ms.map_or("-".to_string(), |l| format!("{l} ms"))
    }
}

fn fmt_role(r: &PlayerRow) -> String {
    match (r.is_me, r.is_host) {
        (true, true) => format!("{} (you, host)", r.name),
        (true, false) => format!("{} (you)", r.name),
        (false, true) => format!("{} (host)", r.name),
        (false, false) => r.name.clone(),
    }
}

fn tier_style(tier: Option<SpeedTier>) -> (&'static str, Color32) {
    match tier {
        None => ("No data yet", Color32::GRAY),
        Some(t @ SpeedTier::Fast) => (t.label(), GOOD),
        Some(t @ SpeedTier::Steady) => (t.label(), Color32::LIGHT_GRAY),
        Some(t) => (t.label(), WARN),
    }
}

pub(crate) fn diagnostics_text(view: &SessionView) -> String {
    let mut s = String::new();
    s.push_str(&format!(
        "Entangled Worlds {} session diagnostics\n",
        env!("CARGO_PKG_VERSION")
    ));
    s.push_str(&format!(
        "Rank by game speed: {}\n\n",
        if view.ranking {
            "applied"
        } else {
            "shown only"
        }
    ));
    for (i, r) in view.rows.iter().enumerate() {
        s.push_str(&format!(
            "{}. {} | speed {} | latency {} | chunks {} | {}\n",
            i + 1,
            fmt_role(r),
            fmt_speed(r),
            fmt_latency(r),
            r.health.map_or(0, |h| h.chunks_written),
            tier_style(r.tier()).0,
        ));
    }
    s.push('\n');
    for (_, a) in &view.alerts {
        s.push_str(a);
        s.push('\n');
    }
    if let Some(mods) = &view.my_mods {
        s.push_str(&format!("\nMy mods (load order): {}\n", mods.join(", ")));
    }
    s
}

/// A rounded, tinted label, like the status chips in the mock-ups.
pub(crate) fn chip(ui: &mut Ui, text: &str, color: Color32) {
    egui::Frame::new()
        .fill(color.gamma_multiply(0.18))
        .stroke(Stroke::new(1.0, color))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::symmetric(10, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).small().color(Color32::WHITE));
        });
}

fn speed_bar(ui: &mut Ui, pct: Option<u16>, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(80.0, 10.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_stroke(
        rect,
        5.0,
        Stroke::new(1.0, Color32::from_gray(70)),
        egui::StrokeKind::Inside,
    );
    if let Some(p) = pct {
        let mut fill = rect;
        fill.set_width(rect.width() * (f32::from(p) / 100.0).clamp(0.0, 1.0));
        painter.rect_filled(fill, 5.0, color);
    }
}

fn chunk_map(ui: &mut Ui, view: &SessionView) {
    ui.label(RichText::new("Nearby chunks, by writer").strong());
    ui.add_space(4.0);
    let Some((center, writers)) = &view.chunk_map else {
        ui.label(RichText::new("Shown once your game is running.").weak());
        return;
    };
    let cell = 20.0;
    let gap = 4.0;
    let side = (2 * MAP_RADIUS + 1) as f32;
    ui.horizontal(|ui| {
        let size = Vec2::splat(side * cell + (side - 1.0) * gap);
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let painter = ui.painter();
        for dy in -MAP_RADIUS..=MAP_RADIUS {
            for dx in -MAP_RADIUS..=MAP_RADIUS {
                let c = ChunkCoord(center.0 + dx, center.1 + dy);
                let min = rect.min
                    + Vec2::new(
                        (dx + MAP_RADIUS) as f32 * (cell + gap),
                        (dy + MAP_RADIUS) as f32 * (cell + gap),
                    );
                let r = egui::Rect::from_min_size(min, Vec2::splat(cell));
                let writer = writers.iter().find(|(wc, _)| *wc == c).map(|(_, p)| *p);
                let color = writer
                    .and_then(|p| view.rows.iter().find(|row| row.id == p))
                    .map(|row| row.color);
                match color {
                    Some(col) => {
                        painter.rect_filled(r, 4.0, col.gamma_multiply(0.45));
                        painter.rect_stroke(
                            r,
                            4.0,
                            Stroke::new(1.0, col),
                            egui::StrokeKind::Inside,
                        );
                    }
                    None => {
                        painter.rect_stroke(
                            r,
                            4.0,
                            Stroke::new(1.0, Color32::from_gray(60)),
                            egui::StrokeKind::Inside,
                        );
                    }
                }
                if dx == 0 && dy == 0 {
                    painter.rect_stroke(
                        r.expand(2.0),
                        5.0,
                        Stroke::new(1.5, Color32::WHITE),
                        egui::StrokeKind::Outside,
                    );
                }
            }
        }
        ui.add_space(12.0);
        ui.vertical(|ui| {
            for row in &view.rows {
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
                    ui.painter()
                        .rect_filled(r, 3.0, row.color.gamma_multiply(0.6));
                    let slow = matches!(row.tier(), Some(SpeedTier::Slow | SpeedTier::Stalled));
                    let name = if slow {
                        format!("{} (slow)", row.name)
                    } else {
                        row.name.clone()
                    };
                    ui.label(RichText::new(name).small());
                });
            }
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
                ui.painter().rect_stroke(
                    r.expand(1.0),
                    3.0,
                    Stroke::new(1.5, Color32::WHITE),
                    egui::StrokeKind::Outside,
                );
                ui.label(RichText::new("You are here").small());
            });
        });
    });
}

pub(crate) fn show(ui: &mut Ui, view: &SessionView) -> Option<SessionAction> {
    let mut action = None;
    ui.horizontal(|ui| {
        let who = if view.is_host {
            ", you are the host"
        } else {
            ""
        };
        ui.label(RichText::new(format!("{} players{who}", view.rows.len())).strong());
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if view.ranking {
                chip(ui, "Ranking: applied to authority", ACCENT);
            } else {
                chip(ui, "Ranking: shown only, not applied", ACCENT);
            }
        });
    });
    ui.add_space(6.0);

    egui::Grid::new("session_players")
        .striped(true)
        .num_columns(6)
        .spacing([18.0, 8.0])
        .show(ui, |ui| {
            for h in [
                "Rank",
                "Player",
                "Game speed",
                "Latency",
                "Chunks written",
                "Status",
            ] {
                ui.label(RichText::new(h).small().weak());
            }
            ui.end_row();
            for (i, r) in view.rows.iter().enumerate() {
                ui.label(format!("{}", i + 1));
                ui.label(fmt_role(r));
                let (status, color) = tier_style(r.tier());
                ui.horizontal(|ui| {
                    let bar = if color == Color32::LIGHT_GRAY {
                        Color32::from_gray(150)
                    } else {
                        color
                    };
                    speed_bar(ui, r.speed_pct(), bar);
                    ui.label(fmt_speed(r));
                });
                ui.label(fmt_latency(r));
                ui.label(
                    r.health
                        .map_or("-".to_string(), |h| h.chunks_written.to_string()),
                );
                chip(ui, status, color);
                ui.end_row();
            }
        });

    ui.separator();
    ui.columns(2, |cols| {
        chunk_map(&mut cols[0], view);
        egui::Frame::group(cols[1].style()).show(&mut cols[1], |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("Alerts").strong());
            ui.add_space(4.0);
            for (level, text) in &view.alerts {
                let color = match level {
                    Level::Good => GOOD,
                    Level::Warn => WARN,
                };
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(color, "●");
                    ui.label(text);
                });
            }
        });
    });

    ui.separator();
    ui.horizontal(|ui| {
        let mut ranking = view.ranking_next;
        let toggle = ui
            .add_enabled(
                view.is_host,
                egui::Checkbox::new(
                    &mut ranking,
                    "Rank players by game speed (experimental, off by default)",
                ),
            )
            .on_disabled_hover_text("Only the host can change this.");
        if toggle.changed() {
            action = Some(SessionAction::SetRanking(ranking));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.button("Copy diagnostics").clicked() {
                ui.ctx().copy_text(diagnostics_text(view));
            }
        });
    });
    let note = if view.ranking_next != view.ranking {
        "Game speed is game seconds per real second: 24 fps shows as 40%. \
         The ranking change applies from the next run."
    } else {
        "Game speed is game seconds per real second: 24 fps shows as 40%."
    };
    ui.label(RichText::new(note).small().weak());
    // Reports arrive once a second; no need to redraw faster than that.
    ui.ctx().request_repaint_after(Duration::from_secs(1));
    action
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn row(id: u64, name: &str, speed: Option<u16>, tier: SpeedTier) -> PlayerRow {
        PlayerRow {
            id: OmniPeerId(id),
            name: name.to_string(),
            is_me: false,
            is_host: false,
            health: Some(PeerHealth {
                game_speed_pct: speed,
                tier,
                chunks_written: 3,
            }),
            latency_ms: Some(20),
            color: PLAYER_COLORS[(id as usize) % PLAYER_COLORS.len()],
        }
    }

    #[test]
    fn slow_player_gets_a_plain_alert() {
        let rows = [
            row(1, "A", Some(100), SpeedTier::Fast),
            row(2, "B", Some(40), SpeedTier::Slow),
        ];
        let a = alerts(&rows, &[], true);
        assert!(a.iter().any(|(l, t)| *l == Level::Warn
            && t == "B runs at 40% game speed: their world is behind real time."));
        assert!(!a.iter().any(|(_, t)| t.contains("keeping up")));
        assert!(a.iter().any(|(_, t)| t == "Mod lists match on all players"));
    }

    #[test]
    fn all_good_says_so() {
        let rows = [row(1, "A", Some(100), SpeedTier::Fast)];
        let a = alerts(&rows, &[], false);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].0, Level::Good);
    }

    #[test]
    fn rows_are_ranked_fastest_first() {
        let view = SessionView::new(
            false,
            true,
            vec![
                row(1, "A", None, SpeedTier::Steady),
                row(2, "B", Some(40), SpeedTier::Slow),
                row(3, "C", Some(85), SpeedTier::Steady),
            ],
            vec![],
            false,
            None,
            Some(vec!["quant.ew".into()]),
        );
        let names: Vec<_> = view.rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["C", "B", "A"]);
        let text = diagnostics_text(&view);
        assert!(text.contains("1. C | speed 85%"));
        assert!(text.contains("3. A | speed -"));
        assert!(text.contains("My mods (load order): quant.ew"));
    }

    #[test]
    fn setup_warning_precedence() {
        let s = |v: &str, mods: &[&str], fp: Option<u64>| PeerSetup {
            version: v.into(),
            mods: mods.iter().map(|m| m.to_string()).collect(),
            material_fingerprint: fp,
        };
        let me = s("v1.6.8", &["quant.ew", "Apotheosis"], Some(1));
        assert_eq!(setup_warning("B", &me, &me), None);
        assert_eq!(
            setup_warning("B", &me, &s("v1.6.7", &["quant.ew"], Some(2))).unwrap(),
            "B runs Entangled Worlds v1.6.7 (you: v1.6.8)"
        );
        assert!(
            setup_warning("B", &me, &s("v1.6.8", &["Apotheosis", "quant.ew"], Some(1)))
                .unwrap()
                .contains("load order differs")
        );
        assert_eq!(
            setup_warning("B", &me, &s("v1.6.8", &["quant.ew", "Apotheosis"], Some(2))).unwrap(),
            "Material list differs from B: terrain may look garbled"
        );
        // Not known yet: no warning.
        assert_eq!(
            setup_warning("B", &me, &s("v1.6.8", &["quant.ew", "Apotheosis"], None)),
            None
        );
    }
}
