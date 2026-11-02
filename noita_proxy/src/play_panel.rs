//! The Play screen: host and join side by side, and what is set up below.

use eframe::egui::{self, Align, Color32, Layout, RichText, Stroke, Ui};

use crate::join_check::CheckLevel;
use crate::session_panel::{ACCENT, BAD, GOOD, WARN};

/// What the proxy found on this PC, refreshed every few seconds.
pub(crate) struct SetupStatus {
    pub(crate) noita: (CheckLevel, String),
    pub(crate) ew_mod: (CheckLevel, String),
    pub(crate) other_mods: (CheckLevel, String),
}

impl SetupStatus {
    pub(crate) fn new(noita_found: bool, mod_ok: bool, enabled_mods: Option<&[String]>) -> Self {
        let noita = if noita_found {
            (CheckLevel::Good, "Found; path saved".to_string())
        } else {
            (
                CheckLevel::Bad,
                "Not found: pick noita.exe when the proxy asks".to_string(),
            )
        };
        let ew_mod = if mod_ok {
            (
                CheckLevel::Good,
                "Installed, matches this proxy".to_string(),
            )
        } else {
            (
                CheckLevel::Warn,
                "Missing or a different version: restart the proxy to install it".to_string(),
            )
        };
        let other_mods = match enabled_mods {
            None => (
                CheckLevel::Unknown,
                "Noita save folder not found".to_string(),
            ),
            Some(mods) => {
                let others: Vec<&str> = mods
                    .iter()
                    .filter(|m| *m != "quant.ew")
                    .map(String::as_str)
                    .collect();
                match others.len() {
                    0 => (CheckLevel::Good, "None enabled".to_string()),
                    1 => (
                        CheckLevel::Warn,
                        format!("{} is on: load order is compared on join", others[0]),
                    ),
                    n => (
                        CheckLevel::Warn,
                        format!(
                            "{n} mods on ({}): load order is compared on join",
                            others.join(", ")
                        ),
                    ),
                }
            }
        };
        Self {
            noita,
            ew_mod,
            other_mods,
        }
    }
}

/// The parts of the app's state the Play screen edits or shows.
pub(crate) struct PlayView<'a> {
    pub(crate) host_with_steam: &'a mut bool,
    pub(crate) public_lobby: &'a mut bool,
    pub(crate) allow_friends: &'a mut bool,
    /// An IP address or a Steam lobby code.
    pub(crate) join_field: &'a mut String,
    /// Err with the reason when Steam is not available.
    pub(crate) steam: Result<(), String>,
    pub(crate) port: u16,
    pub(crate) setup: &'a SetupStatus,
}

pub(crate) enum PlayAction {
    HostIp,
    HostSteam,
    Join,
    PasteLobbyCode,
    OpenLobbyList,
}

fn primary_button(ui: &mut Ui, text: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(text).strong())
            .fill(ACCENT.gamma_multiply(0.25))
            .stroke(Stroke::new(1.5, ACCENT))
            .min_size(egui::vec2(120.0, 28.0)),
    )
}

fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .fill(ui.visuals().extreme_bg_color.gamma_multiply(0.85))
        .stroke(Stroke::new(1.0, Color32::from_gray(70)))
        .corner_radius(8)
        .inner_margin(14)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(190.0);
            add(ui)
        })
        .inner
}

fn status_row(ui: &mut Ui, name: &str, (level, text): &(CheckLevel, String)) {
    let color = match level {
        CheckLevel::Good => GOOD,
        CheckLevel::Warn => WARN,
        CheckLevel::Bad => BAD,
        CheckLevel::Unknown => Color32::GRAY,
    };
    ui.horizontal(|ui| {
        ui.colored_label(color, "●");
        ui.label(name);
    });
    ui.label(RichText::new(text).weak());
    ui.end_row();
}

