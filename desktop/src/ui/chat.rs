//! Canal de texto: histórico (carrega mais ao subir), anexos, ações de cada mensagem (editar,
//! copiar, apagar) e o campo de mensagem.
//!
//! A lista guarda a altura de cada mensagem já desenhada: fora da tela, a mensagem só reserva o
//! espaço, sem montar texto nem imagem. Canal com histórico longo não pesa.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::atomic::Ordering;
use std::sync::Arc;

use concord_shared::{perm, Attachment, AttachmentKind, Channel, Message};
use egui::{pos2, vec2, Align2, Color32, CornerRadius, FontId, Id, Margin, Rect, RichText, Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2};
use serde_json::json;

use super::widgets::*;
use super::Confirm;
use crate::net::{Core, Upload};

#[derive(Default)]
pub struct ChatState {
    drafts: HashMap<i64, String>,
    pending: HashMap<i64, Vec<Arc<Upload>>>,
    editing: Option<(i64, String)>,
    viewer: Option<Attachment>,
    /// (canal, primeira mensagem antes de carregar, altura do conteúdo, posição)
    anchor: Option<(i64, i64, f32, f32)>,
    jump_to: Option<f32>,
    /// mensagem → (largura, versão, altura) da última vez que foi desenhada
    heights: HashMap<i64, (f32, u64, f32)>,
    /// mensagem com a barra de ações aberta e onde a barra estava (quadro anterior)
    hot: Option<(i64, Rect)>,
    /// mensagem para onde pular (resultado da busca): carrega o histórico até ela
    pub find: Option<i64>,
    /// mensagem que pisca depois do pulo
    flash: Option<(i64, std::time::Instant)>,
    /// texto do campo de busca (e de que canal ele é)
    pub search_text: (i64, String),
    /// clicaram no nome/foto de alguém: abre o cartão de perfil
    pub open_profile: Option<(String, egui::Pos2)>,
}

fn fit(w: Option<u32>, h: Option<u32>, max_w: f32, max_h: f32) -> Vec2 {
    match (w, h) {
        (Some(w), Some(h)) if w > 0 && h > 0 => {
            let s = (max_w / w as f32).min(max_h / h as f32).min(1.0);
            vec2((w as f32 * s).max(40.0), (h as f32 * s).max(40.0))
        }
        _ => vec2(max_w, max_w * 9.0 / 16.0),
    }
}

/// O que muda a altura de uma mensagem desenhada.
fn version_of(m: &Message, head: bool, editing: bool) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (&m.content, &m.edited, m.attachments.len(), head, editing).hash(&mut h);
    for a in &m.attachments {
        (a.id, a.thumb).hash(&mut h);
    }
    h.finish()
}

/// Barra do topo (52 px, como a da web), com ícone e nome. Devolve o retângulo da barra
/// (os botões da direita vão por cima dela).
pub fn topbar(ui: &mut Ui, i: Icon, name: &str, extra: Option<String>) -> Rect {
    // a linha de baixo fica dentro dos 52 px, na mesma altura da linha da lateral
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), TOPBAR), Sense::hover());
    let p = ui.painter();
    p.rect_filled(Rect::from_min_max(pos2(rect.left(), rect.bottom() - 1.0), rect.max), CornerRadius::ZERO, LINE);
    super::icons::paint(p, Rect::from_center_size(pos2(rect.left() + 28.0, rect.center().y), vec2(20.0, 20.0)), i, FAINT);
    let g = elided(ui, name, bold_font(16.0), TEXT, rect.width() - 200.0);
    let x = rect.left() + 46.0 + g.size().x;
    p.galley(pos2(rect.left() + 46.0, rect.center().y - g.size().y / 2.0), g, TEXT);
    if let Some(e) = extra {
        p.text(pos2(x + 12.0, rect.center().y + 1.0), Align2::LEFT_CENTER, e, FontId::proportional(13.0), MUTED);
    }
    rect
}

