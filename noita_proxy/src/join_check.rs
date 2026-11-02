//! The join check: right after connecting, before Noita is launched, compare
//! our version, mods, load order and material list with the host's, and say
//! in plain words what to fix. Shown only when something differs.

use eframe::egui::{self, Align, Color32, Layout, RichText, Stroke, Ui};

use crate::net::peer_stats::{ModListDiff, PeerSetup};
use crate::session_panel::{ACCENT, BAD, GOOD, WARN, chip};

const EW_MOD_ID: &str = "quant.ew";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum CheckLevel {
    Good,
    Warn,
    Bad,
    Unknown,
}

impl CheckLevel {
    fn color(self) -> Color32 {
        match self {
            CheckLevel::Good => GOOD,
            CheckLevel::Warn => WARN,
            CheckLevel::Bad => BAD,
            CheckLevel::Unknown => Color32::GRAY,
        }
    }
}

#[derive(Debug, PartialEq)]
pub(crate) struct CheckRow {
    pub(crate) name: String,
    pub(crate) host: String,
    pub(crate) you: String,
    pub(crate) level: CheckLevel,
}

pub(crate) struct JoinCheck {
    /// What we joined, e.g. "192.168.1.20:5123" or "a Steam lobby".
    pub(crate) target: String,
    pub(crate) rows: Vec<CheckRow>,
    /// (what is wrong, what to do), most important first.
    pub(crate) advice: Vec<(String, String)>,
}

pub(crate) enum JoinAction {
    Reconnect,
    JoinAnyway,
    Cancel,
}

fn display_name(mod_id: &str) -> &str {
    if mod_id == EW_MOD_ID {
        "Entangled Worlds"
    } else {
        mod_id
    }
}

fn fingerprint(fp: Option<u64>) -> String {
    fp.map_or("Known once Noita starts".to_string(), |f| {
        format!("Fingerprint {:04x}", f & 0xffff)
    })
}

impl JoinCheck {
    pub(crate) fn compare(target: String, host: &PeerSetup, mine: &PeerSetup) -> Self {
        let mut rows = Vec::new();
        let mut advice = Vec::new();

        let version_ok = host.version == mine.version;
        rows.push(CheckRow {
            name: "Entangled Worlds".to_string(),
            host: host.version.clone(),
            you: mine.version.clone(),
            level: if version_ok {
                CheckLevel::Good
            } else {
                CheckLevel::Bad
            },
        });
        if !version_ok {
            advice.push((
                "Different Entangled Worlds versions can desync or fail to start.".to_string(),
                "Update the proxy on both PCs to the same version, then reconnect.".to_string(),
            ));
        }

        // Every other mod either of us has, host's order first.
        let mut others: Vec<&String> = host.mods.iter().filter(|m| *m != EW_MOD_ID).collect();
        for m in mine.mods.iter().filter(|m| *m != EW_MOD_ID) {
            if !others.contains(&m) {
                others.push(m);
            }
        }
        let enabled = |list: &[String], m: &String| {
            if list.contains(m) {
                "Enabled"
            } else {
                "Not enabled"
            }
        };
        for m in others {
            let both = host.mods.contains(m) && mine.mods.contains(m);
            rows.push(CheckRow {
                name: m.clone(),
                host: enabled(&host.mods, m).to_string(),
                you: enabled(&mine.mods, m).to_string(),
                level: if both {
                    CheckLevel::Good
                } else {
                    CheckLevel::Bad
                },
            });
        }

        let diff = ModListDiff::compare(&host.mods, &mine.mods);
        let order = |list: &[String]| {
            list.iter()
                .filter(|m| host.mods.contains(m) && mine.mods.contains(m))
                .map(|m| display_name(m))
                .collect::<Vec<_>>()
                .join(", ")
        };
        rows.push(CheckRow {
            name: "Load order".to_string(),
            host: order(&host.mods),
            you: order(&mine.mods),
            level: if diff.order_differs {
                CheckLevel::Warn
            } else {
                CheckLevel::Good
            },
        });

        let materials = match (host.material_fingerprint, mine.material_fingerprint) {
            (Some(a), Some(b)) if a == b => CheckLevel::Good,
            (Some(_), Some(_)) => CheckLevel::Bad,
            _ => CheckLevel::Unknown,
        };
        rows.push(CheckRow {
            name: "Material list".to_string(),
            host: fingerprint(host.material_fingerprint),
            you: fingerprint(mine.material_fingerprint),
            level: materials,
        });

        if diff.order_differs || materials == CheckLevel::Bad {
            advice.push((
                "A different load order shifts material numbers, so terrain can look wrong or garbled."
                    .to_string(),
                "In Noita's Mods menu, put the mods in the host's order, then reconnect.".to_string(),
            ));
        }
        if !diff.only_mine.is_empty() || !diff.only_theirs.is_empty() {
            advice.push((
                "Mods only one of you has can desync enemies, items and terrain.".to_string(),
                "In Noita's Mods menu, enable the same mods as the host, then reconnect."
                    .to_string(),
            ));
        }

        Self {
            target,
            rows,
            advice,
        }
    }

