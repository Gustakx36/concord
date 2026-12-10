//! Interface nativa (egui), no mesmo visual da web, desenhada pela GPU, sem navegador.
//! Sem nada mudando na tela, não redesenha (CPU ~0).

mod admin;
mod chat;
pub mod icons;
mod invites;
mod music;
mod room;
mod settings;
pub mod video;
pub mod widgets;
pub mod faces;

use std::time::{Duration, Instant};

use concord_shared::{perm, power, Activity, ChannelKind, Person, VoiceMember};
use egui::{pos2, vec2, Align2, Color32, CornerRadius, FontId, Id, Margin, Rect, RichText, Sense, Stroke, StrokeKind, Ui};

use crate::media::screen;
use crate::media::voice::{Status, VoiceCmd};
use crate::net::{Core, Phase};
use widgets::*;

/// 720p | 1080p (os valores são os nomes que o servidor conhece)
pub const QUALITY_OPTIONS: &[(&str, &str)] = &[("720p30", "720p"), ("1080p30", "1080p")];

/// Pedido de confirmação (apagar mensagem, pessoa, canal): a janela aparece por cima de tudo.
pub struct Confirm {
    pub title: String,
    pub text: String,
    pub button: String,
    pub action: Box<dyn FnOnce(&Core)>,
}

struct MemberMenu {
    name: String,
    channel: i64,
    pos: egui::Pos2,
}

/// Pessoa sendo arrastada de um canal de voz para outro.
#[derive(Clone)]
struct MoveDrag {
    name: String,
    from: i64,
}

pub struct App {
    core: Core,
    images: Images,
    key_input: String,
    settings: Option<settings::Settings>,
    admin: Option<admin::Admin>,
    chat: chat::ChatState,
    member_menu: Option<MemberMenu>,
    picker: Option<Picker>,
    fullscreen: Option<String>,
    confirm: Option<Confirm>,
    title: String,
    started: Instant,
    invites: Option<invites::Invites>,
    /// cartão de perfil aberto: de quem e onde
    profile: Option<(String, egui::Pos2)>,
    /// criar canal: (tipo, nome)
    new_channel: Option<(String, String)>,
    /// renomear canal: (canal, nome)
    rename: Option<(i64, String)>,
    music: music::Panel,
}

struct Picker {
    sources: Vec<screen::SourceInfo>,
    selected: usize,
}

impl App {
    pub fn new(core: Core, after_update: bool) -> App {
        if after_update {
            core.toast(format!("Concord atualizado para a versão {}", env!("CARGO_PKG_VERSION")), false);
        }
        // a música (Escutify) acompanha o estado desde já: o app pode ter que transmitir o bot
        crate::music::Music::get(&core);
        App {
            core,
            images: Images::default(),
            key_input: String::new(),
            settings: None,
            admin: None,
            chat: chat::ChatState::default(),
            member_menu: None,
            picker: None,
            fullscreen: None,
            confirm: None,
            title: String::new(),
            started: Instant::now(),
            invites: None,
            profile: None,
            new_channel: None,
            rename: None,
            music: music::Panel::default(),
        }
    }

    fn login(&mut self, ui: &mut Ui) {
        let (phase, error) = {
            let s = self.core.store.lock().unwrap();
            (s.phase, s.login_error.clone())
        };
        egui::CentralPanel::default().frame(egui::Frame::NONE.fill(BG)).show(ui, |ui| {
            let full = ui.max_rect();
            glow(ui.painter(), full.min + vec2(full.width() * 0.3, full.height() * 0.2), full.width().max(full.height()) * 0.6, Color32::from_rgba_unmultiplied(0x2c, 0x22, 0x5a, 150));
            ui.vertical_centered(|ui| {
                ui.add_space((ui.available_height() / 2.0 - 190.0).max(24.0));
                egui::Frame::NONE
                    .fill(PANEL)
                    .stroke(Stroke::new(1.0, LINE))
                    .corner_radius(CornerRadius::same(16))
                    .inner_margin(Margin::same(28))
                    .shadow(egui::Shadow { offset: [0, 20], blur: 60, spread: 0, color: Color32::from_black_alpha(120) })
                    .show(ui, |ui| {
                        ui.set_width(364.0);
                        ui.horizontal(|ui| {
                            let (r, _) = ui.allocate_exact_size(vec2(40.0, 40.0), Sense::hover());
                            logo(ui.painter(), r);
                            ui.add_space(4.0);
                            ui.label(bold("Concord").size(26.0));
                        });
                        ui.add_space(14.0);
                        ui.label(muted("Entre com a chave de acesso que o administrador te passou."));
                        ui.add_space(12.0);
                        let busy = phase == Phase::Connecting;
                        let edit = ui.add_enabled(!busy, text_field(&mut self.key_input, "cnc_…").password(true).desired_width(f32::INFINITY));
                        if self.started.elapsed() < Duration::from_millis(300) {
                            edit.request_focus();
                        }
                        let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if let Some(e) = &error {
                            ui.add_space(4.0);
                            ui.label(RichText::new(e).color(DANGER).size(13.5));
                        }
                        ui.add_space(12.0);
                        let ready = !busy && !self.key_input.trim().is_empty();
                        let btn = ui.add_enabled(ready, Btn::primary(if busy { "Entrando…" } else { "Entrar" }).big().width(364.0));
                        if (btn.clicked() || enter) && !self.key_input.trim().is_empty() {
                            self.core.login(self.key_input.trim().to_string());
                        }
                        if phase == Phase::Offline {
                            ui.add_space(8.0);
                            ui.label(RichText::new("Sem conexão com o servidor. Tentando de novo…").color(WARN).size(13.5));
                        }
                    });
            });
        });
    }

