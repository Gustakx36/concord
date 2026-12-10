//! Canal de voz: quem está, quem fala, telas compartilhadas e as que estou assistindo.

use std::sync::Arc;

use concord_shared::{perm, Channel, VoiceMember};
use egui::{pos2, vec2, Align2, Color32, CornerRadius, FontId, Rect, Sense, Stroke, StrokeKind, Ui, UiBuilder};

use super::chat::topbar;
use super::widgets::*;
use crate::media::decode::VideoSlot;
use crate::media::voice::{Status, VoiceCmd};
use crate::net::Core;

/// Devolve o nome de quem deve ir para tela cheia. `menu` recebe a pessoa clicada.
pub fn show(ui: &mut Ui, core: &Core, channel: &Channel, menu: &mut Option<(String, egui::Pos2)>) -> Option<String> {
    let members: Vec<VoiceMember> = core.store.lock().unwrap().voice.get(&channel.id).cloned().unwrap_or_default();
    let me = core.store.lock().unwrap().me.as_ref().map(|m| m.name.clone()).unwrap_or_default();
    let v = core.voice.ui.lock().unwrap();
    let in_this = v.channel == Some(channel.id) && v.status != Status::Idle;
    let watching = v.watching.clone();
    let speaking = v.speaking.clone();
    let encoder = v.encoder.clone();
    let slots: Vec<(String, Option<Arc<VideoSlot>>)> = watching.iter().map(|u| (u.clone(), v.screens.get(u).cloned())).collect();
    drop(v);
    let can_connect = perm::has(channel.perms, perm::CONNECT);
    let mut full = None;

    let count = match members.len() {
        0 => None,
        1 => Some("1 pessoa".to_string()),
        n => Some(format!("{n} pessoas")),
    };
    let bar = topbar(ui, Icon::Speaker, &channel.name, count);
    super::members_toggle(ui, core, bar);
    super::music::toggle(ui, core, bar);

    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        egui::Frame::NONE.inner_margin(egui::Margin::same(16)).show(ui, |ui| {
            let width = ui.available_width();
            if in_this && !slots.is_empty() {
                let cols = if slots.len() > 1 && width >= 2.0 * 420.0 + 12.0 { 2 } else { 1 };
                let w = (width - 12.0 * (cols - 1) as f32) / cols as f32;
                for chunk in slots.chunks(cols) {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;
                        for (user, slot) in chunk {
                            let member = members.iter().find(|m| &m.name == user);
                            if screen_view(ui, core, user, slot.as_ref(), member, w) {
                                full = Some(user.clone());
                            }
                        }
                    });
                    ui.add_space(12.0);
                }
                ui.add_space(4.0);
            }

            // pessoas
            let gap = 12.0;
            let cols = ((width + gap) / (170.0 + gap)).floor().max(1.0) as usize;
            let tile_w = (width - gap * (cols - 1) as f32) / cols as f32;
            for row in members.chunks(cols) {
                let tall = row.iter().any(|m| m.screen.is_some());
                let h = if tall { 206.0 } else { 150.0 };
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for m in row {
                        let talking = speaking.contains(&m.name) && !m.muted && !m.server_muted;
                        let watched = watching.contains(&m.name);
                        let t = Tile { m, w: tile_w, h, talking, is_me: m.name == me, in_call: in_this, watched, encoder: &encoder };
                        if let Some(pos) = t.show(ui, core) {
                            *menu = Some((m.name.clone(), pos));
                        }
                    }
                });
                ui.add_space(gap);
            }
            if members.is_empty() {
                ui.add_space(24.0);
                ui.vertical_centered(|ui| ui.label(muted("Ninguém na voz ainda.")));
            }
            if !in_this {
                ui.add_space(20.0);
                ui.vertical_centered(|ui| {
                    if can_connect {
                        if ui.add(Btn::primary("Entrar na voz").icon(Icon::Speaker).big()).clicked() {
                            core.voice.send(VoiceCmd::Join(channel.id));
                        }
                        if !perm::has(channel.perms, perm::SPEAK) {
                            ui.add_space(6.0);
                            ui.label(small("Você entra só para ouvir."));
                        }
                    } else {
                        ui.horizontal(|ui| {
                            icon(ui, Icon::Lock, 16.0, FAINT);
                            ui.label(muted("Você não tem permissão para entrar neste canal."));
                        });
                    }
                });
            }
        });
    });
    full
}