pub fn show(ui: &mut Ui, core: &Core, images: &Images, st: &mut ChatState, channel: &Channel, confirm: &mut Option<Confirm>) {
    let id = channel.id;
    let (list, loading, complete, me) = {
        let s = core.store.lock().unwrap();
        let log = s.logs.get(&id);
        (
            log.map(|l| l.list.clone()).unwrap_or_default(),
            log.is_none_or(|l| l.loading),
            log.is_some_and(|l| l.complete),
            s.me.as_ref().map(|m| m.name.clone()).unwrap_or_default(),
        )
    };
    if !core.store.lock().unwrap().logs.contains_key(&id) {
        core.select(id);
    }
    if ui.input(|i| i.focused) {
        core.mark_read(id);
    }
    let can_send = perm::has(channel.perms, perm::SEND);
    let can_attach = perm::has(channel.perms, perm::ATTACH);
    let can_mod = perm::has(channel.perms, perm::MODERATE);

    let bar = topbar(ui, Icon::Hash, &channel.name, None);
    super::members_toggle(ui, core, bar);
    super::music::toggle(ui, core, bar);
    super::search_box(ui, core, st, id, bar);
    // pulo para um resultado da busca: carrega mensagens antigas até ela aparecer
    if let Some(target) = st.find {
        if !list.iter().any(|m| m.id == target) {
            if complete {
                st.find = None;
            } else if !loading {
                core.load_older(id);
            }
            st.anchor = None;
        }
    }

    // arrastar arquivos para a janela
    let dropped: Vec<std::path::PathBuf> = ui.ctx().input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect());
    let hovering = ui.ctx().input(|i| !i.raw.hovered_files.is_empty());
    if can_attach {
        for path in dropped {
            if let Some(u) = core.upload_file(id, path) {
                st.pending.entry(id).or_default().push(u);
            }
        }
    }

    egui::Panel::bottom(("composer", id)).frame(egui::Frame::NONE.inner_margin(Margin { left: 16, right: 16, top: 4, bottom: 16 })).show_separator_line(false).show(ui, |ui| {
        if can_send {
            composer(ui, core, st, channel, can_attach);
        } else {
            ui.horizontal(|ui| {
                ui.add_space(4.0);
                icon(ui, Icon::Lock, 16.0, FAINT);
                ui.label(muted("Você não tem permissão para mandar mensagens neste canal."));
            });
        }
    });

    let mut area = egui::ScrollArea::vertical().id_salt(("mensagens", id)).stick_to_bottom(true).auto_shrink([false, false]);
    if let Some(y) = st.jump_to.take() {
        area = area.vertical_scroll_offset(y);
    }
    let pointer = ui.ctx().pointer_hover_pos();
    // o mouse está na barra de ações da mensagem de cima: ela continua aberta
    let sticky = st.hot.filter(|(_, r)| pointer.is_some_and(|p| r.contains(p))).map(|(id, _)| id);
    let mut new_hot = None;
    let out = area.show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.add_space(8.0);
        if complete {
            channel_start(ui, &channel.name);
        }
        if loading {
            ui.add_space(8.0);
            ui.vertical_centered(|ui| spinner(ui, 22.0));
            ui.add_space(8.0);
        }
        let width = ui.available_width();
        let visible = ui.clip_rect().expand(400.0);
        for (i, m) in list.iter().enumerate() {
            if st.find == Some(m.id) {
                // desenha a partir daqui e centraliza a mensagem
                let top = ui.cursor().min;
                let prev = i.checked_sub(1).map(|j| &list[j]);
                let head = prev.is_none_or(|p| p.author != m.author || m.at - p.at > 7 * 60_000);
                st.flash = Some((m.id, std::time::Instant::now()));
                let ctx = Row { m, head, mine: m.author == me, can_mod, cached: None, sticky };
                let (h, _) = message(ui, core, images, st, confirm, ctx);
                ui.scroll_to_rect(Rect::from_min_size(top, vec2(width, h)), Some(egui::Align::Center));
                st.find = None;
                continue;
            }
            let prev = i.checked_sub(1).map(|j| &list[j]);
            let head = prev.is_none_or(|p| p.author != m.author || m.at - p.at > 7 * 60_000);
            let editing = st.editing.as_ref().is_some_and(|(e, _)| *e == m.id);
            let version = version_of(m, head, editing);
            let cached = st.heights.get(&m.id).filter(|(w, v, _)| (w - width).abs() < 0.5 && *v == version).map(|c| c.2);
            if let Some(h) = cached {
                let r = Rect::from_min_size(ui.cursor().min, vec2(width, h));
                if !visible.intersects(r) {
                    ui.allocate_space(vec2(width, h));
                    continue;
                }
            }
            let ctx = Row { m, head, mine: m.author == me, can_mod, cached, sticky };
            let (h, bar) = message(ui, core, images, st, confirm, ctx);
            st.heights.insert(m.id, (width, version, h));
            if let Some(b) = bar {
                new_hot = Some((m.id, b));
            }
        }
        ui.add_space(18.0);
    });
    st.hot = new_hot;

    // mantém na tela o que estava visível depois de carregar mensagens antigas
    let first = list.first().map(|m| m.id).unwrap_or(0);
    let (offset, height) = (out.state.clamped_offset().y, out.content_size.y);
    if let Some((ch, before, h, o)) = st.anchor {
        if ch != id {
            st.anchor = None;
        } else if before != first && !loading {
            st.jump_to = Some(o + (height - h));
            st.anchor = None;
            ui.ctx().request_repaint();
        }
    }
    if offset < 120.0 && !loading && !complete && st.anchor.is_none() && st.find.is_none() && !list.is_empty() {
        st.anchor = Some((id, first, height, offset));
        core.load_older(id);
    }

    if hovering && can_attach {
        let rect = ui.max_rect().shrink(10.0);
        ui.painter().rect_filled(rect, CornerRadius::same(14), ACCENT.linear_multiply(0.13));
        ui.painter().rect_stroke(rect, CornerRadius::same(14), Stroke::new(2.0, ACCENT), StrokeKind::Inside);
        ui.painter().text(rect.center(), Align2::CENTER_CENTER, format!("Solte para enviar em #{}", channel.name), bold_font(19.0), TEXT);
    }
    viewer(ui.ctx(), core, images, st);
}