    fn sidebar(&mut self, ui: &mut Ui) {
        let core = self.core.clone();
        let (channels, voice_states, current, phase, me, can_create, can_move, can_invite, my_activity) = {
            let s = core.store.lock().unwrap();
            let me_name = s.me.as_ref().map(|m| m.name.clone()).unwrap_or_default();
            (
                s.channels.clone(),
                s.voice.clone(),
                s.current,
                s.phase,
                s.me.clone(),
                s.can(power::CHANNELS),
                s.can(power::MOVE),
                s.can(power::INVITE),
                s.person(&me_name).and_then(|p| p.activity.clone()),
            )
        };
        let managed: Vec<(i64, bool)> = {
            let s = core.store.lock().unwrap();
            channels.iter().map(|c| (c.id, s.can_manage(c))).collect()
        };
        let can_manage = |id: i64| managed.iter().any(|(c, m)| *c == id && *m);
        let v = core.voice.ui.lock().unwrap();
        let (vchannel, vstatus, muted, deafened, speaking, sharing) = (v.channel, v.status, v.muted, v.deafened, v.speaking.clone(), v.sharing.clone());
        drop(v);
        let me = me.unwrap_or(concord_shared::Me { name: String::new(), admin: false, powers: 0 });

        egui::Panel::left("canais").exact_size(260.0).resizable(false).frame(egui::Frame::NONE.fill(BG2)).show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            // cabeçalho: mesma altura da barra do canal, as linhas se encontram
            let (head, _) = ui.allocate_exact_size(vec2(ui.available_width(), TOPBAR), Sense::hover());
            logo(ui.painter(), Rect::from_center_size(pos2(head.left() + 27.0, head.center().y), vec2(22.0, 22.0)));
            ui.painter().text(pos2(head.left() + 46.0, head.center().y), Align2::LEFT_CENTER, "Concord", bold_font(15.5), TEXT);
            let (c, tip) = if phase == Phase::Online { (OK, "Conectado") } else { (WARN, "Reconectando…") };
            let dot_rect = Rect::from_center_size(pos2(head.right() - 20.0, head.center().y), vec2(14.0, 14.0));
            ui.painter().circle_filled(dot_rect.center(), 4.0, c);
            ui.interact(dot_rect, Id::unique("conexao"), Sense::hover()).on_hover_text(tip);
            ui.painter().rect_filled(Rect::from_min_max(pos2(head.left(), head.bottom() - 1.0), head.max), CornerRadius::ZERO, LINE);

            // embaixo: chamada (se estiver em uma) e a pessoa
            egui::Panel::bottom("pessoa").frame(egui::Frame::NONE).show_separator_line(false).show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                if vstatus != Status::Idle {
                    let ch = channels.iter().find(|c| Some(c.id) == vchannel);
                    let can_screen = ch.is_some_and(|c| perm::has(c.perms, perm::SCREEN));
                    hline(ui);
                    egui::Frame::NONE.fill(PANEL).inner_margin(Margin { left: 12, right: 8, top: 8, bottom: 8 }).show(ui, |ui| {
                        ui.spacing_mut().item_spacing = vec2(2.0, 0.0);
                        ui.horizontal(|ui| {
                            let (t, c) = if vstatus == Status::Connected { ("Voz conectada", OK) } else { ("Conectando…", WARN.gamma_multiply(0.55 + 0.45 * pulse(ui.ctx(), 4.0))) };
                            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width() - 72.0, 36.0), Sense::hover());
                            ui.painter().text(pos2(r.left(), r.top() + 9.0), Align2::LEFT_CENTER, t, bold_font(13.5), c);
                            let name = ch.map(|c| c.name.as_str()).unwrap_or("");
                            let g = elided(ui, name, FontId::proportional(12.5), MUTED, r.width());
                            ui.painter().galley(pos2(r.left(), r.top() + 19.0), g, MUTED);
                            if sharing.is_some() {
                                if ui.add(IconBtn::new(Icon::ScreenOff, "Parar de compartilhar a tela").tone(Tone::Live)).clicked() {
                                    core.voice.send(VoiceCmd::StopScreen);
                                }
                            } else {
                                let tip = if can_screen { "Compartilhar a tela" } else { "Sem permissão para compartilhar a tela" };
                                if ui.add_enabled(can_screen, IconBtn::new(Icon::Screen, tip)).clicked() {
                                    self.picker = Some(Picker { sources: screen::sources(), selected: 0 });
                                }
                            }
                            if ui.add(IconBtn::new(Icon::Hangup, "Sair da voz").tone(Tone::Danger)).clicked() {
                                core.voice.send(VoiceCmd::Leave);
                            }
                        });
                    });
                }
                hline(ui);
                egui::Frame::NONE.fill(BG3).inner_margin(Margin { left: 10, right: 6, top: 9, bottom: 9 }).show(ui, |ui| {
                    ui.spacing_mut().item_spacing = vec2(2.0, 0.0);
                    ui.horizontal(|ui| {
                        // foto e nome: clique abre o perfil (nos ajustes)
                        let buttons = if me.admin || can_invite { 4.0 } else { 3.0 };
                        let (area, resp) = ui.allocate_exact_size(vec2(ui.available_width() - buttons * 34.0, 36.0), Sense::click());
                        if resp.hovered() {
                            ui.painter().rect_filled(area.expand2(vec2(4.0, 1.0)), CornerRadius::same(8), PANEL2);
                        }
                        let c = pos2(area.left() + 16.0, area.center().y);
                        paint_avatar(ui.painter(), c, &me.name, 32.0, speaking.contains(&me.name), BG3);
                        paint_status(ui.painter(), c, 32.0, true, if resp.hovered() { PANEL2 } else { BG3 });
                        let who = Rect::from_min_max(pos2(area.left() + 40.0, area.top() + 1.0), area.max);
                        let name = elided(ui, &faces::shown(&me.name), bold_font(14.0), TEXT, who.width() - 4.0);
                        ui.painter().galley(pos2(who.left(), who.top()), name, TEXT);
                        let role = match &my_activity {
                            Some(a) => format!("Jogando {}", a.name),
                            None if me.admin => "administrador".to_string(),
                            None => "online".to_string(),
                        };
                        let role = elided(ui, &role, FontId::proportional(12.0), MUTED, who.width() - 4.0);
                        ui.painter().galley(pos2(who.left(), who.top() + 19.0), role, MUTED);
                        if resp.on_hover_text("Editar perfil").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                            self.settings = Some(settings::Settings::open(&core));
                        }
                        let (i, tip, tone) = if muted { (Icon::MicOff, "Ligar o microfone", Tone::Off) } else { (Icon::Mic, "Mutar o microfone", Tone::Normal) };
                        if ui.add(IconBtn::new(i, tip).tone(tone)).clicked() {
                            core.voice.send(VoiceCmd::ToggleMute);
                        }
                        let (i, tip, tone) = if deafened { (Icon::HeadOff, "Ligar o som", Tone::Off) } else { (Icon::Head, "Desligar o som", Tone::Normal) };
                        if ui.add(IconBtn::new(i, tip).tone(tone)).clicked() {
                            core.voice.send(VoiceCmd::ToggleDeafen);
                        }
                        if me.admin {
                            if ui.add(IconBtn::new(Icon::Shield, "Administração")).clicked() {
                                self.admin = Some(admin::Admin::open(&core));
                            }
                        } else if can_invite && ui.add(IconBtn::new(Icon::UserPlus, "Criar login para alguém")).clicked() {
                            self.invites = Some(invites::Invites::open(&core));
                        }
                        if ui.add(IconBtn::new(Icon::Gear, "Ajustes")).clicked() {
                            self.settings = Some(settings::Settings::open(&core));
                        }
                    });
                });
            });

            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                egui::Frame::NONE.inner_margin(Margin::symmetric(8, 6)).show(ui, |ui| {
                    ui.spacing_mut().item_spacing = vec2(0.0, 2.0);
                    // título da seção com "+" para quem pode criar canais
                    let mut create = None;
                    let mut section = |ui: &mut Ui, t: &str, kind: &str| {
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            ui.add_space(8.0);
                            section_title(ui, t);
                            if can_create {
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    ui.add_space(2.0);
                                    let tip = if kind == "text" { "Criar canal de texto" } else { "Criar canal de voz" };
                                    if ui.add(IconBtn::new(Icon::Plus, tip).size(22.0, 15.0)).clicked() {
                                        create = Some(kind.to_string());
                                    }
                                });
                            }
                        });
                        ui.add_space(4.0);
                    };
                    section(ui, "Canais de texto", "text");
                    for c in channels.iter().filter(|c| c.kind == ChannelKind::Text) {
                        let unread = core.store.lock().unwrap().has_unread(c.id);
                        let locked = !perm::has(c.perms, perm::SEND);
                        let row = ChannelRow { icon: Icon::Hash, name: &c.name, active: current == Some(c.id), unread, connected: false, locked };
                        let resp = row.show(ui);
                        let resp = if locked { resp.on_hover_text("Só leitura") } else { resp };
                        if resp.clicked() {
                            core.select(c.id);
                        }
                        if can_manage(c.id) {
                            self.channel_menu(&resp, c);
                        }
                    }
                    section(ui, "Canais de voz", "voice");
                    for c in channels.iter().filter(|c| c.kind == ChannelKind::Voice) {
                        let can = perm::has(c.perms, perm::CONNECT);
                        let in_this = vchannel == Some(c.id);
                        let row = ChannelRow { icon: Icon::Speaker, name: &c.name, active: current == Some(c.id), unread: false, connected: in_this, locked: !can };
                        // pode receber alguém arrastado: poder de mover ou moderador do canal
                        let can_move_here = me.admin || can_move || perm::has(c.perms, perm::MODERATE);
                        let resp = row.show(ui);
                        if can_move_here {
                            if let Some(d) = resp.dnd_hover_payload::<MoveDrag>() {
                                if d.from != c.id {
                                    ui.painter().rect_stroke(resp.rect, CornerRadius::same(7), Stroke::new(1.5, ACCENT), StrokeKind::Inside);
                                }
                            }
                            if let Some(d) = resp.dnd_release_payload::<MoveDrag>() {
                                if d.from != c.id {
                                    core.voice.send(VoiceCmd::Move { user: d.name.clone(), channel: c.id });
                                }
                            }
                        }
                        let resp = if can { resp } else { resp.on_hover_text("Sem permissão para entrar") };
                        if resp.clicked() {
                            core.select(c.id);
                            if can && !in_this {
                                core.voice.send(VoiceCmd::Join(c.id));
                            }
                        }
                        if can_manage(c.id) {
                            self.channel_menu(&resp, c);
                        }
                        for m in voice_states.get(&c.id).into_iter().flatten() {
                            let talking = speaking.contains(&m.name) && !m.muted && !m.server_muted;
                            // arrastar para outro canal: quem pode mover, nunca o admin (se não for admin) nem a si mesmo
                            let target_admin = core.store.lock().unwrap().person(&m.name).is_some_and(|p| p.admin);
                            let draggable = (me.admin || can_move || perm::has(c.perms, perm::MODERATE)) && m.name != me.name && (me.admin || !target_admin);
                            let r = member_row(ui, m, talking, draggable);
                            if draggable && r.drag_started() {
                                r.dnd_set_drag_payload(MoveDrag { name: m.name.clone(), from: c.id });
                            }
                            if r.clicked() || r.secondary_clicked() {
                                let pos = ui.ctx().pointer_latest_pos().unwrap_or(r.rect.right_top());
                                self.member_menu = Some(MemberMenu { name: m.name.clone(), channel: c.id, pos });
                            }
                        }
                    }
                    ui.add_space(12.0);
                    if let Some(kind) = create {
                        self.new_channel = Some((kind, String::new()));
                    }
                });
            });
        });
    }

    fn member_menu(&mut self, ctx: &egui::Context) {
        let Some((name, channel, pos)) = self.member_menu.as_ref().map(|m| (m.name.clone(), m.channel, m.pos)) else { return };
        let core = self.core.clone();
        let (member, can_mute, can_move, me, targets, activity) = {
            let s = core.store.lock().unwrap();
            let m = s.voice.get(&channel).and_then(|l| l.iter().find(|m| m.name == name)).cloned();
            let i_admin = s.me.as_ref().is_some_and(|m| m.admin);
            let moderator = i_admin || s.channel(channel).is_some_and(|c| perm::has(c.perms, perm::MODERATE));
            // ninguém mexe no admin (a não ser outro admin) nem em si mesmo pelo menu
            let me = s.me.as_ref().map(|m| m.name.clone()).unwrap_or_default();
            let touchable = name != me && (i_admin || !s.person(&name).is_some_and(|p| p.admin));
            let targets: Vec<(i64, String, bool)> = s
                .channels
                .iter()
                .filter(|c| c.kind == ChannelKind::Voice && c.id != channel)
                .map(|c| (c.id, c.name.clone(), i_admin || s.can(power::MOVE) || perm::has(c.perms, perm::MODERATE)))
                .collect();
            (m, touchable && (moderator || s.can(power::MUTE)), touchable && (moderator || s.can(power::MOVE)), me, targets, s.person(&name).and_then(|p| p.activity.clone()))
        };
        let is_me = name == me;
        let v = core.voice.ui.lock().unwrap();
        let in_call = v.channel == Some(channel) && v.status != Status::Idle;
        let watching = v.watching.contains(&name);
        drop(v);
        let mut open = true;
        let screen = ctx.content_rect();
        let pivot = match (pos.x + 300.0 > screen.right(), pos.y > screen.center().y) {
            (false, false) => Align2::LEFT_TOP,
            (false, true) => Align2::LEFT_BOTTOM,
            (true, false) => Align2::RIGHT_TOP,
            (true, true) => Align2::RIGHT_BOTTOM,
        };
        let t = appear(ctx, Id::unique(("menu-pessoa", &name)), 0.14);
        let area = egui::Area::new(Id::unique("menu-pessoa")).order(egui::Order::Foreground).pivot(pivot).fixed_pos(pos).constrain(true).show(ctx, |ui| {
            ui.multiply_opacity(t);
            egui::Frame::NONE
                .fill(PANEL)
                .stroke(Stroke::new(1.0, LINE))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::same(14))
                .shadow(egui::Shadow { offset: [0, 12], blur: 40, spread: 0, color: Color32::from_black_alpha(150) })
                .show(ui, |ui| {
                    ui.set_width(270.0);
                    ui.horizontal(|ui| {
                        avatar(ui, &name, 40.0, false);
                        ui.add_space(4.0);
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 3.0;
                            ui.label(bold(faces::shown(&name)).size(15.5));
                            if let Some(a) = &activity {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 4.0;
                                    icon(ui, if crate::music::is_bot(&name) { Icon::Music } else { Icon::Gamepad }, 13.0, OK);
                                    ui.label(RichText::new(activity_text(&name, a)).size(12.5).strong().color(MUTED));
                                });
                            }
                            if member.as_ref().is_some_and(|m| m.screen_blocked) {
                                tag(ui, "tela bloqueada", DANGER);
                            }
                            match &member {
                                Some(m) if m.server_muted => {
                                    tag(ui, "silenciado por moderador", DANGER);
                                }
                                Some(m) if !m.can_speak => {
                                    tag(ui, "sem permissão de falar", MUTED);
                                }
                                _ if is_me => {
                                    tag(ui, "você", MUTED);
                                }
                                _ => {}
                            }
                        });
                    });
                    ui.add_space(12.0);
                    let p = core.prefs.lock().unwrap().clone();
                    if is_me {
                        if let Some(g) = volume_row(ui, "Volume do meu microfone", p.mic_gain) {
                            core.update_prefs(move |p| p.mic_gain = g, false);
                        }
                    } else {
                        let label = if crate::music::is_bot(&name) { "Volume da música" } else { "Volume da voz" };
                        if let Some(v) = volume_row(ui, label, p.voice_volume.get(&name).copied().unwrap_or(1.0)) {
                            let n = name.clone();
                            core.update_prefs(
                                move |p| {
                                    p.voice_volume.insert(n, v);
                                },
                                false,
                            );
                        }
                        ui.add_space(8.0);
                        if let Some(v) = volume_row(ui, "Som da tela", p.screen_volume.get(&name).copied().unwrap_or(1.0)) {
                            let n = name.clone();
                            core.update_prefs(
                                move |p| {
                                    p.screen_volume.insert(n, v);
                                },
                                false,
                            );
                        }
                        ui.add_space(10.0);
                        let mut lm = p.local_mute.get(&name).copied().unwrap_or(false);
                        if toggle(ui, &mut lm, "Silenciar só para mim").changed() {
                            let n = name.clone();
                            core.update_prefs(
                                move |p| {
                                    p.local_mute.insert(n, lm);
                                },
                                false,
                            );
                        }
                    }
                    if member.as_ref().is_some_and(|m| m.screen.is_some()) && in_call {
                        ui.add_space(12.0);
                        let b = match (watching, is_me) {
                            (true, _) => Btn::secondary("Parar de assistir").icon(Icon::EyeOff),
                            (false, true) => Btn::secondary("Ver minha tela").icon(Icon::Eye),
                            (false, false) => Btn::primary("Assistir a tela").icon(Icon::Eye),
                        };
                        if ui.add(b.width(270.0)).clicked() {
                            core.voice.send(if watching { VoiceCmd::Unwatch(name.clone()) } else { VoiceCmd::Watch(name.clone()) });
                            open = false;
                        }
                    }
                    if let (Some(m), true) = (&member, can_mute || can_move) {
                        ui.add_space(12.0);
                        hline(ui);
                        ui.add_space(10.0);
                        if can_mute {
                            let (label, ic) = if m.server_muted { ("Liberar a voz", Icon::Mic) } else { ("Silenciar a voz", Icon::MicOff) };
                            if ui.add(Btn::secondary(label).icon(ic).width(270.0)).on_hover_text("Vale para todos").clicked() {
                                core.voice.send(VoiceCmd::Moderate { user: name.clone(), action: if m.server_muted { "unmute" } else { "mute" }.into() });
                            }
                            ui.add_space(6.0);
                            let (label, ic) = if m.screen_blocked { ("Liberar a tela", Icon::Screen) } else { ("Bloquear a tela", Icon::ScreenOff) };
                            if ui.add(Btn::secondary(label).icon(ic).width(270.0)).on_hover_text("Para a tela e não deixa compartilhar de novo").clicked() {
                                core.voice.send(VoiceCmd::Moderate { user: name.clone(), action: if m.screen_blocked { "screen_unblock" } else { "screen_block" }.into() });
                            }
                        }
                        if can_move && !targets.is_empty() {
                            ui.add_space(10.0);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 4.0;
                                icon(ui, Icon::Move, 14.0, MUTED);
                                ui.label(small("Mover para"));
                            });
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                                for (id, cname, allowed) in &targets {
                                    if ui.add_enabled(*allowed, Btn::secondary(cname).icon(Icon::Speaker).small()).clicked() {
                                        core.voice.send(VoiceCmd::Move { user: name.clone(), channel: *id });
                                        open = false;
                                    }
                                }
                            });
                        }
                        if can_move {
                            ui.add_space(8.0);
                            if ui.add(Btn::danger("Desconectar da voz").icon(Icon::Hangup).width(270.0)).clicked() {
                                core.voice.send(VoiceCmd::Moderate { user: name.clone(), action: "disconnect".into() });
                                open = false;
                            }
                        }
                    }
                });
        });
        let rect = area.response.rect;
        zoom_in(ctx, area.response.layer_id, rect, t);
        let clicked_outside = ctx.input(|i| i.pointer.any_pressed() && i.pointer.press_origin().is_some_and(|p| !rect.contains(p)));
        if !open || clicked_outside || ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.member_menu = None;
        }
    }

    /// Clique direito num canal que a pessoa pode mudar: renomear ou apagar.
    fn channel_menu(&mut self, resp: &egui::Response, c: &concord_shared::Channel) {
        resp.context_menu(|ui| {
            ui.set_min_width(170.0);
            if menu_item(ui, Icon::Edit, "Renomear", false).clicked() {
                self.rename = Some((c.id, c.name.clone()));
                ui.close();
            }
            if menu_item(ui, Icon::Trash, "Apagar canal", true).clicked() {
                let (id, kind) = (c.id, c.kind);
                let what = if kind == ChannelKind::Text { " As mensagens e arquivos dele serão apagados." } else { "" };
                self.confirm = Some(Confirm {
                    title: format!("Apagar {}", c.name),
                    text: format!("Apagar o canal {}?{what}", c.name),
                    button: "Apagar".into(),
                    action: Box::new(move |core| core.act("DELETE", format!("/api/channels/{id}"), None)),
                });
                ui.close();
            }
        });
    }

    /// Janelas de criar e de renomear canal.
    fn channel_windows(&mut self, ctx: &egui::Context) {
        let core = self.core.clone();
        if let Some((kind, name)) = &mut self.new_channel {
            let mut done = false;
            let open = modal(ctx, "novo-canal", "Criar canal", 420.0, |ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 10.0);
                segmented(ui, kind, &[("text", "Texto"), ("voice", "Voz")], 200.0);
                ui.horizontal(|ui| {
                    let r = ui.add(text_field(name, "Nome do canal").char_limit(50).desired_width(ui.available_width() - 90.0));
                    r.request_focus();
                    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    let ok = !name.trim().is_empty();
                    if (ui.add_enabled(ok, Btn::primary("Criar")).clicked() || enter) && ok {
                        core.act("POST", "/api/channels".into(), Some(serde_json::json!({ "kind": kind, "name": name.trim() })));
                        done = true;
                    }
                });
            });
            if done || !open {
                self.new_channel = None;
            }
        }
        if let Some((id, name)) = &mut self.rename {
            let mut done = false;
            let open = modal(ctx, "renomear-canal", "Renomear canal", 420.0, |ui| {
                ui.horizontal(|ui| {
                    let r = ui.add(text_field(name, "Nome do canal").char_limit(50).desired_width(ui.available_width() - 90.0));
                    r.request_focus();
                    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    let ok = !name.trim().is_empty();
                    if (ui.add_enabled(ok, Btn::primary("Salvar")).clicked() || enter) && ok {
                        core.act("PATCH", format!("/api/channels/{id}"), Some(serde_json::json!({ "name": name.trim() })));
                        done = true;
                    }
                });
            });
            if done || !open {
                self.rename = None;
            }
        }
    }

    /// Direita: resultados da busca (do canal aberto) ou a lista de pessoas.
    fn right_panel(&mut self, ui: &mut Ui, current: Option<i64>) {
        let core = self.core.clone();
        let (search, people, show_members, show_music) = {
            let s = core.store.lock().unwrap();
            let p = core.prefs.lock().unwrap();
            (s.search.clone().filter(|x| Some(x.channel) == current), s.people.clone(), p.members, p.music)
        };
        if search.is_none() && show_music {
            egui::Panel::right("musica").exact_size(music::WIDTH).resizable(false).frame(egui::Frame::NONE.fill(BG2)).show_separator_line(true).show(ui, |ui| {
                self.music.show(ui, &core, &self.images);
            });
            return;
        }
        if search.is_none() && !show_members {
            return;
        }
        let speaking = core.voice.ui.lock().unwrap().speaking.clone();
        egui::Panel::right("pessoas").exact_size(248.0).resizable(false).frame(egui::Frame::NONE.fill(BG2)).show_separator_line(true).show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 2.0);
            if let Some(x) = search {
                self.search_results(ui, &x);
                return;
            }
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                egui::Frame::NONE.inner_margin(Margin::symmetric(8, 8)).show(ui, |ui| {
                    let mut online: Vec<&Person> = people.iter().filter(|p| p.online).collect();
                    let mut offline: Vec<&Person> = people.iter().filter(|p| !p.online).collect();
                    let key = |p: &&Person| fold(p.shown());
                    online.sort_by_key(key);
                    offline.sort_by_key(key);
                    for (title, list) in [("Online", online), ("Offline", offline)] {
                        if list.is_empty() && title == "Offline" {
                            continue;
                        }
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            ui.add_space(8.0);
                            section_title(ui, &format!("{title} — {}", list.len()));
                        });
                        ui.add_space(4.0);
                        for p in list {
                            let r = self.person_row(ui, p, speaking.contains(&p.name));
                            if r.clicked() {
                                // o cartão abre à esquerda da lista
                                self.profile = Some((p.name.clone(), pos2(r.rect.left() - 12.0, r.rect.top())));
                            }
                        }
                    }
                });
            });
        });
    }

    /// Linha da lista de pessoas: foto com bolinha de status, nome e o jogo.
    fn person_row(&self, ui: &mut Ui, p: &Person, talking: bool) -> egui::Response {
        let h = if p.activity.is_some() { 46.0 } else { 42.0 };
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::click());
        let hot = resp.hovered();
        let mut painter = ui.painter().clone().with_clip_rect(rect.expand(2.0));
        if !p.online && !hot {
            painter.multiply_opacity(0.45);
        }
        if hot {
            painter.rect_filled(rect, CornerRadius::same(8), PANEL);
        }
        let bg = if hot { PANEL } else { BG2 };
        let c = pos2(rect.left() + 24.0, rect.center().y);
        paint_avatar(&painter, c, &p.name, 32.0, talking, bg);
        paint_status(&painter, c, 32.0, p.online, bg);
        let left = rect.left() + 48.0;
        let width = rect.right() - left - 6.0;
        let color = if p.admin { ACCENT2 } else { TEXT };
        let name = elided(ui, p.shown(), bold_font(14.0), color, width);
        match &p.activity {
            Some(a) => {
                painter.galley(pos2(left, rect.center().y - 17.0), name, color);
                let y = rect.center().y + 9.0;
                let bot = crate::music::is_bot(&p.name);
                icons::paint(&painter, Rect::from_center_size(pos2(left + 6.0, y), vec2(13.0, 13.0)), if bot { Icon::Music } else { Icon::Gamepad }, OK);
                let icon_w = if a.icon.is_some() { 18.0 } else { 0.0 };
                let g = elided(ui, activity_text(&p.name, a), bold_font(12.0), MUTED, width - 18.0 - icon_w);
                let gx = left + 16.0;
                let gw = g.size().x;
                painter.galley(pos2(gx, y - g.size().y / 2.0), g, MUTED);
                if let Some((tex, _)) = a.icon.as_ref().and_then(|h| self.images.get(&self.core, &format!("/api/games/icons/{h}"))) {
                    let r = Rect::from_center_size(pos2(gx + gw + 11.0, y), vec2(14.0, 14.0));
                    painter.image(tex, r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                }
            }
            None => {
                painter.galley(pos2(left, rect.center().y - name.size().y / 2.0), name, color);
            }
        }
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    }

    fn search_results(&mut self, ui: &mut Ui, x: &crate::net::Search) {
        let core = self.core.clone();
        let (head, _) = ui.allocate_exact_size(vec2(ui.available_width(), TOPBAR), Sense::hover());
        let title = if x.loading && x.results.is_empty() {
            "Buscando…".to_string()
        } else if x.results.is_empty() {
            "Nada encontrado".to_string()
        } else {
            format!("{}{} resultado{}", x.results.len(), if x.more { "+" } else { "" }, if x.results.len() > 1 { "s" } else { "" })
        };
        ui.painter().text(pos2(head.left() + 16.0, head.center().y), Align2::LEFT_CENTER, title, bold_font(14.5), TEXT);
        ui.painter().rect_filled(Rect::from_min_max(pos2(head.left(), head.bottom() - 1.0), head.max), CornerRadius::ZERO, LINE);
        if ui.place(Rect::from_center_size(pos2(head.right() - 22.0, head.center().y), vec2(28.0, 28.0)), IconBtn::new(Icon::X, "Fechar a busca").size(28.0, 15.0)).clicked() {
            core.store.lock().unwrap().search = None;
            self.chat.search_text.1.clear();
        }
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            egui::Frame::NONE.inner_margin(Margin::same(8)).show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 6.0);
                for m in &x.results {
                    let resp = egui::Frame::NONE
                        .fill(PANEL)
                        .stroke(Stroke::new(1.0, LINE))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::symmetric(10, 8))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal_top(|ui| {
                                ui.spacing_mut().item_spacing = vec2(8.0, 2.0);
                                avatar(ui, &m.author, 28.0, false);
                                ui.vertical(|ui| {
                                    let mut job = egui::text::LayoutJob::default();
                                    job.append(&faces::shown(&m.author), 0.0, egui::TextFormat { font_id: bold_font(13.5), color: TEXT, ..Default::default() });
                                    job.append(&when(m.at), 6.0, egui::TextFormat { font_id: FontId::proportional(11.0), color: FAINT, valign: egui::Align::BOTTOM, ..Default::default() });
                                    ui.label(job);
                                    if m.content.is_empty() {
                                        ui.label(small(format!("{} arquivo(s)", m.attachments.len())));
                                    } else {
                                        ui.label(marked(&m.content, &x.q, ui.available_width()));
                                    }
                                });
                            });
                        })
                        .response;
                    let click = ui.interact(resp.rect, Id::unique(("resultado", m.id)), Sense::click()).on_hover_text("Ir até a mensagem").on_hover_cursor(egui::CursorIcon::PointingHand);
                    if click.hovered() {
                        ui.painter().rect_stroke(resp.rect, CornerRadius::same(10), Stroke::new(1.0, ACCENT), StrokeKind::Inside);
                    }
                    if click.clicked() {
                        self.chat.find = Some(m.id);
                    }
                }
                if x.loading {
                    ui.vertical_centered(|ui| spinner(ui, 20.0));
                } else if x.more && ui.add(Btn::secondary("Mais resultados").small().width(ui.available_width())).clicked() {
                    core.search(x.channel, x.q.clone(), true);
                }
            });
        });
    }

    /// Cartão de perfil: foto grande, nomes e o jogo com o tempo jogando.
    fn profile_card(&mut self, ctx: &egui::Context) {
        let Some((name, pos)) = self.profile.clone() else { return };
        let core = self.core.clone();
        let (person, me) = {
            let s = core.store.lock().unwrap();
            (s.person(&name).cloned(), s.me.as_ref().map(|m| m.name.clone()).unwrap_or_default())
        };
        let screen = ctx.content_rect();
        // na lista da direita abre para a esquerda; no chat, para a direita
        let pivot = if pos.x + 310.0 > screen.right() { Align2::RIGHT_TOP } else { Align2::LEFT_TOP };
        let pos = pos2(pos.x, pos.y.min(screen.bottom() - 380.0).max(8.0));
        let t = appear(ctx, Id::unique(("perfil", &name)), 0.14);
        let mut edit = false;
        let area = egui::Area::new(Id::unique("cartao-perfil")).order(egui::Order::Foreground).pivot(pivot).fixed_pos(pos).constrain(true).show(ctx, |ui| {
            ui.multiply_opacity(t);
            egui::Frame::NONE
                .fill(PANEL)
                .stroke(Stroke::new(1.0, LINE))
                .corner_radius(CornerRadius::same(12))
                .shadow(egui::Shadow { offset: [0, 12], blur: 40, spread: 0, color: Color32::from_black_alpha(150) })
                .show(ui, |ui| {
                    ui.set_width(300.0);
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    let (top, _) = ui.allocate_exact_size(vec2(300.0, 108.0), Sense::hover());
                    let banner = Rect::from_min_size(top.min, vec2(300.0, 64.0));
                    ui.painter().rect_filled(banner, CornerRadius { nw: 12, ne: 12, sw: 0, se: 0 }, color_of(&name));
                    let c = pos2(top.left() + 58.0, top.top() + 64.0);
                    ui.painter().circle_filled(c, 48.0, PANEL);
                    paint_avatar(ui.painter(), c, &name, 84.0, false, PANEL);
                    paint_status(ui.painter(), c, 84.0, person.as_ref().is_some_and(|p| p.online), PANEL);
                    egui::Frame::NONE.inner_margin(Margin { left: 16, right: 16, top: 6, bottom: 14 }).show(ui, |ui| {
                        ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
                        let shown = faces::shown(&name);
                        ui.label(bold(&shown).size(19.0));
                        if shown != name {
                            ui.label(small(&name));
                        }
                        if person.as_ref().is_some_and(|p| p.admin) {
                            tag(ui, "administrador", ACCENT2);
                        }
                        if let Some(a) = person.as_ref().and_then(|p| p.activity.clone()) {
                            ui.add_space(8.0);
                            self.activity_card(ui, &name, &a);
                        }
                        if name == me {
                            ui.add_space(10.0);
                            if ui.add(Btn::secondary("Editar perfil").icon(Icon::Edit).small()).clicked() {
                                edit = true;
                            }
                        }
                    });
                });
        });
        let rect = area.response.rect;
        zoom_in(ctx, area.response.layer_id, rect, t);
        let clicked_outside = ctx.input(|i| i.pointer.any_pressed() && i.pointer.press_origin().is_some_and(|p| !rect.contains(p)));
        if edit {
            self.settings = Some(settings::Settings::open(&core));
        }
        if edit || clicked_outside || ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.profile = None;
        }
    }

    /// "Jogando": ícone grande, nome do jogo e há quanto tempo (anda a cada segundo).
    fn activity_card(&self, ui: &mut Ui, name: &str, a: &Activity) {
        let bot = crate::music::is_bot(name);
        let kind = if bot { Icon::Music } else { Icon::Gamepad };
        egui::Frame::NONE.fill(BG2).stroke(Stroke::new(1.0, LINE)).corner_radius(CornerRadius::same(10)).inner_margin(Margin::symmetric(12, 10)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(if bot { "Tocando" } else { "Jogando" }).size(12.0).strong().color(MUTED));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                let (r, _) = ui.allocate_exact_size(vec2(56.0, 56.0), Sense::hover());
                match a.icon.as_ref().and_then(|h| self.images.get(&self.core, &format!("/api/games/icons/{h}"))) {
                    Some((tex, _)) => {
                        ui.painter().add(egui::epaint::RectShape::filled(r, CornerRadius::same(10), Color32::WHITE).with_texture(tex, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0))));
                    }
                    None => {
                        ui.painter().rect_filled(r, CornerRadius::same(10), PANEL2);
                        icons::paint(ui.painter(), r.shrink(13.0), kind, MUTED);
                    }
                }
                ui.vertical(|ui| {
                    ui.add_space(6.0);
                    ui.label(bold(activity_text(name, a)).size(15.0));
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        icon(ui, kind, 14.0, OK);
                        ui.label(RichText::new(elapsed(a.since)).size(13.5).color(OK));
                    });
                });
            });
        });
        ui.ctx().request_repaint_after(Duration::from_millis(1000));
    }

    fn picker(&mut self, ctx: &egui::Context) {
        let Some(picker) = &mut self.picker else { return };
        let core = self.core.clone();
        let mut start = false;
        let mut cancel = false;
        let open = modal(ctx, "compartilhar", "Compartilhar a tela", 560.0, |ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            section_title(ui, "Telas");
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
                for (i, s) in picker.sources.iter().enumerate().filter(|(_, s)| matches!(s.source, screen::Source::Monitor(_))) {
                    if source_card(ui, s, picker.selected == i).clicked() {
                        picker.selected = i;
                    }
                }
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                section_title(ui, "Janelas");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(IconBtn::new(Icon::Refresh, "Atualizar a lista").size(26.0, 16.0)).clicked() {
                        let current = picker.sources.get(picker.selected).map(|s| s.source.clone());
                        picker.sources = screen::sources();
                        picker.selected = current.and_then(|c| picker.sources.iter().position(|s| s.source == c)).unwrap_or(0);
                    }
                });
            });
            egui::Frame::NONE.fill(BG).stroke(Stroke::new(1.0, LINE)).corner_radius(CornerRadius::same(10)).inner_margin(Margin::same(4)).show(ui, |ui| {
                egui::ScrollArea::vertical().max_height(196.0).auto_shrink([false, true]).show(ui, |ui| {
                    ui.spacing_mut().item_spacing = vec2(0.0, 2.0);
                    let windows: Vec<(usize, &screen::SourceInfo)> = picker.sources.iter().enumerate().filter(|(_, s)| matches!(s.source, screen::Source::Window(_))).collect();
                    if windows.is_empty() {
                        ui.add_space(8.0);
                        ui.vertical_centered(|ui| ui.label(small("Nenhuma janela aberta.")));
                        ui.add_space(8.0);
                    }
                    for (i, s) in windows {
                        if window_row(ui, s, picker.selected == i).clicked() {
                            picker.selected = i;
                        }
                    }
                });
            });
            ui.add_space(10.0);
            let mut p = core.prefs.lock().unwrap().clone();
            let mut q = crate::media::quality::preset(&p.quality).wire.to_string();
            if segmented(ui, &mut q, QUALITY_OPTIONS, 220.0) {
                let q2 = q.clone();
                core.update_prefs(move |x| x.quality = q2, false);
            }
            ui.add_space(4.0);
            if toggle(ui, &mut p.screen_audio, "Som do computador").changed() {
                let a = p.screen_audio;
                core.update_prefs(move |x| x.screen_audio = a, false);
            }
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                // sem a captura moderna, o app usa a antiga (Desktop Duplication / PrintWindow)
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let can = !picker.sources.is_empty();
                    if ui.add_enabled(can, Btn::primary("Compartilhar").icon(Icon::Screen)).clicked() {
                        start = true;
                    }
                    if ui.add(Btn::secondary("Cancelar")).clicked() {
                        cancel = true;
                    }
                });
            });
        });
        if start {
            if let Some(src) = picker.sources.get(picker.selected) {
                let p = core.prefs.lock().unwrap().clone();
                core.voice.send(VoiceCmd::StartScreen { source: src.source.clone(), quality: p.quality, audio: p.screen_audio });
            }
        }
        if !open || start || cancel {
            self.picker = None;
        }
    }

    fn confirm(&mut self, ctx: &egui::Context) {
        let Some(c) = &self.confirm else { return };
        let (mut yes, mut no) = (false, false);
        let open = modal_top(ctx, "confirmar", &c.title, 440.0, |ui| {
            ui.label(RichText::new(&c.text).color(MUTED));
            ui.add_space(18.0);
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(Btn::new(&c.button, Kind::DangerSolid)).clicked() {
                        yes = true;
                    }
                    if ui.add(Btn::secondary("Cancelar")).clicked() {
                        no = true;
                    }
                });
            });
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)) {
                yes = true;
            }
        });
        if yes {
            if let Some(c) = self.confirm.take() {
                (c.action)(&self.core);
            }
        } else if no || !open {
            self.confirm = None;
        }
    }

    fn toasts(&mut self, ctx: &egui::Context) {
        let mut s = self.core.store.lock().unwrap();
        s.toasts.retain(|t| t.at.elapsed() < Duration::from_secs(if t.error { 7 } else { 4 }));
        if s.toasts.is_empty() {
            return;
        }
        let list: Vec<(String, bool, Instant)> = s.toasts.iter().map(|t| (t.text.clone(), t.error, t.at)).collect();
        drop(s);
        // o mais novo embaixo; cada um entra deslizando da direita
        let screen = ctx.content_rect();
        let mut bottom = screen.bottom() - 16.0;
        for (text, error, at) in list.into_iter().rev() {
            let t = if motion() { (at.elapsed().as_secs_f32() / 0.22).min(1.0) } else { 1.0 };
            let e = 1.0 - (1.0 - t).powi(3);
            if t < 1.0 {
                ctx.request_repaint();
            }
            let x = screen.right() - 16.0 + (1.0 - e) * 56.0;
            let area = egui::Area::new(Id::unique(("aviso", at))).order(egui::Order::Tooltip).interactable(false).pivot(Align2::RIGHT_BOTTOM).fixed_pos(pos2(x, bottom)).show(ctx, |ui| {
                ui.multiply_opacity(e);
                let r = egui::Frame::NONE
                    .fill(PANEL2)
                    .stroke(Stroke::new(1.0, LINE))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin { left: 18, right: 14, top: 10, bottom: 10 })
                    .shadow(egui::Shadow { offset: [0, 8], blur: 30, spread: 0, color: Color32::from_black_alpha(130) })
                    .show(ui, |ui| {
                        ui.set_max_width(380.0);
                        ui.label(RichText::new(text).size(14.0));
                    })
                    .response
                    .rect;
                let bar = Rect::from_min_max(r.min, pos2(r.left() + 4.0, r.bottom()));
                ui.painter().rect_filled(bar, CornerRadius { nw: 10, sw: 10, ne: 0, se: 0 }, if error { DANGER } else { ACCENT });
            });
            bottom -= area.response.rect.height() + 8.0;
        }
        ctx.request_repaint_after(Duration::from_millis(500));
    }

    fn update_title(&mut self, ctx: &egui::Context) {
        let n = {
            let s = self.core.store.lock().unwrap();
            s.channels.iter().filter(|c| c.kind == ChannelKind::Text && s.has_unread(c.id)).count()
        };
        let title = if n > 0 { format!("({n}) Concord") } else { "Concord".to_string() };
        if title != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }
}

