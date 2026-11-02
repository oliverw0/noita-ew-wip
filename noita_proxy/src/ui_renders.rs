//! Renders the proxy's own panels to PNG with sample data, so the UI can be
//! looked at (and compared with the design mock-ups) without two PCs, Steam
//! or Noita. Needs a GPU, so it is ignored by default:
//!
//! ```sh
//! cargo test --release render_ui_screens -- --ignored
//! ```
//!
//! Images go to `NP_RENDER_DIR`, or `target/ui_renders`.

use std::cell::RefCell;
use std::path::PathBuf;

use eframe::egui::{self, Vec2, Visuals};
use egui_kittest::Harness;

use crate::app::{App, AppSavedState, show_diagnostics_settings};
use crate::join_check::{self, JoinCheck};
use crate::net::omni::OmniPeerId;
use crate::net::peer_stats::{PeerHealth, PeerSetup, SpeedTier};
use crate::net::world::world_model::ChunkCoord;
use crate::play_panel::{self, PlayView, SetupStatus};
use crate::session_panel::{self, PlayerRow, SessionView};
use crate::{DEFAULT_PORT, GameSettings};

fn out_dir() -> PathBuf {
    let dir = std::env::var_os("NP_RENDER_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/ui_renders"));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn render(name: &str, size: Vec2, ui_fn: impl FnMut(&mut egui::Ui)) {
    let mut ui_fn = ui_fn;
    // The app draws these inside a CentralPanel, so render them in one too.
    let mut harness = Harness::builder()
        .with_size(size)
        .with_pixels_per_point(2.0)
        .build(move |ctx| {
            egui::CentralPanel::default().show(ctx, &mut ui_fn);
        });
    harness.ctx.set_visuals(Visuals::dark());
    App::set_fonts(&harness.ctx);
    harness.run();
    let image = harness.render().expect("render");
    let path = out_dir().join(format!("{name}.png"));
    image.save(&path).unwrap();
    println!("wrote {}", path.display());
}

fn player(id: u64, name: &str, speed: Option<u16>, tier: SpeedTier, chunks: u16) -> PlayerRow {
    PlayerRow {
        id: OmniPeerId(id),
        name: name.to_string(),
        is_me: false,
        is_host: false,
        health: Some(PeerHealth {
            game_speed_pct: speed,
            tier,
            chunks_written: chunks,
        }),
        latency_ms: None,
        color: egui::Color32::GRAY,
    }
}

fn play() {
    let mods = vec!["quant.ew".to_string(), "Apotheosis".to_string()];
    let setup = SetupStatus::new(true, true, Some(&mods));
    let state = RefCell::new((false, false, true, "192.168.1.20:5123".to_string()));
    render("1_play", Vec2::new(740.0, 470.0), |ui| {
        let mut s = state.borrow_mut();
        let (steam, public, friends, addr) = &mut *s;
        play_panel::show(
            ui,
            PlayView {
                host_with_steam: steam,
                public_lobby: public,
                allow_friends: friends,
                join_field: addr,
                steam: Ok(()),
                port: DEFAULT_PORT,
                setup: &setup,
            },
        );
    });
}

fn join() {
    let host = PeerSetup {
        version: "v1.6.8".into(),
        mods: vec!["quant.ew".into(), "Apotheosis".into()],
        material_fingerprint: Some(0x0051_a41c),
    };
    let me = PeerSetup {
        version: "v1.6.8".into(),
        mods: vec!["Apotheosis".into(), "quant.ew".into()],
        material_fingerprint: Some(0x003e_9e07),
    };
    let check = JoinCheck::compare("192.168.1.20:5123".into(), &host, &me);
    render("2_join", Vec2::new(740.0, 290.0), |ui| {
        join_check::show(ui, &check);
    });
}

fn session() {
    let colors = [
        session_panel::ACCENT,
        egui::Color32::from_rgb(0xe3, 0x8b, 0x4f),
        egui::Color32::from_rgb(0xa9, 0x7b, 0xe0),
    ];
    let mut a = player(1, "Player A", Some(100), SpeedTier::Fast, 31);
    a.is_me = true;
    a.is_host = true;
    a.color = colors[0];
    let mut b = player(2, "Player B", Some(40), SpeedTier::Slow, 6);
    b.latency_ms = Some(38);
    b.color = colors[2];
    let mut c = player(3, "Player C", Some(85), SpeedTier::Steady, 18);
    c.latency_ms = Some(22);
    c.color = colors[1];
    // A writes around itself, C the chunks to the right, B only its own two.
    let mut writers = Vec::new();
    for dy in -3..=3 {
        for dx in -3..=3 {
            let who = if dx == 3 && dy >= 2 {
                2
            } else if dx >= 1 && dy >= -1 {
                3
            } else {
                1
            };
            writers.push((ChunkCoord(dx, dy), OmniPeerId(who)));
        }
    }
    let view = SessionView::new(
        false,
        true,
        vec![a, b, c],
        vec![],
        true,
        Some((ChunkCoord(0, 0), writers)),
        None,
    );
    render("3_session", Vec2::new(740.0, 385.0), |ui| {
        session_panel::show(ui, &view);
    });
}

fn settings() {
    let state = RefCell::new((
        GameSettings::default(),
        AppSavedState {
            log_performance: true,
            ..Default::default()
        },
    ));
    render("4_settings", Vec2::new(740.0, 292.0), |ui| {
        let mut s = state.borrow_mut();
        let (game, saved) = &mut *s;
        game.show_authority_editor(ui, true);
        ui.separator();
        show_diagnostics_settings(ui, saved);
    });
}

#[test]
#[ignore = "needs a GPU; run explicitly to regenerate the images"]
fn render_ui_screens() {
    play();
    join();
    session();
    settings();
}