fn channel_start(ui: &mut Ui, name: &str) {
    egui::Frame::NONE.inner_margin(Margin { left: 20, right: 20, top: 20, bottom: 14 }).show(ui, |ui| {
        let (r, _) = ui.allocate_exact_size(vec2(60.0, 60.0), Sense::hover());
        ui.painter().circle_filled(r.center(), 30.0, PANEL2);
        super::icons::paint(ui.painter(), Rect::from_center_size(r.center(), vec2(30.0, 30.0)), Icon::Hash, TEXT);
        ui.add_space(10.0);
        ui.label(bold(format!("Bem-vindo a #{name}")).size(24.0));
        ui.add_space(2.0);
        ui.label(muted("Este é o começo do canal."));
    });
}

struct Row<'a> {
    m: &'a Message,
    head: bool,
    mine: bool,
    can_mod: bool,
    /// altura do quadro anterior (para registrar o clique direito antes do conteúdo)
    cached: Option<f32>,
    sticky: Option<i64>,
}

enum Action {
    Edit,
    Copy,
    Delete,
}

/// Desenha uma mensagem. Devolve a altura ocupada e, se a barra de ações apareceu, onde ela está.
fn message(ui: &mut Ui, core: &Core, images: &Images, st: &mut ChatState, confirm: &mut Option<Confirm>, row: Row) -> (f32, Option<Rect>) {
    let Row { m, head, mine, can_mod, cached, sticky } = row;
    let width = ui.available_width();
    let top_left = ui.cursor().min;
    let editing = st.editing.as_ref().is_some_and(|(e, _)| *e == m.id);
    // fundo do hover e o clique direito vêm antes do conteúdo: links, imagens e botões dentro
    // da mensagem continuam ganhando o clique
    let bg = ui.painter().add(egui::Shape::Noop);
    let pre = cached.map(|h| ui.interact(Rect::from_min_size(top_left, vec2(width, h)), Id::unique(("mensagem", m.id)), Sense::click()));

    let mut action = None;
    let inner = ui.vertical(|ui| {
        ui.set_width(width);
        ui.add_space(if head { 14.0 } else { 1.0 });
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            ui.add_space(16.0);
            if head {
                let r = avatar(ui, &m.author, 38.0, false);
                if ui.interact(r.rect, Id::unique(("foto", m.id)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    st.open_profile = Some((m.author.clone(), r.rect.right_top() + vec2(8.0, 0.0)));
                }
            } else {
                ui.allocate_exact_size(vec2(38.0, 20.0), Sense::hover());
            }
            ui.add_space(14.0);
            let body_w = (width - 16.0 - 38.0 - 14.0 - 24.0).max(120.0);
            ui.vertical(|ui| {
                ui.set_width(body_w);
                ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
                if head {
                    let shown = super::faces::shown(&m.author);
                    let mut job = egui::text::LayoutJob::default();
                    job.append(&shown, 0.0, egui::TextFormat { font_id: bold_font(15.0), color: color_of(&m.author).gamma_multiply(1.35), ..Default::default() });
                    job.append(&when(m.at), 9.0, egui::TextFormat { font_id: FontId::proportional(12.0), color: FAINT, valign: egui::Align::BOTTOM, ..Default::default() });
                    let r = ui.label(job);
                    // só o nome abre o perfil (a hora não)
                    let name_w = ui.painter().layout_no_wrap(shown, bold_font(15.0), TEXT).size().x;
                    let name_rect = Rect::from_min_size(r.rect.min, vec2(name_w, r.rect.height()));
                    if ui.interact(name_rect, Id::unique(("autor", m.id)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        st.open_profile = Some((m.author.clone(), name_rect.right_top() + vec2(8.0, 0.0)));
                    }
                }
                if editing {
                    let (_, draft) = st.editing.as_mut().unwrap();
                    let r = ui.add(egui::TextEdit::multiline(draft).desired_rows(1).desired_width(f32::INFINITY).margin(Margin::symmetric(10, 8)).font(FontId::proportional(14.5)));
                    r.request_focus();
                    let enter = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
                    let esc = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
                    ui.label(RichText::new("Enter salva · Esc cancela").size(11.5).color(FAINT));
                    if enter {
                        let (id, text) = st.editing.take().unwrap();
                        if text.trim() != m.content.trim() {
                            core.act("PATCH", format!("/api/messages/{id}"), Some(json!({ "content": text.trim() })));
                        }
                    } else if esc {
                        st.editing = None;
                    }
                } else if !m.content.is_empty() {
                    rich_text(ui, &m.content, m.edited.is_some());
                }
                for a in &m.attachments {
                    ui.add_space(2.0);
                    attachment(ui, core, images, st, a);
                }
            });
        });
        ui.add_space(3.0);
    });
    let bottom = inner.response.rect.bottom();
    let h = bottom - top_left.y;
    let rect = Rect::from_min_max(pos2(top_left.x, top_left.y + if head { 11.0 } else { 0.0 }), pos2(top_left.x + width, bottom));
    let hot = !editing
        && match sticky {
            Some(s) => s == m.id,
            None => ui.rect_contains_pointer(rect),
        };
    let mut bar = None;
    if let Some((id, at)) = st.flash {
        let t = at.elapsed().as_secs_f32();
        if id == m.id && t < 2.4 {
            let a = if t < 0.6 { 1.0 } else { 1.0 - (t - 0.6) / 1.8 };
            ui.painter().set(bg, egui::Shape::rect_filled(rect, CornerRadius::ZERO, ACCENT.linear_multiply(0.2 * a)));
            ui.ctx().request_repaint();
        }
    }
    if hot {
        ui.painter().set(bg, egui::Shape::rect_filled(rect, CornerRadius::ZERO, Color32::from_white_alpha(5)));
        if !head {
            ui.painter().text(pos2(top_left.x + 54.0, rect.top() + 11.0), Align2::RIGHT_CENTER, time_of(m.at), FontId::proportional(11.0), FAINT);
        }
        // barra de ações no canto (como na web)
        let mut items: Vec<(Icon, &str, Tone, Action)> = vec![];
        if mine {
            items.push((Icon::Edit, "Editar", Tone::Normal, Action::Edit));
        }
        if !m.content.is_empty() {
            items.push((Icon::Copy, "Copiar texto", Tone::Normal, Action::Copy));
        }
        if mine || can_mod {
            items.push((Icon::Trash, if mine { "Apagar (Shift: sem perguntar)" } else { "Apagar (moderação)" }, Tone::Danger, Action::Delete));
        }
        if !items.is_empty() {
            let w = items.len() as f32 * 30.0 + 8.0;
            let y = (rect.top() - 16.0).max(ui.clip_rect().top() + 2.0);
            let tr = Rect::from_min_size(pos2(rect.right() - 24.0 - w, y), vec2(w, 36.0));
            ui.painter().rect_filled(tr, CornerRadius::same(8), PANEL);
            ui.painter().rect_stroke(tr, CornerRadius::same(8), Stroke::new(1.0, LINE), StrokeKind::Inside);
            // a barra flutua por cima: um Ui filho que não ocupa espaço no layout (com
            // scope_builder ela "ocupava" o espaço acima da mensagem e as mensagens seguintes
            // subiam, uma por cima da outra)
            let mut bar_ui = ui.new_child(UiBuilder::new().max_rect(tr.shrink2(vec2(4.0, 4.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
            bar_ui.spacing_mut().item_spacing.x = 2.0;
            for (i, tip, tone, act) in items {
                if bar_ui.add(IconBtn::new(i, tip).tone(tone).size(28.0, 17.0)).clicked() {
                    action = Some(act);
                }
            }
            bar = Some(tr);
        }
    }
    if let Some(r) = pre {
        r.context_menu(|ui| {
            ui.set_min_width(190.0);
            if mine && menu_item(ui, Icon::Edit, "Editar", false).clicked() {
                action = Some(Action::Edit);
                ui.close();
            }
            if !m.content.is_empty() && menu_item(ui, Icon::Copy, "Copiar texto", false).clicked() {
                action = Some(Action::Copy);
                ui.close();
            }
            if (mine || can_mod) && menu_item(ui, Icon::Trash, "Apagar mensagem", true).clicked() {
                action = Some(Action::Delete);
                ui.close();
            }
        });
    }
    match action {
        Some(Action::Edit) => st.editing = Some((m.id, m.content.clone())),
        Some(Action::Copy) => {
            ui.ctx().copy_text(m.content.clone());
            core.toast("Texto copiado", false);
        }
        Some(Action::Delete) => {
            let id = m.id;
            if ui.input(|i| i.modifiers.shift) {
                core.act("DELETE", format!("/api/messages/{id}"), None);
            } else {
                let preview: String = m.content.chars().take(140).collect();
                let files = match m.attachments.len() {
                    0 => String::new(),
                    1 => "\nO arquivo anexado também será apagado.".into(),
                    n => format!("\nOs {n} arquivos anexados também serão apagados."),
                };
                let quote = if preview.is_empty() { String::new() } else { format!("\n\n“{preview}{}”", if m.content.chars().count() > 140 { "…" } else { "" }) };
                *confirm = Some(Confirm {
                    title: "Apagar mensagem".into(),
                    text: format!("Tem certeza que quer apagar esta mensagem?{files}{quote}"),
                    button: "Apagar".into(),
                    action: Box::new(move |core| core.act("DELETE", format!("/api/messages/{id}"), None)),
                });
            }
        }
        None => {}
    }
    (h, bar)
}

fn save_as(core: &Core, a: &Attachment) {
    if let Some(path) = rfd::FileDialog::new().set_file_name(&a.name).save_file() {
        core.download(a.clone(), path);
    }
}

fn attachment(ui: &mut Ui, core: &Core, images: &Images, st: &mut ChatState, a: &Attachment) {
    let max_w = ui.available_width();
    match a.kind {
        AttachmentKind::Image => {
            let size = fit(a.width, a.height, 420.0f32.min(max_w), 320.0);
            let path = if a.thumb { format!("/api/attachments/{}/thumb", a.id) } else { format!("/api/attachments/{}/file", a.id) };
            let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
            if ui.is_rect_visible(rect) {
                match images.get(core, &path) {
                    Some((tex, _)) => egui::Image::new((tex, size)).corner_radius(8).paint_at(ui, rect),
                    None => {
                        ui.painter().rect_filled(rect, CornerRadius::same(8), PANEL);
                    }
                }
                if resp.hovered() {
                    ui.painter().rect_stroke(rect, CornerRadius::same(8), Stroke::new(1.0, LINE2), StrokeKind::Inside);
                }
            }
            if resp.on_hover_cursor(egui::CursorIcon::ZoomIn).clicked() {
                st.viewer = Some(a.clone());
            }
        }
        AttachmentKind::Video => {
            let size = fit(a.width, a.height, 480.0f32.min(max_w), 360.0);
            let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
            if ui.is_rect_visible(rect) {
                ui.painter().rect_filled(rect, CornerRadius::same(8), Color32::BLACK);
                if a.thumb {
                    if let Some((tex, _)) = images.get(core, &format!("/api/attachments/{}/thumb", a.id)) {
                        egui::Image::new((tex, size)).corner_radius(8).paint_at(ui, rect);
                    }
                }
                let c = rect.center();
                ui.painter().circle_filled(c, 26.0, if resp.hovered() { ACCENT } else { Color32::from_black_alpha(170) });
                let tri = vec![c + vec2(-7.0, -11.0), c + vec2(12.0, 0.0), c + vec2(-7.0, 11.0)];
                ui.painter().add(egui::Shape::convex_polygon(tri, Color32::WHITE, Stroke::NONE));
            }
            if resp.on_hover_text("Assistir o vídeo").clicked() {
                core.play_video(a.clone());
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let g = elided(ui, &a.name, FontId::proportional(13.0), TEXT, (size.x - 110.0).max(80.0));
                ui.label(g);
                ui.label(RichText::new(format_size(a.size)).size(12.5).color(FAINT));
                if ui.add(IconBtn::new(Icon::Download, "Baixar").size(24.0, 15.0)).clicked() {
                    save_as(core, a);
                }
            });
        }
        AttachmentKind::File => {
            let w = 340.0f32.min(max_w);
            let (rect, resp) = ui.allocate_exact_size(vec2(w, 58.0), Sense::click());
            let hot = resp.hovered();
            let p = ui.painter();
            p.rect_filled(rect, CornerRadius::same(10), PANEL);
            p.rect_stroke(rect, CornerRadius::same(10), Stroke::new(1.0, if hot { ACCENT } else { LINE }), StrokeKind::Inside);
            super::icons::paint(p, Rect::from_center_size(pos2(rect.left() + 28.0, rect.center().y), vec2(28.0, 28.0)), Icon::File, MUTED);
            let g = elided(ui, &a.name, bold_font(14.0), TEXT, w - 100.0);
            p.galley(pos2(rect.left() + 52.0, rect.top() + 10.0), g, TEXT);
            p.text(pos2(rect.left() + 52.0, rect.top() + 32.0), Align2::LEFT_TOP, format_size(a.size), FontId::proportional(12.5), MUTED);
            super::icons::paint(p, Rect::from_center_size(pos2(rect.right() - 24.0, rect.center().y), vec2(18.0, 18.0)), Icon::Download, if hot { TEXT } else { MUTED });
            if resp.on_hover_text("Baixar").clicked() {
                save_as(core, a);
            }
        }
    }
}

fn viewer(ctx: &egui::Context, core: &Core, images: &Images, st: &mut ChatState) {
    let Some(a) = st.viewer.clone() else { return };
    let screen = ctx.content_rect();
    let mut close = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    egui::Area::new(Id::unique("visualizador")).order(egui::Order::Foreground).fixed_pos(screen.min).show(ctx, |ui| {
        let (rect, bg) = ui.allocate_exact_size(screen.size(), Sense::click());
        ui.painter().rect_filled(rect, CornerRadius::ZERO, Color32::from_black_alpha(225));
        let area = Rect::from_min_max(rect.min + vec2(40.0, 32.0), rect.max - vec2(40.0, 84.0));
        let mut image_rect = Rect::NOTHING;
        match images.get(core, &format!("/api/attachments/{}/file", a.id)) {
            Some((tex, [w, h])) => {
                let s = (area.width() / w as f32).min(area.height() / h as f32).min(1.0);
                image_rect = Rect::from_center_size(area.center(), vec2(w as f32 * s, h as f32 * s));
                egui::Image::new((tex, image_rect.size())).corner_radius(6).paint_at(ui, image_rect);
            }
            None => {
                ui.scope_builder(UiBuilder::new().max_rect(Rect::from_center_size(area.center(), vec2(32.0, 32.0))), |ui| spinner(ui, 28.0));
            }
        }
        let bar = Rect::from_min_max(pos2(area.left(), rect.bottom() - 64.0), pos2(area.right(), rect.bottom() - 20.0));
        ui.scope_builder(UiBuilder::new().max_rect(bar).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
            ui.label(bold(&a.name));
            ui.label(muted(format_size(a.size)).size(13.0));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add(Btn::secondary("Fechar").icon(Icon::X)).clicked() {
                    close = true;
                }
                if ui.add(Btn::secondary("Baixar original").icon(Icon::Download)).clicked() {
                    save_as(core, &a);
                }
            });
        });
        if bg.clicked() && !bg.interact_pointer_pos().is_some_and(|p| image_rect.contains(p)) {
            close = true;
        }
    });
    if close {
        st.viewer = None;
    }
}