/// Linha de canal na lateral (como o `.channel` da web).
struct ChannelRow<'a> {
    icon: Icon,
    name: &'a str,
    active: bool,
    unread: bool,
    connected: bool,
    locked: bool,
}

impl ChannelRow<'_> {
    fn show(&self, ui: &mut Ui) -> egui::Response {
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
        let hot = resp.hovered();
        let p = ui.painter();
        if self.active {
            p.rect_filled(rect, CornerRadius::same(7), PANEL2);
        } else if hot {
            p.rect_filled(rect, CornerRadius::same(7), PANEL);
        }
        if self.unread && !self.active {
            p.rect_filled(Rect::from_min_size(pos2(rect.left() - 8.0, rect.center().y - 4.0), vec2(4.0, 8.0)), CornerRadius { nw: 0, sw: 0, ne: 4, se: 4 }, TEXT);
        }
        let color = if self.connected {
            OK
        } else if self.active || self.unread || hot {
            TEXT
        } else {
            MUTED
        };
        let icon_color = if self.connected {
            OK
        } else if self.active || hot {
            MUTED
        } else {
            FAINT
        };
        icons::paint(p, Rect::from_center_size(pos2(rect.left() + 19.0, rect.center().y), vec2(18.0, 18.0)), self.icon, icon_color);
        let font = if self.unread { bold_font(15.0) } else { FontId::proportional(15.0) };
        let lock_w = if self.locked { 22.0 } else { 0.0 };
        let g = elided(ui, self.name, font, color, rect.width() - 44.0 - lock_w);
        p.galley(pos2(rect.left() + 36.0, rect.center().y - g.size().y / 2.0), g, color);
        if self.locked {
            icons::paint(p, Rect::from_center_size(pos2(rect.right() - 16.0, rect.center().y), vec2(14.0, 14.0)), Icon::Lock, FAINT);
        }
        resp
    }
}

