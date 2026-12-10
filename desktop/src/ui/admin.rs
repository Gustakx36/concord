//! Administração: acessos (chaves) e canais com permissões por canal.

use std::sync::{Arc, Mutex};

use concord_shared::{perm, power, Channel, ChannelKind};
use egui::{pos2, vec2, Color32, CornerRadius, FontId, Margin, Rect, RichText, Sense, Stroke, StrokeKind, Ui};
use serde_json::json;

use super::widgets::*;
use super::Confirm;
use crate::net::{AdminPerson, Core};

#[derive(PartialEq)]
enum Tab {
    People,
    Channels,
}

pub struct Admin {
    tab: Tab,
    people: Arc<Mutex<Option<Vec<AdminPerson>>>>,
    people_version: usize,
    new_person: String,
    created: Arc<Mutex<Option<(String, String)>>>,
    new_channel: String,
    new_kind: String,
    open_perms: Option<i64>,
    rename: Option<(i64, String)>,
    extra: Vec<(i64, String)>,
}

/// Cartão de item de lista (pessoa, canal).
fn card(ui: &mut Ui, body: impl FnOnce(&mut Ui)) {
    egui::Frame::NONE.fill(BG2).stroke(Stroke::new(1.0, LINE)).corner_radius(CornerRadius::same(10)).inner_margin(Margin::symmetric(14, 10)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        body(ui);
    });
}

/// Aba no topo da janela.
fn tab(ui: &mut Ui, current: &mut Tab, value: Tab, i: Icon, text: &str) {
    let active = *current == value;
    let galley = ui.painter().layout_no_wrap(text.to_string(), FontId::proportional(14.0), TEXT);
    let (rect, resp) = ui.allocate_exact_size(vec2(galley.size().x + 46.0, 36.0), Sense::click());
    let hot = resp.hovered();
    let p = ui.painter();
    if active {
        p.rect_filled(rect, CornerRadius::same(8), PANEL2);
    } else if hot {
        p.rect_filled(rect, CornerRadius::same(8), BG2);
    }
    let color = if active || hot { TEXT } else { MUTED };
    super::icons::paint(p, Rect::from_center_size(pos2(rect.left() + 20.0, rect.center().y), vec2(17.0, 17.0)), i, color);
    p.galley(pos2(rect.left() + 34.0, rect.center().y - galley.size().y / 2.0), galley, color);
    if resp.clicked() {
        *current = value;
    }
}

/// Pílula de liga/desliga de um poder da pessoa.
fn chip(ui: &mut Ui, on: bool, text: &str, tip: &str) -> egui::Response {
    let galley = ui.painter().layout_no_wrap(format!("{} {text}", if on { "✓" } else { "+" }), FontId::proportional(12.5), TEXT);
    let (rect, resp) = ui.allocate_exact_size(vec2(galley.size().x + 22.0, 26.0), Sense::click());
    let hot = resp.hovered();
    let p = ui.painter();
    let (bg, border, fg) = if on { (ACCENT, ACCENT, Color32::WHITE) } else { (BG, if hot { ACCENT } else { LINE }, if hot { TEXT } else { MUTED }) };
    p.rect_filled(rect, CornerRadius::same(13), if on && hot { ACCENT2 } else { bg });
    p.rect_stroke(rect, CornerRadius::same(13), Stroke::new(1.0, border), StrokeKind::Inside);
    p.galley(pos2(rect.left() + 11.0, rect.center().y - galley.size().y / 2.0), galley, fg);
    resp.on_hover_text(tip).on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Botão de três estados da tabela de permissões: herda (·), permite (✓), nega (✕).
fn tri(ui: &mut Ui, state: u8, effective: bool, tip: String) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(38.0, 26.0), Sense::click());
    let hot = resp.hovered();
    let p = ui.painter();
    let (bg, border, fg, i) = match state {
        1 => (OK, OK, Color32::WHITE, Some(Icon::Check)),
        2 => (DANGER, DANGER, Color32::WHITE, Some(Icon::X)),
        _ => (if hot { PANEL2 } else { BG }, if hot { LINE2 } else { LINE }, FAINT, Some(if effective { Icon::Check } else { Icon::X })),
    };
    p.rect_filled(rect, CornerRadius::same(6), bg);
    p.rect_stroke(rect, CornerRadius::same(6), Stroke::new(1.0, border), StrokeKind::Inside);
    if let Some(i) = i {
        let size = if state == 0 { 12.0 } else { 15.0 };
        super::icons::paint(p, Rect::from_center_size(rect.center(), vec2(size, size)), i, fg);
    }
    resp.on_hover_text(tip)
}