fn composer(ui: &mut Ui, core: &Core, st: &mut ChatState, channel: &Channel, can_attach: bool) {
    let id = channel.id;
    // arquivos em envio / prontos
    let pending = st.pending.entry(id).or_default().clone();
    if !pending.is_empty() {
        let mut remove = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            for (i, u) in pending.iter().enumerate() {
                let (rect, _) = ui.allocate_exact_size(vec2(132.0, 76.0), Sense::hover());
                let result = u.result.lock().unwrap().clone();
                let failed = matches!(result, Some(Err(_)));
                let p = ui.painter();
                p.rect_filled(rect, CornerRadius::same(10), PANEL);
                p.rect_stroke(rect, CornerRadius::same(10), Stroke::new(1.0, if failed { DANGER } else { LINE }), StrokeKind::Inside);
                let (icon_i, icon_c) = match &result {
                    Some(Ok(_)) => (Icon::Check, OK),
                    Some(Err(_)) => (Icon::X, DANGER),
                    None => (Icon::File, MUTED),
                };
                super::icons::paint(p, Rect::from_center_size(pos2(rect.center().x, rect.top() + 24.0), vec2(24.0, 24.0)), icon_i, icon_c);
                let g = elided(ui, &u.name, FontId::proportional(12.0), TEXT, rect.width() - 16.0);
                p.galley(pos2(rect.center().x - g.size().x / 2.0, rect.top() + 44.0), g, TEXT);
                let sub = match &result {
                    Some(Ok(_)) => format_size(u.size),
                    Some(Err(_)) => "falhou".into(),
                    None => format!("{:.0}%", u.sent.load(Ordering::Relaxed) as f32 / u.size.max(1) as f32 * 100.0),
                };
                p.text(pos2(rect.center().x, rect.top() + 64.0), Align2::CENTER_CENTER, sub, FontId::proportional(11.0), if failed { DANGER } else { FAINT });
                if result.is_none() {
                    let f = (u.sent.load(Ordering::Relaxed) as f32 / u.size.max(1) as f32).clamp(0.0, 1.0);
                    let bar = Rect::from_min_size(pos2(rect.left() + 1.0, rect.bottom() - 4.0), vec2((rect.width() - 2.0) * f, 3.0));
                    p.rect_filled(bar, CornerRadius::same(2), ACCENT);
                }
                let x = Rect::from_min_size(pos2(rect.right() - 26.0, rect.top() + 4.0), vec2(22.0, 22.0));
                if ui.place(x, IconBtn::new(Icon::X, "Tirar desta mensagem").size(22.0, 13.0)).clicked() {
                    remove = Some(i);
                }
            }
        });
        if let Some(i) = remove {
            st.pending.get_mut(&id).unwrap().remove(i);
        }
        ui.add_space(8.0);
    }

    let edit_id = Id::unique(("campo", id));
    let focused = ui.memory(|m| m.has_focus(edit_id));
    // Enter envia; Shift+Enter quebra linha
    let send_now = focused && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
    // Ctrl+V com imagem na área de transferência
    let paste = focused && ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Paste(_)) || matches!(e, egui::Event::Key { key: egui::Key::V, pressed: true, modifiers, .. } if modifiers.command)));
    if paste && can_attach {
        if let Some(png) = clipboard_image() {
            let name = format!("colado-{}.png", chrono::Local::now().format("%Y%m%d-%H%M%S"));
            let u = core.upload_bytes(id, name, png);
            st.pending.entry(id).or_default().push(u);
        }
    }

    let mut send = send_now;
    egui::Frame::NONE
        .fill(PANEL)
        .stroke(Stroke::new(1.0, if focused { ACCENT.linear_multiply(0.7) } else { LINE }))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(6))
        .show(ui, |ui| {
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Max), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if can_attach && ui.add(IconBtn::new(Icon::Plus, "Enviar arquivo (ou arraste para a janela, ou Ctrl+V)").size(34.0, 21.0)).clicked() {
                    if let Some(paths) = rfd::FileDialog::new().pick_files() {
                        for p in paths.into_iter().take(10) {
                            if let Some(u) = core.upload_file(id, p) {
                                st.pending.entry(id).or_default().push(u);
                            }
                        }
                    }
                }
                let draft = st.drafts.entry(id).or_default();
                let w = ui.available_width() - 84.0;
                ui.add(
                    egui::TextEdit::multiline(draft)
                        .id(edit_id)
                        .desired_rows(1)
                        .desired_width(w)
                        .frame(egui::Frame::NONE)
                        .margin(Margin::symmetric(4, 8))
                        .font(FontId::proportional(14.5))
                        .char_limit(4000)
                        .hint_text(RichText::new(format!("Mensagem em #{}", channel.name)).color(FAINT)),
                );
                let has = !draft.trim().is_empty() || !st.pending.get(&id).is_none_or(|p| p.is_empty());
                if ui.add_enabled(has, Btn::primary("Enviar").width(76.0)).clicked() {
                    send = true;
                }
            });
        });
    if send {
        let text = st.drafts.get(&id).cloned().unwrap_or_default();
        let uploads = st.pending.remove(&id).unwrap_or_default();
        if !text.trim().is_empty() || !uploads.is_empty() {
            core.send_message(id, text.trim().to_string(), uploads);
            st.drafts.insert(id, String::new());
        }
        ui.memory_mut(|m| m.request_focus(edit_id));
    }
}

/// Imagem da área de transferência (print, cópia de imagem) como PNG.
fn clipboard_image() -> Option<Vec<u8>> {
    let mut cb = arboard::Clipboard::new().ok()?;
    let img = cb.get_image().ok()?;
    let rgba = image::RgbaImage::from_raw(img.width as u32, img.height as u32, img.bytes.into_owned())?;
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(rgba).write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(out.into_inner())
}