/// Pessoa dentro de um canal de voz na lateral (`draggable`: dá para arrastar para outro canal).
fn member_row(ui: &mut Ui, m: &VoiceMember, talking: bool, draggable: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), if draggable { Sense::click_and_drag() } else { Sense::click() });
    let resp = if draggable { resp.on_hover_cursor(egui::CursorIcon::Grab) } else { resp };
    let hot = resp.hovered();
    let p = ui.painter().clone();
    if hot {
        p.rect_filled(rect, CornerRadius::same(6), PANEL);
    }
    paint_avatar(&p, pos2(rect.left() + 41.0, rect.center().y), &m.name, 22.0, talking, if hot { PANEL } else { BG2 });
    // ícones da direita: tela ao vivo, microfone, som
    let mut x = rect.right() - 8.0;
    let mut status = |icon: Icon, color: Color32| {
        icons::paint(&p, Rect::from_center_size(pos2(x - 7.0, rect.center().y), vec2(14.0, 14.0)), icon, color);
        x -= 20.0;
    };
    if crate::music::is_bot(&m.name) {
        // o bot não ouve ninguém (som desligado de propósito): mostra a nota
        status(Icon::Music, if talking { OK } else { FAINT });
    } else if m.deafened {
        status(Icon::HeadOff, FAINT);
    }
    if m.screen_blocked {
        status(Icon::ScreenOff, DANGER);
    }
    if m.server_muted || !m.can_speak {
        status(Icon::MicOff, DANGER);
    } else if m.muted {
        status(Icon::MicOff, FAINT);
    }
    if m.screen.is_some() {
        let g = p.layout_no_wrap("AO VIVO".into(), bold_font(9.5), Color32::WHITE);
        let tr = Rect::from_min_size(pos2(x - g.size().x - 10.0, rect.center().y - 8.0), vec2(g.size().x + 10.0, 16.0));
        p.rect_filled(tr, CornerRadius::same(4), live_color(ui.ctx()));
        p.galley(pos2(tr.left() + 5.0, tr.center().y - g.size().y / 2.0), g, Color32::WHITE);
        x = tr.left() - 4.0;
    }
    let left = rect.left() + 58.0;
    let color = if hot || talking { TEXT } else { MUTED };
    let g = elided(ui, &faces::shown(&m.name), FontId::proportional(14.0), color, x - left - 4.0);
    p.galley(pos2(left, rect.center().y - g.size().y / 2.0), g, color);
    resp
}

