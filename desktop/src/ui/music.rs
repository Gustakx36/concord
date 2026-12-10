//! Painel de música (Escutify), à direita, aberto pelo botão ♪ ao lado do de pessoas: o que
//! toca, a fila (arrastar muda a ordem), a busca e, para o admin, os acessos.

use concord_shared::Person;
use egui::{pos2, vec2, Align2, Color32, CornerRadius, FontId, Margin, Rect, RichText, Sense, Stroke, StrokeKind, Ui};

use super::widgets::*;
use crate::music::{Music, State, Track};
use crate::net::Core;

/// Largura do painel.
pub const WIDTH: f32 = 340.0;

#[derive(Default)]
pub struct Panel {
    input: String,
    /// música da fila sendo arrastada
    drag: Option<i64>,
    /// aba de acessos aberta (admin)
    pub(crate) roles: bool,
}

/// Botão ♪ da barra do canal (à esquerda do de pessoas). Bolinha verde: tem música tocando.
pub fn toggle(ui: &mut Ui, core: &Core, bar: Rect) {
    let on = core.prefs.lock().unwrap().music;
    let playing = Music::get(core).ui().state.as_ref().is_some_and(|s| s.current.is_some());
    let r = Rect::from_center_size(pos2(bar.right() - 70.0, bar.center().y), vec2(34.0, 34.0));
    let tip = if on { "Fechar a música" } else { "Música (Escutify)" };
    let resp = ui.place(r, IconBtn::new(Icon::Music, tip).size(34.0, 19.0));
    if on {
        let p = ui.painter();
        p.rect_filled(r, CornerRadius::same(7), PANEL2);
        super::icons::paint(p, Rect::from_center_size(r.center(), vec2(19.0, 19.0)), Icon::Music, ACCENT2);
    }
    if playing {
        let c = r.right_top() + vec2(-8.0, 8.0);
        ui.painter().circle_filled(c, 4.5, BG);
        ui.painter().circle_filled(c, 3.0, OK);
    }
    if resp.clicked() {
        core.update_prefs(move |p| p.music = !on, false);
    }
}

fn time(ms: u64) -> String {
    let s = ms / 1000;
    format!("{}:{:02}", s / 60, s % 60)
}

/// Capa quadrada (ou a nota, enquanto carrega / sem capa).
fn cover(ui: &Ui, core: &Core, images: &Images, url: Option<&str>, rect: Rect, radius: u8) {
    let p = ui.painter();
    match url.and_then(|u| images.get(core, u)) {
        Some((tex, _)) => {
            p.add(egui::epaint::RectShape::filled(rect, CornerRadius::same(radius), Color32::WHITE).with_texture(tex, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0))));
        }
        None => {
            p.rect_filled(rect, CornerRadius::same(radius), PANEL2);
            super::icons::paint(p, Rect::from_center_size(rect.center(), rect.size() * 0.42), Icon::Music, FAINT);
        }
    }
}

/// Linha de uma música: capa, título, artista (e quem pediu) e a duração. Devolve a resposta
/// da linha inteira e o retângulo dela.
fn track_row(ui: &mut Ui, core: &Core, images: &Images, t: &Track, by: Option<&str>, sense: Sense, right_space: f32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 48.0), sense);
    let hot = resp.hovered() || resp.dragged();
    if hot {
        ui.painter().rect_filled(rect, CornerRadius::same(8), PANEL);
    }
    let c = Rect::from_min_size(pos2(rect.left() + 8.0, rect.center().y - 18.0), vec2(36.0, 36.0));
    cover(ui, core, images, t.image_small.as_deref().or(t.image.as_deref()), c, 6);
    let left = c.right() + 10.0;
    let dur = t.duration_ms.map(time).unwrap_or_default();
    let dur_w: f32 = if dur.is_empty() || hot { 0.0 } else { 38.0 };
    let width = rect.right() - left - 8.0 - dur_w.max(if hot { right_space } else { 0.0 });
    let title = elided(ui, &t.title, bold_font(13.5), TEXT, width);
    let sub = match by {
        Some(b) => format!("{} · {}", t.artist(), super::faces::shown(b)),
        None => t.artist().to_string(),
    };
    let sub = elided(ui, sub.trim_start_matches(" · "), FontId::proportional(12.5), MUTED, width);
    let p = ui.painter();
    p.galley(pos2(left, rect.center().y - 17.0), title, TEXT);
    p.galley(pos2(left, rect.center().y + 1.0), sub, MUTED);
    if !hot && !dur.is_empty() {
        p.text(pos2(rect.right() - 10.0, rect.center().y), Align2::RIGHT_CENTER, dur, FontId::proportional(12.5), FAINT);
    }
    resp
}