/// Bloco de uma pessoa (como o `.tile` da web).
struct Tile<'a> {
    m: &'a VoiceMember,
    w: f32,
    h: f32,
    talking: bool,
    is_me: bool,
    in_call: bool,
    watched: bool,
    encoder: &'a str,
}

impl Tile<'_> {
    /// Devolve onde abrir o menu da pessoa, se clicaram no bloco.
    fn show(&self, ui: &mut Ui, core: &Core) -> Option<egui::Pos2> {
        let (m, w, h) = (self.m, self.w, self.h);
        let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
        let hot = resp.hovered();
        let p = ui.painter().clone();
        p.rect_filled(rect, CornerRadius::same(14), PANEL);
        let (sw, sc) = if self.talking { (2.0, OK) } else if hot { (1.0, LINE2) } else { (1.0, LINE) };
        p.rect_stroke(rect, CornerRadius::same(14), Stroke::new(sw, sc), StrokeKind::Inside);
        paint_avatar(&p, pos2(rect.center().x, rect.top() + 52.0), &m.name, 64.0, self.talking, PANEL);

        // nome e ícones de estado, centralizados juntos
        let mut status: Vec<(Icon, Color32)> = vec![];
        if m.server_muted || !m.can_speak {
            status.push((Icon::MicOff, DANGER));
        } else if m.muted {
            status.push((Icon::MicOff, MUTED));
        }
        if crate::music::is_bot(&m.name) {
            // o bot não ouve ninguém (som desligado de propósito): mostra a nota
            status.push((Icon::Music, if self.talking { OK } else { MUTED }));
        } else if m.deafened {
            status.push((Icon::HeadOff, MUTED));
        }
        if m.screen_blocked {
            status.push((Icon::ScreenOff, DANGER));
        }
        let icons_w = status.len() as f32 * 20.0;
        let name = elided(ui, &super::faces::shown(&m.name), bold_font(15.0), TEXT, w - 24.0 - icons_w);
        let total = name.size().x + icons_w;
        let y = rect.top() + 104.0;
        let mut x = rect.center().x - total / 2.0;
        let name_w = name.size().x;
        p.galley(pos2(x, y - name.size().y / 2.0), name, TEXT);
        x += name_w + 4.0;
        for (i, c) in status {
            super::icons::paint(&p, Rect::from_center_size(pos2(x + 8.0, y), vec2(16.0, 16.0)), i, c);
            x += 20.0;
        }

        if crate::music::is_bot(&m.name) {
            let playing = crate::music::Music::get(core).ui().state.as_ref().and_then(|s| s.current.as_ref().map(|c| (c.track.label(), c.paused)));
            if let Some((label, paused)) = playing {
                let g = elided(ui, &label, FontId::proportional(12.5), MUTED, w - 44.0);
                let total = g.size().x + 18.0;
                let lx = rect.center().x - total / 2.0;
                super::icons::paint(&p, Rect::from_center_size(pos2(lx + 6.0, y + 24.0), vec2(13.0, 13.0)), if paused { Icon::Pause } else { Icon::Music }, if paused { MUTED } else { OK });
                p.galley(pos2(lx + 18.0, y + 24.0 - g.size().y / 2.0), g, MUTED);
            }
        }
        if let Some(s) = &m.screen {
            let quality = crate::media::quality::label(&s.quality);
            let info = format!("{quality}{}", if s.audio { " · com som" } else { "" });
            let g = p.layout_no_wrap("AO VIVO".into(), bold_font(10.0), Color32::WHITE);
            let iw = p.layout_no_wrap(info.clone(), FontId::proportional(12.5), MUTED).size().x;
            let total = g.size().x + 10.0 + 8.0 + iw;
            let lx = rect.center().x - total / 2.0;
            let tr = Rect::from_min_size(pos2(lx, y + 18.0), vec2(g.size().x + 10.0, 17.0));
            p.rect_filled(tr, CornerRadius::same(4), live_color(ui.ctx()));
            p.galley(pos2(tr.left() + 5.0, tr.center().y - g.size().y / 2.0), g, Color32::WHITE);
            p.text(pos2(tr.right() + 8.0, tr.center().y), Align2::LEFT_CENTER, info, FontId::proportional(12.5), MUTED);
            let br = Rect::from_center_size(pos2(rect.center().x, rect.bottom() - 30.0), vec2((w - 28.0).min(180.0), 32.0));
            if self.is_me {
                // ver a própria tela como os outros veem (decodificada aqui, sem passar pelo servidor)
                let b = if self.watched { Btn::secondary("Parar de ver").icon(Icon::EyeOff).small() } else { Btn::secondary("Ver minha tela").icon(Icon::Eye).small() };
                let tip = if self.encoder.is_empty() { "Você está transmitindo".to_string() } else { format!("Transmitindo · {}", self.encoder) };
                if ui.place(br, b.width(br.width())).on_hover_text(tip).clicked() {
                    core.voice.send(if self.watched { VoiceCmd::Unwatch(m.name.clone()) } else { VoiceCmd::Watch(m.name.clone()) });
                }
            } else if self.in_call {
                let b = if self.watched { Btn::secondary("Parar de assistir").icon(Icon::EyeOff).small() } else { Btn::primary("Assistir").icon(Icon::Eye).small() };
                if ui.place(br, b.width(br.width())).clicked() {
                    core.voice.send(if self.watched { VoiceCmd::Unwatch(m.name.clone()) } else { VoiceCmd::Watch(m.name.clone()) });
                }
            }
        }
        (resp.clicked() || resp.secondary_clicked()).then(|| ui.ctx().pointer_latest_pos().unwrap_or(rect.center()))
    }
}