/// Texto do "jogando": o do bot de música vem com "♪ " na frente (para a web); aqui vai a nota.
fn activity_text<'a>(name: &str, a: &'a Activity) -> &'a str {
    if crate::music::is_bot(name) {
        a.name.trim_start_matches("♪ ")
    } else {
        &a.name
    }
}

/// "2:01:06" ou "12:03" desde `since` (tempo de jogo).
fn elapsed(since: i64) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
    let s = ((now - since) / 1000).max(0);
    let (h, m, sec) = (s / 3600, (s % 3600) / 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{sec:02}")
    } else {
        format!("{m}:{sec:02}")
    }
}

/// Botão da barra do canal que mostra/esconde a lista de pessoas.
pub(crate) fn members_toggle(ui: &mut Ui, core: &Core, bar: Rect) {
    let on = core.prefs.lock().unwrap().members;
    let r = Rect::from_center_size(pos2(bar.right() - 30.0, bar.center().y), vec2(34.0, 34.0));
    let tip = if on { "Esconder a lista de pessoas" } else { "Mostrar a lista de pessoas" };
    if ui.place(r, IconBtn::new(Icon::Users, tip).size(34.0, 20.0)).clicked() {
        core.update_prefs(move |p| p.members = !on, false);
    }
}

/// Campo de busca na barra do canal de texto (Enter busca, Esc limpa).
pub(crate) fn search_box(ui: &mut Ui, core: &Core, st: &mut chat::ChatState, channel: i64, bar: Rect) {
    if st.search_text.0 != channel {
        st.search_text = (channel, String::new());
    }
    let id = Id::unique(("busca", channel));
    let focused = ui.memory(|m| m.has_focus(id));
    let filled = !st.search_text.1.is_empty();
    let w = if focused || filled { 250.0 } else { 180.0 };
    let r = Rect::from_min_size(pos2(bar.right() - 96.0 - w, bar.center().y - 16.0), vec2(w, 32.0));
    let p = ui.painter();
    p.rect_filled(r, CornerRadius::same(8), BG2);
    p.rect_stroke(r, CornerRadius::same(8), Stroke::new(1.0, if focused || filled { ACCENT } else { LINE }), StrokeKind::Inside);
    let edit_rect = Rect::from_min_max(r.min + vec2(10.0, 0.0), r.max - vec2(30.0, 0.0));
    let edit = ui.place(
        edit_rect,
        egui::TextEdit::singleline(&mut st.search_text.1).id(id).hint_text(RichText::new("Buscar").color(FAINT)).frame(egui::Frame::NONE).font(FontId::proportional(14.0)).char_limit(200).align(egui::Align2::LEFT_CENTER),
    );
    let icon_rect = Rect::from_center_size(pos2(r.right() - 16.0, r.center().y), vec2(22.0, 22.0));
    if filled {
        if ui.place(icon_rect, IconBtn::new(Icon::X, "Limpar").size(22.0, 13.0)).clicked() {
            st.search_text.1.clear();
            core.store.lock().unwrap().search = None;
        }
    } else {
        icons::paint(ui.painter(), icon_rect.shrink(3.0), Icon::Search, FAINT);
    }
    if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
        core.search(channel, st.search_text.1.clone(), false);
    }
    if edit.has_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        st.search_text.1.clear();
        core.store.lock().unwrap().search = None;
        edit.surrender_focus();
    }
}