impl Admin {
    pub fn open(core: &Core) -> Admin {
        let a = Admin {
            tab: Tab::People,
            people: Arc::default(),
            people_version: 0,
            new_person: String::new(),
            created: Arc::default(),
            new_channel: String::new(),
            new_kind: "text".into(),
            open_perms: None,
            rename: None,
            extra: vec![],
        };
        a.reload(core);
        a
    }

    fn reload(&self, core: &Core) {
        let (c, people) = (core.clone(), self.people.clone());
        core.spawn(async move {
            match c.get::<Vec<AdminPerson>>("/api/admin/people").await {
                Ok(list) => *people.lock().unwrap() = Some(list),
                Err(e) => c.toast(e, true),
            }
            c.ctx.request_repaint();
        });
    }

    fn create_key(&self, core: &Core, name: String) {
        let (c, created, people) = (core.clone(), self.created.clone(), self.people.clone());
        core.spawn(async move {
            match c.post::<serde_json::Value>("/api/admin/tokens", json!({ "name": name })).await {
                Ok(v) => {
                    let token = v["token"].as_str().unwrap_or_default().to_string();
                    let who = v["name"].as_str().unwrap_or_default().to_string();
                    *created.lock().unwrap() = Some((who, token));
                    if let Ok(list) = c.get::<Vec<AdminPerson>>("/api/admin/people").await {
                        *people.lock().unwrap() = Some(list);
                    }
                }
                Err(e) => c.toast(e, true),
            }
            c.ctx.request_repaint();
        });
    }