    pub(crate) fn differences(&self) -> usize {
        self.rows
            .iter()
            .filter(|r| matches!(r.level, CheckLevel::Warn | CheckLevel::Bad))
            .count()
    }

    pub(crate) fn report_text(&self) -> String {
        let mut s = format!("Entangled Worlds join check: {}\n\n", self.target);
        for r in &self.rows {
            s.push_str(&format!(
                "[{:?}] {}: host {} / you {}\n",
                r.level, r.name, r.host, r.you
            ));
        }
        for (what, todo) in &self.advice {
            s.push_str(&format!("\n{what}\n{todo}\n"));
        }
        s
    }
}

pub(crate) fn show(ui: &mut Ui, check: &JoinCheck) -> Option<JoinAction> {
    let mut action = None;
    ui.horizontal(|ui| {
        ui.label(RichText::new(format!("Joining {}", check.target)).strong());
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let n = check.differences();
            let text = if n == 1 {
                "1 difference".to_string()
            } else {
                format!("{n} differences")
            };
            chip(ui, &text, WARN);
        });
    });
    ui.label(
        RichText::new("Mods are compared with the host before the game starts.")
            .small()
            .weak(),
    );
    ui.add_space(6.0);

    egui::Grid::new("join_check")
        .num_columns(3)
        .spacing([28.0, 10.0])
        .show(ui, |ui| {
            for h in ["Check", "Host", "You"] {
                ui.label(RichText::new(h).small().weak());
            }
            ui.end_row();
            for r in &check.rows {
                ui.horizontal(|ui| {
                    ui.colored_label(r.level.color(), "●");
                    ui.label(&r.name);
                });
                let strong = r.level != CheckLevel::Good;
                for v in [&r.host, &r.you] {
                    let text = RichText::new(v);
                    ui.label(if strong { text } else { text.weak() });
                }
                ui.end_row();
            }
        });

    for (what, todo) in &check.advice {
        ui.add_space(8.0);
        egui::Frame::new()
            .fill(WARN.gamma_multiply(0.1))
            .stroke(Stroke::new(1.0, WARN))
            .corner_radius(8)
            .inner_margin(10)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(what);
                ui.label(RichText::new(todo).weak());
            });
    }

    ui.add_space(12.0);
    ui.horizontal(|ui| {
        let reconnect = egui::Button::new(RichText::new("Reconnect after fixing").strong())
            .fill(ACCENT.gamma_multiply(0.25))
            .stroke(Stroke::new(1.5, ACCENT));
        if ui.add(reconnect).clicked() {
            action = Some(JoinAction::Reconnect);
        }
        if ui.button("Join anyway").clicked() {
            action = Some(JoinAction::JoinAnyway);
        }
        if ui.button("Copy report").clicked() {
            ui.ctx().copy_text(check.report_text());
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.button("Cancel").clicked() {
                action = Some(JoinAction::Cancel);
            }
        });
    });
    action
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn setup(v: &str, mods: &[&str], fp: Option<u64>) -> PeerSetup {
        PeerSetup {
            version: v.into(),
            mods: mods.iter().map(|m| m.to_string()).collect(),
            material_fingerprint: fp,
        }
    }

    #[test]
    fn matching_setups_have_no_differences() {
        let s = setup("v1.6.8", &["quant.ew", "Apotheosis"], Some(7));
        let c = JoinCheck::compare("host".into(), &s, &s);
        assert_eq!(c.differences(), 0);
        assert!(c.advice.is_empty());
    }

    #[test]
    fn load_order_and_materials_are_flagged() {
        let host = setup("v1.6.8", &["quant.ew", "Apotheosis"], Some(0xa41c));
        let me = setup("v1.6.8", &["Apotheosis", "quant.ew"], Some(0x9e07));
        let c = JoinCheck::compare("192.168.1.20:5123".into(), &host, &me);
        assert_eq!(c.differences(), 2);
        let order = c.rows.iter().find(|r| r.name == "Load order").unwrap();
        assert_eq!(order.host, "Entangled Worlds, Apotheosis");
        assert_eq!(order.you, "Apotheosis, Entangled Worlds");
        let mats = c.rows.iter().find(|r| r.name == "Material list").unwrap();
        assert_eq!(mats.host, "Fingerprint a41c");
        assert_eq!(mats.level, CheckLevel::Bad);
        assert_eq!(c.advice.len(), 1);
        assert!(
            c.report_text()
                .contains("host Fingerprint a41c / you Fingerprint 9e07")
        );
    }

    #[test]
    fn missing_mod_and_unknown_materials() {
        let host = setup("v1.6.8", &["quant.ew", "Apotheosis"], Some(1));
        let me = setup("v1.6.8", &["quant.ew"], None);
        let c = JoinCheck::compare("host".into(), &host, &me);
        let apo = c.rows.iter().find(|r| r.name == "Apotheosis").unwrap();
        assert_eq!(
            (apo.host.as_str(), apo.you.as_str()),
            ("Enabled", "Not enabled")
        );
        let mats = c.rows.iter().find(|r| r.name == "Material list").unwrap();
        assert_eq!(mats.level, CheckLevel::Unknown);
        assert_eq!(c.differences(), 1);
    }
}