/// Sem acento e minúsculo (para destacar o que a busca achou).
fn fold(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ã' | 'ä' | 'Á' | 'À' | 'Â' | 'Ã' | 'Ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' | 'É' | 'È' | 'Ê' | 'Ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' | 'Í' | 'Ì' | 'Î' | 'Ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' | 'Ó' | 'Ò' | 'Ô' | 'Õ' | 'Ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' | 'Ú' | 'Ù' | 'Û' | 'Ü' => 'u',
            'ç' | 'Ç' => 'c',
            c => c.to_lowercase().next().unwrap_or(c),
        })
        .collect()
}

/// Texto do resultado com as palavras achadas destacadas.
fn marked(text: &str, q: &str, width: f32) -> egui::text::LayoutJob {
    let terms: Vec<String> = q.split_whitespace().map(fold).filter(|t| !t.is_empty()).collect();
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = width;
    job.wrap.max_rows = 4;
    let normal = egui::TextFormat { font_id: FontId::proportional(13.5), color: TEXT, ..Default::default() };
    let hit = egui::TextFormat { background: WARN.linear_multiply(0.3), ..normal.clone() };
    let mut word = String::new();
    let flush = |job: &mut egui::text::LayoutJob, word: &mut String| {
        if !word.is_empty() {
            let f = fold(word);
            let fmt = if terms.iter().any(|t| f.starts_with(t.as_str())) { hit.clone() } else { normal.clone() };
            job.append(word, 0.0, fmt);
            word.clear();
        }
    };
    for c in text.chars() {
        if c.is_alphanumeric() {
            word.push(c);
        } else {
            flush(&mut job, &mut word);
            job.append(&c.to_string(), 0.0, normal.clone());
        }
    }
    flush(&mut job, &mut word);
    job
}

/// Cartão de uma tela (monitor) no seletor.
fn source_card(ui: &mut Ui, s: &screen::SourceInfo, selected: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(160.0, 92.0), Sense::click());
    let hot = resp.hovered();
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(10), if selected { ACCENT.linear_multiply(0.14) } else if hot { PANEL2 } else { BG });
    p.rect_stroke(rect, CornerRadius::same(10), Stroke::new(if selected { 2.0 } else { 1.0 }, if selected { ACCENT } else if hot { LINE2 } else { LINE }), StrokeKind::Inside);
    icons::paint(p, Rect::from_center_size(pos2(rect.center().x, rect.top() + 30.0), vec2(28.0, 28.0)), Icon::Screen, if selected { ACCENT2 } else { MUTED });
    p.text(pos2(rect.center().x, rect.top() + 58.0), Align2::CENTER_CENTER, &s.label, bold_font(14.0), TEXT);
    p.text(pos2(rect.center().x, rect.top() + 76.0), Align2::CENTER_CENTER, &s.detail, FontId::proportional(12.0), MUTED);
    resp
}