impl Panel {
    pub fn show(&mut self, ui: &mut Ui, core: &Core, images: &Images) {
        let music = Music::get(core);
        let position = music.position_ms();
        let (state, problem, setting_up) = {
            let m = music.ui();
            (m.state.clone(), m.problem.clone(), m.setting_up)
        };

        // cabeçalho, na altura da barra do canal
        let (head, _) = ui.allocate_exact_size(vec2(ui.available_width(), TOPBAR), Sense::hover());
        let p = ui.painter();
        super::icons::paint(p, Rect::from_center_size(pos2(head.left() + 26.0, head.center().y), vec2(19.0, 19.0)), Icon::Music, ACCENT2);
        p.text(pos2(head.left() + 44.0, head.center().y), Align2::LEFT_CENTER, "Escutify", bold_font(15.0), TEXT);
        p.rect_filled(Rect::from_min_max(pos2(head.left(), head.bottom() - 1.0), head.max), CornerRadius::ZERO, LINE);
        let close = Rect::from_center_size(pos2(head.right() - 26.0, head.center().y), vec2(30.0, 30.0));
        if ui.place(close, IconBtn::new(Icon::X, "Fechar").size(30.0, 16.0)).clicked() {
            core.update_prefs(|p| p.music = false, false);
        }
        if state.as_ref().is_some_and(|s| s.is_admin()) {
            let r = Rect::from_center_size(pos2(head.right() - 60.0, head.center().y), vec2(30.0, 30.0));
            let tip = if self.roles { "Voltar para a música" } else { "Acessos (quem escolhe as músicas)" };
            let b = ui.place(r, IconBtn::new(if self.roles { Icon::Music } else { Icon::Shield }, tip).size(30.0, 16.0));
            if b.clicked() {
                self.roles = !self.roles;
                if self.roles {
                    music.load_roles();
                }
            }
        } else {
            self.roles = false;
        }

        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            egui::Frame::NONE.inner_margin(Margin::symmetric(12, 12)).show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 2.0);
                let Some(st) = state else {
                    ui.add_space(30.0);
                    ui.vertical_centered(|ui| match problem {
                        Some(e) => {
                            icon(ui, Icon::VolumeOff, 28.0, FAINT);
                            ui.add_space(6.0);
                            ui.label(muted(e));
                        }
                        None => spinner(ui, 22.0),
                    });
                    return;
                };
                if let Some(e) = &problem {
                    ui.horizontal(|ui| {
                        icon(ui, Icon::Refresh, 14.0, WARN);
                        ui.label(RichText::new(e).size(12.5).color(WARN));
                    });
                    ui.add_space(6.0);
                }
                if st.bot.is_none() {
                    self.no_bot(ui, &music, &st, setting_up);
                    return;
                }
                if self.roles {
                    self.roles_view(ui, core, &music, &st);
                    return;
                }
                self.now_playing(ui, core, images, &music, &st, position);
                ui.add_space(14.0);
                self.search(ui, core, images, &music, &st);
                ui.add_space(10.0);
                self.queue(ui, core, images, &music, &st);
            });
        });
    }

    fn no_bot(&mut self, ui: &mut Ui, music: &Music, st: &State, setting_up: bool) {
        ui.add_space(24.0);
        ui.vertical_centered(|ui| {
            icon(ui, Icon::Music, 30.0, FAINT);
            ui.add_space(8.0);
            ui.label(bold("O bot ainda não existe").size(15.0));
            ui.add_space(4.0);
            if st.me.concord_admin {
                ui.label(small("Cria o login \"Escutify\" no Concord."));
                ui.add_space(12.0);
                if setting_up {
                    spinner(ui, 22.0);
                } else if ui.add(Btn::primary("Criar o bot").icon(Icon::Plus)).clicked() {
                    music.setup_bot();
                }
            } else {
                ui.label(small("Peça ao admin do Concord para criar."));
            }
        });
    }

    fn now_playing(&mut self, ui: &mut Ui, core: &Core, images: &Images, music: &Music, st: &State, position: u64) {
        let my_channel = music.my_voice_channel();
        let channel_name = st.channel.and_then(|id| core.store.lock().unwrap().channel(id).map(|c| c.name.clone()));
        let Some(cur) = &st.current else {
            ui.add_space(14.0);
            ui.vertical_centered(|ui| {
                icon(ui, Icon::Music, 30.0, FAINT);
                ui.add_space(6.0);
                ui.label(muted("Nada tocando"));
                if st.can_dj() {
                    ui.label(small(if my_channel.is_some() { "Busque uma música para começar." } else { "Entre num canal de voz para tocar." }));
                }
                if let (Some(name), true) = (&channel_name, st.is_admin()) {
                    ui.add_space(10.0);
                    if ui.add(Btn::danger(&format!("Tirar o bot de {name}")).icon(Icon::Hangup).small()).clicked() {
                        music.stop();
                    }
                }
            });
            return;
        };
        // onde está tocando e quem transmite
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            icon(ui, Icon::Speaker, 14.0, if st.host.is_some() { OK } else { WARN });
            let text = match (&channel_name, &st.host) {
                (Some(n), Some(_)) => format!("Tocando em {n}"),
                (Some(n), None) => format!("{n} · esperando alguém com o app na call"),
                (None, _) => "Parado".to_string(),
            };
            let r = ui.label(RichText::new(text).size(12.5).color(MUTED));
            if let Some(h) = &st.host {
                r.on_hover_text(format!("Transmitido pelo app de {}", super::faces::shown(&h.name)));
            }
        });
        ui.add_space(8.0);
        egui::Frame::NONE.fill(BG3).stroke(Stroke::new(1.0, LINE)).corner_radius(CornerRadius::same(12)).inner_margin(Margin::same(12)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                let (r, _) = ui.allocate_exact_size(vec2(68.0, 68.0), Sense::hover());
                cover(ui, core, images, cur.track.image.as_deref().or(cur.track.image_small.as_deref()), r, 8);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.add_space(4.0);
                    let w = ui.available_width();
                    let g = elided(ui, &cur.track.title, bold_font(15.0), TEXT, w);
                    ui.label(g);
                    let g = elided(ui, cur.track.artist(), FontId::proportional(13.0), MUTED, w);
                    ui.label(g);
                    ui.label(RichText::new(format!("pedido por {}", super::faces::shown(&cur.by))).size(11.5).color(FAINT));
                });
            });
            ui.add_space(10.0);
            // progresso
            let dur = cur.track.duration_ms.unwrap_or(0);
            let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 4.0), Sense::hover());
            let p = ui.painter();
            p.rect_filled(bar, CornerRadius::same(2), LINE);
            if dur > 0 {
                let t = (position as f32 / dur as f32).clamp(0.0, 1.0);
                p.rect_filled(Rect::from_min_max(bar.min, pos2(bar.left() + bar.width() * t, bar.bottom())), CornerRadius::same(2), if cur.paused { MUTED } else { ACCENT });
            }
            ui.horizontal(|ui| {
                ui.label(RichText::new(time(position)).size(11.5).color(FAINT));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if dur > 0 {
                        ui.label(RichText::new(time(dur)).size(11.5).color(FAINT));
                    }
                });
            });
            if !cur.paused && st.host.is_some() {
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
            }
            // controles
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.add_enabled_ui(st.can_dj(), |ui| {
                    let (r, resp) = ui.allocate_exact_size(vec2(40.0, 40.0), Sense::click());
                    let hot = resp.hovered() && st.can_dj();
                    let p = ui.painter();
                    let fill = if !st.can_dj() { PANEL2 } else if hot { ACCENT2 } else { ACCENT };
                    p.circle_filled(r.center(), 20.0, fill);
                    let c = r.center();
                    if cur.paused {
                        let pts = vec![c + vec2(-5.0, -8.0), c + vec2(9.0, 0.0), c + vec2(-5.0, 8.0)];
                        p.add(egui::Shape::convex_polygon(pts, Color32::WHITE, Stroke::NONE));
                    } else {
                        p.rect_filled(Rect::from_center_size(c + vec2(-4.5, 0.0), vec2(4.0, 15.0)), CornerRadius::same(1), Color32::WHITE);
                        p.rect_filled(Rect::from_center_size(c + vec2(4.5, 0.0), vec2(4.0, 15.0)), CornerRadius::same(1), Color32::WHITE);
                    }
                    let tip = if !st.can_dj() { "Só DJs controlam a música" } else if cur.paused { "Continuar" } else { "Pausar" };
                    if resp.on_hover_text(tip).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() && st.can_dj() {
                        music.control(if cur.paused { "resume" } else { "pause" });
                    }
                    if ui.add(IconBtn::new(Icon::Next, "Pular").size(36.0, 18.0)).clicked() {
                        music.control("skip");
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if st.is_admin() {
                        if ui.add(IconBtn::new(Icon::Hangup, "Tirar o bot da call (a fila zera)").tone(Tone::Danger).size(36.0, 18.0)).clicked() {
                            music.stop();
                        }
                        if let (Some(mine), Some(ch)) = (my_channel, st.channel) {
                            if mine != ch && ui.add(Btn::secondary("Trazer para cá").small()).on_hover_text("Leva o bot para o seu canal de voz").clicked() {
                                music.bring_here();
                            }
                        }
                    }
                });
            });
        });
    }

    fn search(&mut self, ui: &mut Ui, core: &Core, images: &Images, music: &Music, st: &State) {
        if !st.can_dj() {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                icon(ui, Icon::Lock, 14.0, FAINT);
                ui.label(small("Só DJs escolhem as músicas."));
            });
            return;
        }
        let (searched, results, loading, error) = {
            let m = music.ui();
            (m.search.q.clone(), m.search.results.clone(), m.search.loading, m.search.error.clone())
        };
        let w = ui.available_width();
        let edit = ui.add(text_field(&mut self.input, "Buscar música ou colar link do YouTube").desired_width(w - if searched.is_empty() { 0.0 } else { 40.0 }));
        if !searched.is_empty() {
            let r = Rect::from_center_size(pos2(edit.rect.right() + 22.0, edit.rect.center().y), vec2(32.0, 32.0));
            if ui.place(r, IconBtn::new(Icon::X, "Fechar a busca").size(32.0, 15.0)).clicked() {
                self.input.clear();
                music.clear_search();
            }
        }
        if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            music.search(self.input.clone());
        }
        if searched.is_empty() {
            return;
        }
        ui.add_space(8.0);
        if loading {
            ui.horizontal(|ui| {
                spinner(ui, 16.0);
                ui.label(small("Buscando…"));
            });
            return;
        }
        if let Some(e) = error {
            ui.label(RichText::new(e).size(12.5).color(DANGER));
            return;
        }
        if results.is_empty() {
            ui.label(small("Nada encontrado."));
            return;
        }
        for t in &results {
            let resp = track_row(ui, core, images, t, None, Sense::click(), 36.0);
            if resp.hovered() {
                let r = Rect::from_center_size(pos2(resp.rect.right() - 22.0, resp.rect.center().y), vec2(30.0, 30.0));
                let p = ui.painter();
                p.circle_filled(r.center(), 14.0, ACCENT);
                super::icons::paint(p, r.shrink(8.0), Icon::Plus, Color32::WHITE);
            }
            let tip = if st.channel.is_none() && music.my_voice_channel().is_none() { "Entre num canal de voz para tocar" } else { "Pôr na fila" };
            if resp.on_hover_text(tip).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                music.add(t);
            }
        }
        ui.add_space(4.0);
        hline(ui);
    }

    fn queue(&mut self, ui: &mut Ui, core: &Core, images: &Images, music: &Music, st: &State) {
        if st.queue.is_empty() {
            return;
        }
        section_title(ui, &format!("A seguir — {}", st.queue.len()));
        ui.add_space(4.0);
        let dj = st.can_dj();
        let mut rows: Vec<(i64, Rect)> = vec![];
        let mut remove = None;
        for e in &st.queue {
            let dragging = self.drag == Some(e.entry);
            let sense = if dj { Sense::click_and_drag() } else { Sense::hover() };
            let resp = track_row(ui, core, images, &e.track, Some(&e.by), sense, if dj { 36.0 } else { 0.0 });
            if dragging {
                ui.painter().rect_stroke(resp.rect, CornerRadius::same(8), Stroke::new(1.0, ACCENT), StrokeKind::Inside);
            }
            if dj && resp.hovered() && self.drag.is_none() {
                // pegador à esquerda da capa e o X para tirar
                let x = Rect::from_center_size(pos2(resp.rect.right() - 22.0, resp.rect.center().y), vec2(28.0, 28.0));
                if ui.place(x, IconBtn::new(Icon::X, "Tirar da fila").size(28.0, 14.0)).clicked() {
                    remove = Some(e.entry);
                }
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
            }
            if dj && resp.drag_started() {
                self.drag = Some(e.entry);
            }
            rows.push((e.entry, resp.rect));
        }
        if let Some(entry) = remove {
            music.remove(entry);
        }
        // arrastando: linha roxa onde a música vai entrar
        if let Some(entry) = self.drag {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            let pointer = ui.ctx().pointer_latest_pos();
            let others: Vec<&(i64, Rect)> = rows.iter().filter(|(e, _)| *e != entry).collect();
            let index = pointer.map(|p| others.iter().filter(|(_, r)| r.center().y < p.y).count()).unwrap_or(0);
            if let (Some(first), Some(last)) = (rows.first(), rows.last()) {
                let y = match others.get(index) {
                    Some((_, r)) => r.top() - 1.0,
                    None if others.is_empty() => first.1.top(),
                    None => last.1.bottom() + 1.0,
                };
                let p = ui.painter();
                p.line_segment([pos2(first.1.left() + 4.0, y), pos2(first.1.right() - 4.0, y)], Stroke::new(2.0, ACCENT));
                p.circle_filled(pos2(first.1.left() + 4.0, y), 3.5, ACCENT);
            }
            if ui.input(|i| i.pointer.any_released()) {
                let from = st.queue.iter().position(|e| e.entry == entry);
                if from.is_some_and(|f| f != index) {
                    music.move_entry(entry, index);
                }
                self.drag = None;
            }
        }
        if dj && st.queue.len() > 1 {
            ui.add_space(4.0);
            ui.label(RichText::new("Arraste para mudar a ordem").size(11.5).color(FAINT));
        }
    }

    fn roles_view(&mut self, ui: &mut Ui, core: &Core, music: &Music, st: &State) {
        section_title(ui, "Quem escolhe as músicas");
        ui.add_space(8.0);
        let roles = music.ui().roles.clone();
        let Some(roles) = roles else {
            spinner(ui, 18.0);
            return;
        };
        let bot = st.bot.as_ref().map(|b| b.name.clone()).unwrap_or_default();
        let mut people: Vec<Person> = core.store.lock().unwrap().people.iter().filter(|p| p.name != bot).cloned().collect();
        people.sort_by_key(|p| p.shown().to_lowercase());
        let options_full: &[(&str, &str)] = &[("listener", "Ouvinte"), ("dj", "DJ"), ("admin", "Admin")];
        let options_dj: &[(&str, &str)] = &[("listener", "Ouvinte"), ("dj", "DJ")];
        for person in people {
            let role = roles.iter().find(|r| r.name == person.name).map(|r| r.role.clone()).unwrap_or_else(|| "listener".into());
            // cada linha com o próprio id: os seletores não se confundem
            ui.push_id(&person.name, |ui| ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.set_min_height(40.0);
                avatar(ui, &person.name, 28.0, false);
                let g = elided(ui, person.shown(), FontId::proportional(13.5), TEXT, 110.0);
                ui.label(g);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if person.admin {
                        tag(ui, "admin do Concord", ACCENT2);
                        return;
                    }
                    if person.name == st.me.name && !st.me.concord_admin {
                        tag(ui, if role == "admin" { "admin" } else { "DJ" }, MUTED);
                        return;
                    }
                    let mut value = role.clone();
                    let (options, width) = if st.me.concord_admin { (options_full, 168.0) } else if role == "admin" { (options_full, 168.0) } else { (options_dj, 116.0) };
                    let enabled = st.me.concord_admin || role != "admin";
                    ui.add_enabled_ui(enabled, |ui| {
                        if segmented(ui, &mut value, options, width) && value != role {
                            let r: &'static str = match value.as_str() {
                                "dj" => "dj",
                                "admin" => "admin",
                                _ => "listener",
                            };
                            music.set_role(&person.name, r);
                        }
                    });
                });
            }));
        }
    }
}