/// Uma tela assistida. Devolve true se pediram tela cheia.
fn screen_view(ui: &mut Ui, core: &Core, user: &str, slot: Option<&Arc<VideoSlot>>, member: Option<&VoiceMember>, width: f32) -> bool {
    let mut full = false;
    let height = (width * 9.0 / 16.0).round();
    let (rect, resp) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    let info = slot.and_then(|s| s.info());
    if let Some(s) = slot {
        // a tela está à vista: o primeiro quadro que chegar já redesenha
        s.mark_shown();
    }
    ui.painter().rect_filled(rect, CornerRadius::same(12), Color32::BLACK);
    match (slot, info) {
        (Some(slot), Some(([w, h], _))) if w > 0 => {
            let r = fit_rect(rect, w, h);
            // o vídeo encosta nas bordas do bloco: mesmos cantos arredondados
            let touches = (r.width() - rect.width()).abs() < 1.0 && (r.height() - rect.height()).abs() < 1.0;
            super::video::show(ui, slot, r, if touches { 12.0 } else { 0.0 });
        }
        _ => {
            spinner(&mut ui.new_child(UiBuilder::new().max_rect(Rect::from_center_size(rect.center() - vec2(0.0, 14.0), vec2(26.0, 26.0)))), 24.0);
            let c = MUTED.gamma_multiply(0.55 + 0.45 * pulse(ui.ctx(), 4.0));
            ui.painter().text(rect.center() + vec2(0.0, 18.0), Align2::CENTER_CENTER, format!("Conectando à tela de {}…", super::faces::shown(user)), FontId::proportional(14.0), c);
        }
    }
    if resp.double_clicked() {
        full = true;
    }
    if ui.rect_contains_pointer(rect) {
        if overlay(ui, core, user, info, member, rect, true) {
            full = true;
        }
    } else {
        // sem o mouse em cima: só o nome, discreto, no canto
        let g = ui.painter().layout_no_wrap(super::faces::shown(user), bold_font(13.0), Color32::WHITE);
        let tag = Rect::from_min_size(rect.left_bottom() + vec2(10.0, -34.0), vec2(g.size().x + 16.0, 24.0));
        ui.painter().rect_filled(tag, CornerRadius::same(6), Color32::from_black_alpha(150));
        ui.painter().galley(pos2(tag.left() + 8.0, tag.center().y - g.size().y / 2.0), g, Color32::WHITE);
    }
    full
}