/// Linha de uma janela no seletor.
fn window_row(ui: &mut Ui, s: &screen::SourceInfo, selected: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 36.0), Sense::click());
    let hot = resp.hovered();
    let p = ui.painter();
    if selected {
        p.rect_filled(rect, CornerRadius::same(7), ACCENT.linear_multiply(0.16));
        p.rect_stroke(rect, CornerRadius::same(7), Stroke::new(1.0, ACCENT), StrokeKind::Inside);
    } else if hot {
        p.rect_filled(rect, CornerRadius::same(7), PANEL2);
    }
    icons::paint(p, Rect::from_center_size(pos2(rect.left() + 20.0, rect.center().y), vec2(17.0, 17.0)), Icon::Window, if selected { ACCENT2 } else { MUTED });
    let g = elided(ui, &s.label, FontId::proportional(14.0), TEXT, rect.width() - 48.0);
    p.galley(pos2(rect.left() + 38.0, rect.center().y - g.size().y / 2.0), g, TEXT);
    resp
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        // fechar (X) só esconde: o Concord fica na bandeja, ainda na voz
        #[cfg(windows)]
        if ctx.input(|i| i.viewport().close_requested()) && crate::tray::active() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            crate::tray::hide_main();
        }
        {
            let v = self.core.voice.ui.lock().unwrap();
            let ch = if v.status != Status::Idle { v.channel.unwrap_or(0) } else { 0 };
            crate::gpu::VOICE_CHANNEL.store(ch, std::sync::atomic::Ordering::Relaxed);
        }
        let has_me = self.core.store.lock().unwrap().me.is_some();
        if !has_me {
            self.login(ui);
            self.toasts(&ctx);
            return;
        }
        self.update_title(&ctx);

        // tela de alguém em tela cheia
        if let Some(user) = self.fullscreen.clone() {
            if room::fullscreen(ui, &self.core, &user) {
                self.fullscreen = None;
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
            }
            return;
        }

        // a confirmação vem antes das outras janelas (fica com o Esc) e é desenhada por cima
        self.confirm(&ctx);
        self.sidebar(ui);
        let current = {
            let s = self.core.store.lock().unwrap();
            s.current.and_then(|id| s.channel(id).cloned())
        };
        let (update, updating, offline) = {
            let s = self.core.store.lock().unwrap();
            (s.update.clone(), s.updating, s.phase == Phase::Offline)
        };
        self.right_panel(ui, current.as_ref().map(|c| c.id));
        egui::CentralPanel::default().frame(egui::Frame::NONE.fill(BG)).show(ui, |ui| {
            if let Some(v) = update {
                egui::Frame::NONE.fill(ACCENT.linear_multiply(0.22)).inner_margin(Margin::symmetric(16, 6)).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        icon(ui, Icon::Download, 16.0, ACCENT2);
                        ui.label(RichText::new(format!("Versão {v} disponível")).size(14.0));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| match updating {
                            Some(f) => {
                                ui.add(egui::ProgressBar::new(f).desired_width(160.0).desired_height(8.0).fill(ACCENT));
                                ui.label(small("Baixando…"));
                            }
                            None => {
                                if ui.add(Btn::primary("Atualizar").small()).clicked() {
                                    self.core.install_update();
                                }
                            }
                        });
                    });
                });
            }
            if offline {
                egui::Frame::NONE.fill(WARN).inner_margin(Margin::symmetric(10, 4)).show(ui, |ui| {
                    ui.vertical_centered(|ui| ui.label(RichText::new("Reconectando ao servidor…").color(Color32::BLACK).size(13.5)));
                });
            }
            match current {
                Some(c) if c.kind == ChannelKind::Text => {
                    chat::show(ui, &self.core, &self.images, &mut self.chat, &c, &mut self.confirm);
                    if let Some(p) = self.chat.open_profile.take() {
                        self.profile = Some(p);
                    }
                }
                Some(c) => {
                    let mut menu = None;
                    if let Some(user) = room::show(ui, &self.core, &c, &mut menu) {
                        self.fullscreen = Some(user);
                        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(true));
                    }
                    if let Some((name, pos)) = menu {
                        self.member_menu = Some(MemberMenu { name, channel: c.id, pos });
                    }
                }
                None => {
                    ui.centered_and_justified(|ui| ui.label(muted("Nenhum canal disponível para você.")));
                }
            }
        });

        self.member_menu(&ctx);
        self.profile_card(&ctx);
        self.channel_windows(&ctx);
        self.picker(&ctx);
        // quem está sendo arrastado para outro canal de voz acompanha o mouse
        if let (Some(d), Some(pos)) = (egui::DragAndDrop::payload::<MoveDrag>(&ctx), ctx.pointer_latest_pos()) {
            let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, Id::unique("arrastando")));
            let g = p.layout_no_wrap(faces::shown(&d.name), bold_font(13.5), TEXT);
            let r = Rect::from_min_size(pos + vec2(14.0, 6.0), g.size() + vec2(20.0, 12.0));
            p.rect_filled(r, CornerRadius::same(8), PANEL2);
            p.rect_stroke(r, CornerRadius::same(8), Stroke::new(1.0, ACCENT), StrokeKind::Inside);
            p.galley(r.min + vec2(10.0, 6.0), g, TEXT);
        }
        if let Some(i) = &mut self.invites {
            if !i.show(&ctx, &self.core) {
                self.invites = None;
            }
        }
        if let Some(s) = &mut self.settings {
            if !s.show(&ctx, &self.core) {
                self.settings = None;
            }
        }
        if let Some(a) = &mut self.admin {
            if !a.show(&ctx, &self.core, &mut self.confirm) {
                self.admin = None;
            }
        }
        self.toasts(&ctx);
    }
}

#[cfg(test)]
mod tests {
    //! Monta todas as telas sem janela (egui em memória), com mouse simulado: pega pânico,
    //! conta errada de layout e asserção de depuração do egui.
    use super::*;
    use concord_shared::{Attachment, AttachmentKind, Channel, Me, Message, ScreenInfo};
    use egui::{Event, PointerButton, Pos2};
    use std::sync::Arc;