pub(crate) fn show(ui: &mut Ui, view: PlayView) -> Option<PlayAction> {
    let mut action = None;
    let steam_ok = view.steam.is_ok();
    if !steam_ok {
        *view.host_with_steam = false;
    }
    ui.columns(2, |cols| {
        card(&mut cols[0], |ui| {
            ui.label(RichText::new("Host a game").strong().size(15.0));
            ui.add_space(6.0);
            ui.radio_value(view.host_with_steam, false, "Over the internet or LAN (IP)");
            ui.add_enabled_ui(steam_ok, |ui| {
                let r = ui.radio_value(view.host_with_steam, true, "Steam lobby");
                if let Err(e) = &view.steam {
                    r.on_disabled_hover_text(format!("Steam is not available: {e}"));
                }
            });
            ui.add_space(8.0);
            if *view.host_with_steam {
                ui.checkbox(view.public_lobby, "List in the public lobby list");
                ui.checkbox(view.allow_friends, "Let Steam friends join");
            } else {
                ui.label(RichText::new("Port").small().weak());
                ui.horizontal(|ui| {
                    egui::Frame::new()
                        .stroke(Stroke::new(1.0, Color32::from_gray(80)))
                        .corner_radius(6)
                        .inner_margin(egui::Margin::symmetric(10, 4))
                        .show(ui, |ui| {
                            ui.set_min_width(90.0);
                            ui.label(view.port.to_string());
                        });
                    ui.label(RichText::new("(UDP, open on the firewall)").small().weak());
                });
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if primary_button(ui, "Start hosting").clicked() {
                    action = Some(if *view.host_with_steam {
                        PlayAction::HostSteam
                    } else {
                        PlayAction::HostIp
                    });
                }
            });
        });
        card(&mut cols[1], |ui| {
            ui.label(RichText::new("Join a game").strong().size(15.0));
            ui.add_space(6.0);
            let hint = if steam_ok {
                "Address or lobby code"
            } else {
                "Address"
            };
            ui.label(RichText::new(hint).small().weak());
            let field = ui.add(
                egui::TextEdit::singleline(view.join_field)
                    .hint_text("192.168.1.20:5123")
                    .desired_width(f32::INFINITY),
            );
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            ui.label(
                RichText::new("Mods are checked against the host first.")
                    .small()
                    .weak(),
            );
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let can_join = !view.join_field.trim().is_empty();
                let connect = ui
                    .add_enabled_ui(can_join, |ui| primary_button(ui, "Connect"))
                    .inner;
                if connect.clicked() || (enter && can_join) {
                    action = Some(PlayAction::Join);
                }
                if steam_ok {
                    if ui.button("Paste lobby code").clicked() {
                        action = Some(PlayAction::PasteLobbyCode);
                    }
                    if ui.button("Lobby list").clicked() {
                        action = Some(PlayAction::OpenLobbyList);
                    }
                }
            });
        });
    });

    ui.add_space(14.0);
    ui.label(RichText::new("Setup").strong().size(15.0));
    ui.add_space(4.0);
    egui::Grid::new("play_setup")
        .num_columns(2)
        .spacing([28.0, 8.0])
        .show(ui, |ui| {
            status_row(ui, "Noita", &view.setup.noita);
            status_row(ui, "Entangled Worlds mod", &view.setup.ew_mod);
            status_row(ui, "Other mods", &view.setup.other_mods);
        });
    ui.with_layout(Layout::right_to_left(Align::Max), |ui| {
        ui.add_enabled_ui(false, |ui| primary_button(ui, "Launch Noita"))
            .response
            .on_disabled_hover_text("Available once you host or join a game.");
    });
    action
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_status_lines() {
        let mods = vec!["quant.ew".to_string(), "Apotheosis".to_string()];
        let s = SetupStatus::new(true, true, Some(&mods));
        assert_eq!(s.noita.0, CheckLevel::Good);
        assert_eq!(
            s.other_mods,
            (
                CheckLevel::Warn,
                "Apotheosis is on: load order is compared on join".to_string()
            )
        );
        let s = SetupStatus::new(false, false, Some(&mods[..1]));
        assert_eq!(s.noita.0, CheckLevel::Bad);
        assert_eq!(s.ew_mod.0, CheckLevel::Warn);
        assert_eq!(s.other_mods, (CheckLevel::Good, "None enabled".to_string()));
    }
}
