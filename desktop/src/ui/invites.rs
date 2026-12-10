//! Criar login para alguém (quem tem o poder de criar logins, sem ser admin): gera a chave
//! de uma pessoa nova e lista as chaves que a própria pessoa criou.

use std::sync::{Arc, Mutex};

use egui::{vec2, CornerRadius, Margin, RichText, Stroke, Ui};
use serde_json::json;

use super::widgets::*;
use crate::net::{Core, Invite};

pub struct Invites {
    name: String,
    list: Arc<Mutex<Option<Vec<Invite>>>>,
    created: Arc<Mutex<Option<(String, String)>>>,
}

impl Invites {
    pub fn open(core: &Core) -> Invites {
        let i = Invites { name: String::new(), list: Arc::default(), created: Arc::default() };
        i.reload(core);
        i
    }

    fn reload(&self, core: &Core) {
        let (c, list) = (core.clone(), self.list.clone());
        core.spawn(async move {
            match c.get::<Vec<Invite>>("/api/invites").await {
                Ok(l) => *list.lock().unwrap() = Some(l),
                Err(e) => c.toast(e, true),
            }
            c.ctx.request_repaint();
        });
    }

    fn create(&self, core: &Core, name: String) {
        let (c, created, list) = (core.clone(), self.created.clone(), self.list.clone());
        core.spawn(async move {
            match c.post::<serde_json::Value>("/api/admin/tokens", json!({ "name": name })).await {
                Ok(v) => {
                    let token = v["token"].as_str().unwrap_or_default().to_string();
                    let who = v["name"].as_str().unwrap_or_default().to_string();
                    *created.lock().unwrap() = Some((who, token));
                    if let Ok(l) = c.get::<Vec<Invite>>("/api/invites").await {
                        *list.lock().unwrap() = Some(l);
                    }
                }
                Err(e) => c.toast(e, true),
            }
            c.ctx.request_repaint();
        });
    }

    /// Devolve false quando a janela fecha.
    pub fn show(&mut self, ctx: &egui::Context, core: &Core) -> bool {
        modal(ctx, "convites", "Criar login", 520.0, |ui| self.body(ui, core))
    }

    fn body(&mut self, ui: &mut Ui, core: &Core) {
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        ui.horizontal(|ui| {
            let r = ui.add(text_field(&mut self.name, "Nome da pessoa").char_limit(32).desired_width(ui.available_width() - 140.0));
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let ok = !self.name.trim().is_empty();
            if (ui.add_enabled(ok, Btn::primary("Gerar chave").icon(Icon::Key)).clicked() || enter) && ok {
                self.create(core, self.name.trim().to_string());
                self.name.clear();
            }
        });
        let created = self.created.lock().unwrap().clone();
        if let Some((who, token)) = created {
            egui::Frame::NONE.fill(ACCENT.linear_multiply(0.1)).stroke(Stroke::new(1.0, ACCENT)).corner_radius(CornerRadius::same(10)).inner_margin(Margin::same(12)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(format!("Chave de {who}. Ela aparece só agora.")).size(14.0));
                ui.horizontal(|ui| {
                    let mut t = token.clone();
                    ui.add(egui::TextEdit::singleline(&mut t).desired_width(ui.available_width() - 190.0).font(egui::TextStyle::Monospace).margin(Margin::symmetric(10, 8)));
                    if ui.add(Btn::secondary("Copiar").icon(Icon::Copy)).clicked() {
                        ui.ctx().copy_text(token.clone());
                        core.toast("Chave copiada", false);
                    }
                    if ui.add(Btn::ghost("Já guardei")).clicked() {
                        *self.created.lock().unwrap() = None;
                    }
                });
            });
        }
        let list = self.list.lock().unwrap().clone();
        let Some(list) = list else {
            spinner(ui, 22.0);
            return;
        };
        if list.is_empty() {
            return;
        }
        ui.add_space(4.0);
        section_title(ui, "Logins que você criou");
        for t in list {
            egui::Frame::NONE.fill(BG2).stroke(Stroke::new(1.0, LINE)).corner_radius(CornerRadius::same(10)).inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    avatar(ui, &t.name, 28.0, false);
                    ui.label(bold(&t.name));
                    ui.label(RichText::new(format!("••••{}", t.last4)).monospace().color(MUTED));
                    ui.label(small(format!("último uso {}", t.last_used.map(when).unwrap_or_else(|| "nunca".into()))));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(Btn::ghost("Revogar").small()).on_hover_text("A chave para de funcionar na hora").clicked() {
                            let (c, list) = (core.clone(), self.list.clone());
                            let id = t.id;
                            core.spawn(async move {
                                if let Err(e) = c.delete::<serde_json::Value>(&format!("/api/invites/{id}")).await {
                                    c.toast(e, true);
                                }
                                if let Ok(l) = c.get::<Vec<Invite>>("/api/invites").await {
                                    *list.lock().unwrap() = Some(l);
                                }
                                c.ctx.request_repaint();
                            });
                        }
                    });
                });
            });
        }
    }
}