    fn run(ctx: &egui::Context, app: &mut App, events: Vec<Event>) {
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 760.0))), events, ..Default::default() };
        let mut frame = eframe::Frame::_new_kittest();
        let mut out = ctx.run_ui(input, |ui| eframe::App::ui(app, ui, &mut frame));
        let _ = ctx.tessellate(std::mem::take(&mut out.shapes), out.pixels_per_point);
        out.drop_without_applying_deltas();
    }

    fn frames(ctx: &egui::Context, app: &mut App, n: usize) {
        for _ in 0..n {
            run(ctx, app, vec![]);
        }
    }

    fn click(x: f32, y: f32) -> Vec<Event> {
        let pos = pos2(x, y);
        let button = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Default::default() };
        vec![Event::PointerMoved(pos), button(true), button(false)]
    }

    /// Imagens do painel de música desenhadas pela placa de vídeo, sem abrir janela:
    /// CONCORD_SNAPSHOT_DIR=pasta cargo test music_snapshots -- --ignored
    #[test]
    #[ignore]
    fn music_snapshots() {
        use crate::music::*;
        use std::cell::RefCell;
        use std::rc::Rc;
        let Ok(dir) = std::env::var("CONCORD_SNAPSHOT_DIR") else { return };
        let home = std::env::temp_dir().join("concord-teste-imagens");
        let _ = std::fs::create_dir_all(&home);
        std::env::set_var("CONCORD_HOME", &home);
        std::env::set_var("CONCORD_SERVER", "http://127.0.0.1:9");
        // o app entra depois: ele precisa do contexto do próprio teste (texturas das capas)
        let slot: Rc<RefCell<Option<App>>> = Rc::default();
        let mut frame = eframe::Frame::_new_kittest();
        let mut first = true;
        let s2 = slot.clone();
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1280.0, 800.0)).wgpu().build_ui(move |ui| {
            if first {
                // o primeiro quadro só carrega as fontes (valem a partir do seguinte)
                first = false;
                widgets::setup_fonts(ui.ctx());
                widgets::setup_style(ui.ctx());
                return;
            }
            if let Some(app) = s2.borrow_mut().as_mut() {
                eframe::App::ui(app, ui, &mut frame);
            }
        });
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let core = Core::start(rt.handle().clone(), h.ctx.clone());
        *slot.borrow_mut() = Some(App::new(core.clone(), false));
        let me = Me { name: "gustavo".into(), admin: true, powers: power::ALL };
        let channel = |id, kind, name: &str| Channel { id, kind, name: name.into(), position: id, perms: perm::ALL, everyone: Some(perm::ALL), rules: Some(vec![]), created_by: None };
        let person = |name: &str, admin, activity: Option<&str>| Person { name: name.into(), online: true, admin, display: None, avatar: None, activity: activity.map(|a| Activity { name: a.into(), since: 1_790_000_000_000, icon: None }) };
        {
            let mut s = core.store.lock().unwrap();
            s.me = Some(me);
            s.phase = Phase::Online;
            s.channels = vec![channel(1, ChannelKind::Text, "geral"), channel(2, ChannelKind::Voice, "Sala")];
            s.people = vec![person("gustavo", true, None), person("ana", false, None), person("bia", false, Some("Valorant")), person("Escutify", false, Some("♪ Numb — Linkin Park"))];
            crate::ui::faces::sync(&s.people);
            s.logs.insert(1, crate::net::Log { list: Arc::new(vec![]), loading: false, complete: true });
            let member = |name: &str, deafened| VoiceMember { name: name.into(), muted: false, deafened, server_muted: false, can_speak: true, screen: None, screen_blocked: false, watching: vec![] };
            s.voice.insert(2, vec![member("gustavo", false), member("ana", false), member("Escutify", true)]);
            s.current = Some(1);
        }
        {
            let mut v = core.voice.ui.lock().unwrap();
            v.channel = Some(2);
            v.status = Status::Connected;
        }
        let cover = "https://yt3.googleusercontent.com/Rqh2HDAD-Fj1-oHYqVklPGklMHIV3r6SMPMZmFE3FlLiWeBBnP3SCESfgeNdzQ-DmpCIvOGE4J0hzVxa";
        let t = |id: &str, title: &str, artist: &str, d: u64| Track { id: id.into(), title: title.into(), artist: Some(artist.into()), duration_ms: Some(d), image: Some(format!("{cover}=w300-h300-s-l90-rj")), image_small: Some(format!("{cover}=w120-h120-s-l90-rj")) };
        let e = |n: i64, title: &str, artist: &str, by: &str| Entry { entry: n, track: t(&format!("yt_{n}"), title, artist, 200_000 + n as u64 * 7_000), by: by.into(), at: 0 };
        let state = |rev: i64, role: &str| State {
            rev,
            me: MeInfo { name: "gustavo".into(), role: role.into(), concord_admin: role == "admin" },
            bot: Some(BotInfo { name: "Escutify".into() }),
            channel: Some(2),
            host: Some(HostInfo { id: "x".into(), name: "ana".into() }),
            current: Some(Current { entry: 1, track: t("yt_1", "Numb", "Linkin Park", 188_000), by: "ana".into(), position_ms: 71_000, paused: false }),
            queue: vec![e(2, "Faint", "Linkin Park", "bia"), e(3, "Mr. Brightside", "The Killers", "gustavo"), e(4, "Uma música com o título enorme que não cabe no painel", "Artista", "ana")],
            error: None,
        };
        let m = Music::get(&core);
        core.update_prefs(|p| p.music = true, false);
        let shoot = |h: &mut egui_kittest::Harness<'_>, name: &str| {
            // capas vêm da internet: espera chegarem
            for _ in 0..50 {
                core.voice.ui.lock().unwrap().speaking.insert("Escutify".into());
                h.step();
                std::thread::sleep(std::time::Duration::from_millis(40));
            }
            let img = h.render().expect("desenhar");
            img.save(format!("{dir}/{name}.png")).unwrap();
        };
        m.apply(state(1, "admin"));
        m.ui().search = SearchBox { q: "linkin park".into(), results: vec![t("yt_9", "In the End", "Linkin Park", 216_000), t("yt_8", "Papercut", "Linkin Park", 184_000), t("yt_7", "Breaking the Habit", "Linkin Park", 196_000)], loading: false, error: None };
        shoot(&mut h, "1-tocando-admin");
        m.ui().search = SearchBox::default();
        core.store.lock().unwrap().current = Some(2);
        shoot(&mut h, "2-sala-de-voz");
        m.apply(state(2, "listener"));
        core.store.lock().unwrap().current = Some(1);
        shoot(&mut h, "3-ouvinte");
        m.apply(state(3, "admin"));
        m.ui().roles = Some(vec![Role { name: "ana".into(), role: "dj".into() }, Role { name: "bia".into(), role: "admin".into() }]);
        slot.borrow_mut().as_mut().unwrap().music.roles = true;
        shoot(&mut h, "4-acessos");
        slot.borrow_mut().as_mut().unwrap().music.roles = false;
        let mut paused = state(4, "dj");
        paused.current.as_mut().unwrap().paused = true;
        paused.host = None;
        m.apply(paused);
        shoot(&mut h, "5-pausa-sem-anfitriao");
        drop(h);
    }

    #[test]
    fn every_screen_draws() {
        let dir = std::env::temp_dir().join("concord-teste-interface");
        let _ = std::fs::create_dir_all(&dir);
        // nada de chave salva nem servidor de verdade
        std::env::set_var("CONCORD_HOME", &dir);
        std::env::set_var("CONCORD_SERVER", "http://127.0.0.1:9");
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let ctx = egui::Context::default();
        widgets::setup_fonts(&ctx);
        widgets::setup_style(&ctx);
        let core = Core::start(rt.handle().clone(), ctx.clone());
        let mut app = App::new(core.clone(), false);

        // tela de entrar
        frames(&ctx, &mut app, 3);

        let me = Me { name: "gustavo".into(), admin: true, powers: power::ALL };
        let channel = |id, kind, name: &str| Channel { id, kind, name: name.into(), position: id, perms: perm::ALL, everyone: Some(perm::ALL), rules: Some(vec![]), created_by: None };
        let at = 1_790_000_000_000;
        let msg = |id, author: &str, content: &str, attachments| Message { id, channel: 1, author: author.into(), content: content.into(), at: at + id * 1000, edited: None, attachments };
        let file = |id, kind, name: &str| Attachment { id, kind, name: name.into(), size: 123_456, width: Some(1280), height: Some(720), thumb: false, mime: String::new() };
        {
            let mut s = core.store.lock().unwrap();
            s.me = Some(me);
            s.phase = Phase::Online;
            s.channels = vec![channel(1, ChannelKind::Text, "geral"), channel(2, ChannelKind::Voice, "Sala"), channel(3, ChannelKind::Text, "um canal com nome bem comprido demais")];
            let mut list = vec![msg(1, "teste", "Bom dia! https://concord.cutwise.site", vec![]), msg(2, "teste", "linha 1\nlinha 2", vec![file(1, AttachmentKind::Image, "foto.png")])];
            list.push(msg(3, "gustavo", "", vec![file(2, AttachmentKind::Video, "video.mp4"), file(3, AttachmentKind::File, "planilha com nome grande.xlsx")]));
            for i in 4..200 {
                list.push(msg(i, if i % 3 == 0 { "gustavo" } else { "teste" }, &"texto ".repeat((i % 40) as usize + 1), vec![]));
            }
            s.logs.insert(1, crate::net::Log { list: Arc::new(list), loading: false, complete: true });
            s.unread.insert(3, (0, 5));
            let member = |name: &str, screen| VoiceMember { name: name.into(), muted: name == "teste", deafened: false, server_muted: false, can_speak: true, screen, screen_blocked: name == "teste", watching: vec![] };
            s.voice.insert(2, vec![member("gustavo", None), member("teste", Some(ScreenInfo { quality: "720p30".into(), audio: true }))]);
            s.current = Some(1);
        }

        // chat: rolar, passar o mouse numa mensagem, abrir a barra de ações e apagar
        frames(&ctx, &mut app, 4);
        for y in [200.0, 400.0, 600.0, 650.0] {
            run(&ctx, &mut app, vec![Event::PointerMoved(pos2(700.0, y))]);
            run(&ctx, &mut app, vec![]);
        }
        run(&ctx, &mut app, vec![Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: vec2(0.0, 2000.0), phase: egui::TouchPhase::Move, modifiers: Default::default(), source: egui::MouseWheelSource::Wheel }]);
        frames(&ctx, &mut app, 3);
        app.confirm = Some(Confirm { title: "Apagar mensagem".into(), text: "Tem certeza?".into(), button: "Apagar".into(), action: Box::new(|_| {}) });
        frames(&ctx, &mut app, 2);
        run(&ctx, &mut app, click(10.0, 10.0));
        assert!(app.confirm.is_none(), "clique fora fecha a confirmação");

        // janelas
        app.settings = Some(settings::Settings::open(&core));
        frames(&ctx, &mut app, 3);
        run(&ctx, &mut app, vec![Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() }]);
        assert!(app.settings.is_none(), "Esc fecha os ajustes");
        let src = |source, label: &str, detail: &str| screen::SourceInfo { source, label: label.into(), detail: detail.into() };
        app.picker = Some(Picker { sources: vec![src(screen::Source::Monitor(1), "Tela 1", "1920×1080 · principal"), src(screen::Source::Window(2), "Uma janela com um título bem longo para cortar no fim", "")], selected: 1 });
        frames(&ctx, &mut app, 3);
        app.picker = None;
        app.admin = Some(admin::Admin::open(&core));
        frames(&ctx, &mut app, 3);
        app.admin = None;

        // música: o que toca, a fila (passar o mouse, arrastar), a busca e os acessos
        core.update_prefs(|p| p.music = true, false);
        {
            use crate::music::*;
            let t = |id: &str, title: &str| Track { id: id.into(), title: title.into(), artist: Some("Um artista com nome bem comprido".into()), duration_ms: Some(188_000), image: None, image_small: None };
            let e = |n: i64, title: &str| Entry { entry: n, track: t(&format!("yt_{n}"), title), by: "teste".into(), at: 0 };
            let m = Music::get(&core);
            let mut u = m.ui();
            u.state = Some(State {
                rev: 1,
                me: MeInfo { name: "gustavo".into(), role: "admin".into(), concord_admin: true },
                bot: Some(BotInfo { name: "Escutify".into() }),
                channel: Some(2),
                host: Some(HostInfo { id: "x".into(), name: "teste".into() }),
                current: Some(Current { entry: 1, track: t("yt_1", "Numb"), by: "teste".into(), position_ms: 42_000, paused: false }),
                queue: vec![e(2, "Faint"), e(3, "Uma música com o título enorme que não cabe no painel"), e(4, "In the End")],
                error: None,
            });
            u.at = Some(Instant::now());
            u.search = SearchBox { q: "linkin".into(), results: vec![t("yt_9", "Numb"), t("yt_8", "Papercut")], loading: false, error: None };
        }
        frames(&ctx, &mut app, 3);
        for y in [300.0, 420.0, 520.0, 600.0, 660.0] {
            run(&ctx, &mut app, vec![Event::PointerMoved(pos2(1000.0, y))]);
        }
        let press = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Default::default() };
        run(&ctx, &mut app, vec![Event::PointerMoved(pos2(1000.0, 600.0)), press(pos2(1000.0, 600.0), true)]);
        for y in [590.0, 560.0, 520.0, 480.0] {
            run(&ctx, &mut app, vec![Event::PointerMoved(pos2(1000.0, y))]);
        }
        run(&ctx, &mut app, vec![press(pos2(1000.0, 480.0), false)]);
        frames(&ctx, &mut app, 2);
        app.music.roles = true;
        frames(&ctx, &mut app, 3);
        app.music.roles = false;
        crate::music::Music::get(&core).ui().state.as_mut().unwrap().current = None;
        frames(&ctx, &mut app, 2);
        core.update_prefs(|p| p.music = false, false);

        // sala de voz, assistindo a tela de alguém (quadro de vídeo de verdade no slot)
        core.store.lock().unwrap().current = Some(2);
        let slot = crate::media::decode::VideoSlot::new();
        slot.publish(&mut Some(crate::media::encode::Nv12::new(1280, 720)), 60.0);
        {
            let mut v = core.voice.ui.lock().unwrap();
            v.channel = Some(2);
            v.status = Status::Connected;
            v.watching = vec!["teste".into()];
            v.screens.insert("teste".into(), slot);
        }
        frames(&ctx, &mut app, 3);
        run(&ctx, &mut app, vec![Event::PointerMoved(pos2(700.0, 300.0))]);
        frames(&ctx, &mut app, 2);
        app.member_menu = Some(MemberMenu { name: "teste".into(), channel: 2, pos: pos2(500.0, 600.0) });
        frames(&ctx, &mut app, 3);
        app.fullscreen = Some("teste".into());
        frames(&ctx, &mut app, 3);
    }
}