    pub fn show(&mut self, ctx: &egui::Context, core: &Core, confirm: &mut Option<Confirm>) -> bool {
        // a lista de pessoas mudou (alguém entrou/saiu, chave gerada em outro lugar): recarrega
        let version = core.store.lock().unwrap().people.len();
        if version != self.people_version {
            self.people_version = version;
            self.reload(core);
        }
        modal(ctx, "administracao", "Administração", 920.0, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                tab(ui, &mut self.tab, Tab::People, Icon::Key, "Acessos");
                tab(ui, &mut self.tab, Tab::Channels, Icon::Hash, "Canais e permissões");
            });
            ui.add_space(10.0);
            hline(ui);
            ui.add_space(14.0);
            match self.tab {
                Tab::People => self.people_tab(ui, core, confirm),
                Tab::Channels => self.channels_tab(ui, core, confirm),
            }
        })
    }

    fn people_tab(&mut self, ui: &mut Ui, core: &Core, confirm: &mut Option<Confirm>) {
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        ui.horizontal(|ui| {
            let r = ui.add(text_field(&mut self.new_person, "Nome da pessoa").char_limit(32).desired_width(280.0));
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let ok = !self.new_person.trim().is_empty();
            if (ui.add_enabled(ok, Btn::primary("Gerar chave").icon(Icon::Key)).clicked() || enter) && ok {
                self.create_key(core, self.new_person.trim().to_string());
                self.new_person.clear();
            }
        });
        let created = self.created.lock().unwrap().clone();
        if let Some((who, token)) = created {
            egui::Frame::NONE.fill(ACCENT.linear_multiply(0.1)).stroke(Stroke::new(1.0, ACCENT)).corner_radius(CornerRadius::same(10)).inner_margin(Margin::same(12)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(format!("Chave de {who}. Ela aparece só agora: copie e entregue para a pessoa.")).size(14.0));
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let mut t = token.clone();
                    ui.add(egui::TextEdit::singleline(&mut t).desired_width(ui.available_width() - 210.0).font(egui::TextStyle::Monospace).margin(Margin::symmetric(10, 8)));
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
        ui.add_space(6.0);
        let list = self.people.lock().unwrap().clone();
        let Some(list) = list else {
            spinner(ui, 22.0);
            return;
        };
        for p in list {
            card(ui, |ui| {
                ui.horizontal(|ui| {
                    avatar(ui, &p.name, 32.0, false);
                    ui.add_space(2.0);
                    let shown = p.display.clone().filter(|d| !d.is_empty()).unwrap_or_else(|| p.name.clone());
                    ui.label(bold(&shown).size(15.0));
                    if shown != p.name {
                        ui.label(small(&p.name));
                    }
                    dot(ui, if p.online { OK } else { Color32::from_gray(85) }).on_hover_text(if p.online { "online" } else { "offline" });
                    if p.admin {
                        tag(ui, if p.fixed { "administrador · fixo no .env" } else { "administrador" }, ACCENT2);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if !p.fixed && ui.add(Btn::danger("Apagar").icon(Icon::Trash).small()).clicked() {
                            let name = p.name.clone();
                            *confirm = Some(Confirm {
                                title: format!("Apagar {}", p.name),
                                text: "As chaves dessa pessoa param na hora e as regras dela nos canais somem. As mensagens ficam.".into(),
                                button: "Apagar".into(),
                                action: Box::new(move |core| core.act("DELETE", format!("/api/admin/people/{}", encode(&name)), None)),
                            });
                        }
                        if ui.add(Btn::secondary("Nova chave").icon(Icon::Plus).small()).on_hover_text("Mais uma chave para a mesma pessoa (outro aparelho)").clicked() {
                            self.create_key(core, p.name.clone());
                        }
                    });
                });
                if !p.admin {
                            ui.horizontal_wrapped(|ui| {
                        ui.add_space(42.0);
                        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                        let help = ["criar canais de texto e voz (e renomear/apagar os que criou)", "mover pessoas entre canais de voz e desconectar da voz", "silenciar a voz e bloquear a tela de outras pessoas", "gerar chave de acesso para pessoas novas"];
                        for ((bit, label), tip) in power::NAMES.iter().zip(help) {
                            let on = power::has(p.powers, *bit);
                            if chip(ui, on, label, tip).clicked() {
                                let powers = if on { p.powers & !bit } else { p.powers | bit };
                                // muda na lista já (o servidor confirma em seguida)
                                if let Some(list) = self.people.lock().unwrap().as_mut() {
                                    if let Some(x) = list.iter_mut().find(|x| x.name == p.name) {
                                        x.powers = powers;
                                    }
                                }
                                core.act("PUT", format!("/api/admin/people/{}/powers", encode(&p.name)), Some(json!({ "powers": powers })));
                            }
                        }
                    });
                }
                for t in &p.tokens {
                    ui.horizontal(|ui| {
                        ui.add_space(42.0);
                        ui.label(RichText::new(format!("••••{}", t.last4)).monospace().color(MUTED));
                        let used = t.last_used.map(when).unwrap_or_else(|| "nunca".into());
                        ui.label(small(format!("criada {} por {} · último uso {used}", when(t.created_at), t.created_by)));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.add(Btn::ghost("Revogar").small()).on_hover_text("A chave para de funcionar na hora").clicked() {
                                core.act("DELETE", format!("/api/admin/tokens/{}", t.id), None);
                                self.reload(core);
                            }
                        });
                    });
                }
            });
        }
    }

    fn channels_tab(&mut self, ui: &mut Ui, core: &Core, confirm: &mut Option<Confirm>) {
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        let channels: Vec<Channel> = core.store.lock().unwrap().channels.clone();
        let people: Vec<String> = core.store.lock().unwrap().people.iter().filter(|p| !p.admin).map(|p| p.name.clone()).collect();
        ui.horizontal(|ui| {
            segmented(ui, &mut self.new_kind, &[("text", "Texto"), ("voice", "Voz")], 150.0);
            let r = ui.add(text_field(&mut self.new_channel, "Nome do canal").char_limit(50).desired_width(260.0));
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let ok = !self.new_channel.trim().is_empty();
            if (ui.add_enabled(ok, Btn::primary("Criar canal").icon(Icon::Plus)).clicked() || enter) && ok {
                core.act("POST", "/api/channels".into(), Some(json!({ "kind": self.new_kind, "name": self.new_channel.trim() })));
                self.new_channel.clear();
            }
        });
        ui.add_space(6.0);
        for (i, c) in channels.iter().enumerate() {
            card(ui, |ui| {
                ui.horizontal(|ui| {
                    icon(ui, if c.kind == ChannelKind::Text { Icon::Hash } else { Icon::Speaker }, 18.0, MUTED);
                    match &mut self.rename {
                        Some((id, name)) if *id == c.id => {
                            let r = ui.add(text_field(name, "Nome do canal").desired_width(220.0));
                            r.request_focus();
                            let save = ui.add(Btn::primary("Salvar").small()).clicked() || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
                            if save {
                                let (id, name) = self.rename.take().unwrap();
                                if !name.trim().is_empty() {
                                    core.act("PATCH", format!("/api/channels/{id}"), Some(json!({ "name": name.trim() })));
                                }
                            } else if ui.input(|i| i.key_pressed(egui::Key::Escape)) || ui.add(Btn::ghost("Cancelar").small()).clicked() {
                                self.rename = None;
                            }
                        }
                        _ => {
                            ui.label(bold(&c.name).size(15.0));
                        }
                    }
                    if c.everyone.is_some_and(|e| !perm::has(e, perm::VIEW)) {
                        tag(ui, "privado", WARN);
                    }
                    let n = c.rules.as_ref().map(|r| r.len()).unwrap_or(0);
                    if n > 0 {
                        tag(ui, &if n == 1 { "1 regra".to_string() } else { format!("{n} regras") }, MUTED);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if ui.add(Btn::danger("Apagar").icon(Icon::Trash).small()).clicked() {
                            let id = c.id;
                            let what = if c.kind == ChannelKind::Text { " As mensagens e os arquivos dele somem do chat (o registro no storagebox fica)." } else { "" };
                            *confirm = Some(Confirm {
                                title: format!("Apagar o canal {}", c.name),
                                text: format!("Tem certeza?{what}"),
                                button: "Apagar canal".into(),
                                action: Box::new(move |core| core.act("DELETE", format!("/api/channels/{id}"), None)),
                            });
                        }
                        let open = self.open_perms == Some(c.id);
                        let b = if open { Btn::primary("Permissões") } else { Btn::secondary("Permissões") };
                        if ui.add(b.icon(Icon::Lock).small()).clicked() {
                            self.open_perms = if open { None } else { Some(c.id) };
                        }
                        if ui.add(Btn::ghost("Renomear").icon(Icon::Edit).small()).clicked() {
                            self.rename = Some((c.id, c.name.clone()));
                        }
                        let mv = |d: isize| {
                            let mut ids: Vec<i64> = channels.iter().map(|c| c.id).collect();
                            let j = i as isize + d;
                            if j >= 0 && (j as usize) < ids.len() {
                                ids.swap(i, j as usize);
                                core.act("POST", "/api/channels/order".into(), Some(json!({ "ids": ids })));
                            }
                        };
                        if ui.add_enabled(i + 1 < channels.len(), IconBtn::new(Icon::Down, "Descer").size(28.0, 16.0)).clicked() {
                            mv(1);
                        }
                        if ui.add_enabled(i > 0, IconBtn::new(Icon::Up, "Subir").size(28.0, 16.0)).clicked() {
                            mv(-1);
                        }
                    });
                });
                if self.open_perms == Some(c.id) {
                    ui.add_space(8.0);
                    self.perm_editor(ui, core, c, &people);
                }
            });
        }
    }

    /// O que vale para todos + regra por pessoa (herda / permite / nega).
    fn perm_editor(&mut self, ui: &mut Ui, core: &Core, c: &Channel, people: &[String]) {
        let everyone = c.everyone.unwrap_or(0);
        let rules = c.rules.clone().unwrap_or_default();
        let bits: Vec<(u32, &str)> = perm::NAMES
            .iter()
            .copied()
            .filter(|(b, _)| match c.kind {
                ChannelKind::Text => ![perm::CONNECT, perm::SPEAK, perm::SCREEN].contains(b),
                ChannelKind::Voice => *b != perm::SEND && *b != perm::ATTACH,
            })
            .collect();
        let mut names: Vec<String> = rules.iter().map(|r| r.person.clone()).collect();
        for (ch, n) in &self.extra {
            if *ch == c.id && !names.contains(n) {
                names.push(n.clone());
            }
        }
        egui::Frame::NONE.fill(BG).stroke(Stroke::new(1.0, LINE)).corner_radius(CornerRadius::same(8)).inner_margin(Margin::same(10)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::ScrollArea::horizontal().id_salt(("perm-rolagem", c.id)).show(ui, |ui| {
                egui::Grid::new(("perm", c.id)).spacing([10.0, 8.0]).min_col_width(38.0).show(ui, |ui| {
                    ui.label("");
                    for (_, label) in &bits {
                        ui.vertical_centered(|ui| ui.label(RichText::new(*label).size(12.0).color(MUTED)));
                    }
                    ui.label("");
                    ui.end_row();
                    ui.label(bold("Todos"));
                    for (bit, label) in &bits {
                        let on = perm::has(everyone, *bit);
                        let tip = format!("{label}: {} para quem não tem regra — clique para trocar", if on { "pode" } else { "não pode" });
                        ui.vertical_centered(|ui| {
                            if tri(ui, if on { 1 } else { 0 }, false, tip).clicked() {
                                let on = !on;
                                let mut next = if on { everyone | bit } else { everyone & !bit };
                                // sem "ver", nada mais vale; marcar qualquer coisa liga o "ver"
                                if *bit == perm::VIEW && !on {
                                    next = 0;
                                }
                                if on && *bit != perm::VIEW {
                                    next |= perm::VIEW;
                                }
                                core.act("PATCH", format!("/api/channels/{}", c.id), Some(json!({ "everyone": next & perm::ALL })));
                            }
                        });
                    }
                    ui.label("");
                    ui.end_row();
                    for person in &names {
                        let r = rules.iter().find(|r| &r.person == person);
                        ui.horizontal(|ui| {
                            avatar(ui, person, 22.0, false);
                            ui.label(person);
                        });
                        for (bit, label) in &bits {
                            let state = match r {
                                Some(r) if perm::has(r.allow, *bit) => 1,
                                Some(r) if perm::has(r.deny, *bit) => 2,
                                _ => 0,
                            };
                            let eff = {
                                let mut p = everyone;
                                if let Some(r) = r {
                                    p = (p & !r.deny) | r.allow;
                                }
                                perm::has(p, perm::VIEW) && perm::has(p, *bit)
                            };
                            let tip = format!(
                                "{label}: {} — clique para trocar",
                                match state {
                                    1 => "permitido".to_string(),
                                    2 => "negado".to_string(),
                                    _ => format!("herda de Todos ({})", if eff { "pode" } else { "não pode" }),
                                }
                            );
                            ui.vertical_centered(|ui| {
                                if tri(ui, state, eff, tip).clicked() {
                                    let (mut allow, mut deny) = r.map(|r| (r.allow, r.deny)).unwrap_or((0, 0));
                                    allow &= !bit;
                                    deny &= !bit;
                                    match state {
                                        0 => allow |= bit,
                                        1 => deny |= bit,
                                        _ => {}
                                    }
                                    core.act("PUT", format!("/api/channels/{}/rules/{}", c.id, encode(person)), Some(json!({ "allow": allow, "deny": deny })));
                                }
                            });
                        }
                        if ui.add(IconBtn::new(Icon::X, "Tirar a regra (volta a herdar de Todos)").size(26.0, 14.0)).clicked() {
                            self.extra.retain(|(ch, n)| !(*ch == c.id && n == person));
                            if r.is_some() {
                                core.act("DELETE", format!("/api/channels/{}/rules/{}", c.id, encode(person)), None);
                            }
                        }
                        ui.end_row();
                    }
                });
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let candidates: Vec<&String> = people.iter().filter(|p| !names.contains(p)).collect();
                if !candidates.is_empty() {
                    egui::ComboBox::from_id_salt(("add", c.id)).selected_text("+ Regra para uma pessoa").width(220.0).show_ui(ui, |ui| {
                        for p in candidates {
                            if ui.selectable_label(false, p.as_str()).clicked() {
                                self.extra.push((c.id, p.clone()));
                            }
                        }
                    });
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(small("Clique para alternar: herda → permite → nega"));
                });
            });
        });
    }
}

fn encode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}