/// Barra de baixo da tela (no hover): AO VIVO, nome, resolução, volume, tela cheia, fechar.
/// Devolve true se pediram tela cheia (ou, em tela cheia, se pediram para sair).
fn overlay(ui: &mut Ui, core: &Core, user: &str, info: Option<([usize; 2], f32)>, member: Option<&VoiceMember>, rect: Rect, windowed: bool) -> bool {
    let mut clicked = false;
    let bar = Rect::from_min_max(pos2(rect.left(), rect.bottom() - 64.0), rect.max);
    // degradê de transparente para preto (como o .screen-bar da web)
    let mut mesh = egui::Mesh::default();
    let (top, bottom) = (Color32::TRANSPARENT, Color32::from_black_alpha(200));
    mesh.colored_vertex(bar.left_top(), top);
    mesh.colored_vertex(bar.right_top(), top);
    mesh.colored_vertex(bar.right_bottom(), bottom);
    mesh.colored_vertex(bar.left_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    ui.painter().add(egui::Shape::mesh(mesh));
    let inner = Rect::from_min_max(pos2(bar.left() + 14.0, bar.bottom() - 44.0), pos2(bar.right() - 10.0, bar.bottom() - 8.0));
    // por cima do vídeo, sem ocupar espaço no layout
    ui.new_child(UiBuilder::new().max_rect(inner).layout(egui::Layout::left_to_right(egui::Align::Center))).scope(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        live_tag(ui);
        ui.label(bold(super::faces::shown(user)).color(Color32::WHITE));
        if let Some(([w, h], fps)) = info {
            ui.label(small(format!("{w}×{h} · {fps:.0} fps")).color(Color32::from_gray(190)));
        }
        if !windowed {
            ui.label(small("Esc para sair").color(Color32::from_gray(150)));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if windowed {
                if ui.add(IconBtn::new(Icon::X, "Parar de assistir")).clicked() {
                    core.voice.send(VoiceCmd::Unwatch(user.to_string()));
                }
                if ui.add(IconBtn::new(Icon::Full, "Tela cheia (duplo clique)")).clicked() {
                    clicked = true;
                }
            } else if ui.add(Btn::secondary("Sair da tela cheia").icon(Icon::X).small()).clicked() {
                clicked = true;
            }
            if member.and_then(|m| m.screen.as_ref()).is_some_and(|s| s.audio) {
                ui.add_space(6.0);
                screen_volume(ui, core, user);
            }
        });
    });
    clicked
}

/// Volume do som da tela (só para mim): ícone que liga/desliga, slider e o valor.
fn screen_volume(ui: &mut Ui, core: &Core, user: &str) {
    let mut v = core.prefs.lock().unwrap().screen_volume.get(user).copied().unwrap_or(1.0) * 100.0;
    let before = v;
    // direita para a esquerda: valor, slider, ícone
    ui.label(small(format!("{v:.0}%")).color(Color32::from_gray(200)));
    volume_slider(ui, &mut v, 110.0).on_hover_text("Som da tela (só para mim)");
    let (i, tip) = if v > 0.0 { (Icon::Volume, "Silenciar o som da tela") } else { (Icon::VolumeOff, "Ligar o som da tela") };
    if ui.add(IconBtn::new(i, tip)).clicked() {
        v = if v > 0.0 { 0.0 } else { 100.0 };
    }
    if (v - before).abs() > f32::EPSILON {
        let u = user.to_string();
        core.update_prefs(
            move |p| {
                p.screen_volume.insert(u, v / 100.0);
            },
            false,
        );
    }
}

/// Tela cheia de uma tela assistida. Devolve true quando a pessoa sai (Esc, duplo clique).
pub fn fullscreen(ui: &mut Ui, core: &Core, user: &str) -> bool {
    let mut exit = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    let (slot, watching) = {
        let v = core.voice.ui.lock().unwrap();
        (v.screens.get(user).cloned(), v.watching.iter().any(|u| u == user))
    };
    if !watching {
        return true;
    }
    let member = {
        let s = core.store.lock().unwrap();
        s.voice.values().flatten().find(|m| m.name == user).cloned()
    };
    let info = slot.as_ref().and_then(|s| s.info());
    if let Some(s) = &slot {
        s.mark_shown();
    }
    egui::CentralPanel::default().frame(egui::Frame::NONE.fill(Color32::BLACK)).show(ui, |ui| {
        let rect = ui.max_rect();
        let resp = ui.allocate_rect(rect, Sense::click());
        if let (Some(slot), Some(([w, h], _))) = (&slot, info) {
            if w > 0 {
                super::video::show(ui, slot, fit_rect(rect, w, h), 0.0);
            }
        }
        if resp.double_clicked() {
            exit = true;
        }
        // a barra aparece com o mouse se mexendo e some sozinha depois de 2,5 s parado
        let idle = ui.input(|i| i.pointer.time_since_last_movement());
        if ui.rect_contains_pointer(rect) && idle < 2.5 {
            if overlay(ui, core, user, info, member.as_ref(), rect, false) {
                exit = true;
            }
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
        } else {
            ui.ctx().set_cursor_icon(egui::CursorIcon::None);
        }
    });
    exit
}
