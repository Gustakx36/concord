//! Peças comuns da interface, no mesmo visual da web: cores, fontes, botões, ícones, slider de
//! volume, chave liga/desliga, seletor, janelas, avatar, imagens do chat, links, horários.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use egui::{pos2, vec2, Align2, Color32, CornerRadius, FontFamily, FontId, Id, Margin, Pos2, Rect, Response, RichText, Sense, Stroke, StrokeKind, Ui, Vec2, Widget};

pub use super::icons::Icon;
use crate::net::Core;

pub const BG: Color32 = Color32::from_rgb(0x12, 0x13, 0x16);
pub const BG2: Color32 = Color32::from_rgb(0x17, 0x18, 0x1c);
pub const BG3: Color32 = Color32::from_rgb(0x14, 0x15, 0x19);
pub const PANEL: Color32 = Color32::from_rgb(0x1d, 0x1e, 0x23);
pub const PANEL2: Color32 = Color32::from_rgb(0x24, 0x26, 0x2c);
pub const HOVER: Color32 = Color32::from_rgb(0x2a, 0x2c, 0x33);
pub const LINE: Color32 = Color32::from_rgb(0x2d, 0x2f, 0x36);
pub const LINE2: Color32 = Color32::from_rgb(0x3d, 0x40, 0x49);
pub const TEXT: Color32 = Color32::from_rgb(0xe7, 0xe8, 0xea);
pub const MUTED: Color32 = Color32::from_rgb(0x9a, 0x9c, 0xa5);
pub const FAINT: Color32 = Color32::from_rgb(0x6c, 0x6e, 0x78);
pub const ACCENT: Color32 = Color32::from_rgb(0x7c, 0x5c, 0xff);
pub const ACCENT2: Color32 = Color32::from_rgb(0x9a, 0x82, 0xff);
pub const OK: Color32 = Color32::from_rgb(0x3f, 0xbf, 0x7f);
pub const WARN: Color32 = Color32::from_rgb(0xe6, 0xa2, 0x3c);
pub const DANGER: Color32 = Color32::from_rgb(0xec, 0x4f, 0x5c);

/// Altura da barra do topo (canal) e do cabeçalho da lateral: as duas linhas ficam alinhadas.
pub const TOPBAR: f32 = 52.0;

/// Segoe UI (texto), Segoe UI Semibold (negrito) e Segoe UI Emoji (emoji nas mensagens).
pub fn setup_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let dir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into()) + "\\Fonts\\";
    let mut add = |name: &str, file: &str, families: &[FontFamily], first: bool| {
        if let Ok(bytes) = std::fs::read(format!("{dir}{file}")) {
            fonts.font_data.insert(name.into(), Arc::new(egui::FontData::from_owned(bytes)));
            for f in families {
                let list = fonts.families.entry(f.clone()).or_default();
                if first {
                    list.insert(0, name.into());
                } else {
                    list.push(name.into());
                }
            }
        }
    };
    add("segoe", "segoeui.ttf", &[FontFamily::Proportional], true);
    add("segoe-bold", "seguisb.ttf", &[FontFamily::Name("bold".into())], true);
    add("emoji", "seguiemj.ttf", &[FontFamily::Proportional, FontFamily::Name("bold".into())], false);
    add("symbols", "seguisym.ttf", &[FontFamily::Proportional], false);
    // sem a fonte negrito do Windows, o "bold" usa a normal
    let prop = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    fonts.families.entry(FontFamily::Name("bold".into())).or_default().extend(prop);
    ctx.set_fonts(fonts);
}

// ── animações ─────────────────────────────────────────────────────────────────────

static MOTION: AtomicBool = AtomicBool::new(true);

/// Animações ligadas? Segue o "Efeitos de animação" do Windows (desligado = reduzir movimento).
pub fn motion() -> bool {
    MOTION.load(Ordering::Relaxed)
}

fn read_motion() -> bool {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS};
        let mut on = windows::core::BOOL::from(true);
        if SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&mut on as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)).is_ok() {
            return on.as_bool();
        }
    }
    true
}

/// De 0 a 1 (com desaceleração) nos primeiros `secs` segundos em que `id` aparece na tela.
/// Sumiu e voltou: recomeça.
pub fn appear(ctx: &egui::Context, id: Id, secs: f64) -> f32 {
    if !motion() {
        return 1.0;
    }
    let now = ctx.input(|i| i.time);
    let frame = ctx.cumulative_frame_nr();
    let start = ctx.data_mut(|d| {
        let e: &mut (f64, u64) = d.get_temp_mut_or_insert_with(id, || (now, frame));
        if e.1 + 1 < frame {
            e.0 = now;
        }
        e.1 = frame;
        e.0
    });
    let t = (((now - start) / secs) as f32).clamp(0.0, 1.0);
    if t < 1.0 {
        ctx.request_repaint();
    }
    1.0 - (1.0 - t).powi(3)
}

/// Janela/menu aparecendo com leve zoom (0,94 → 1) em volta do centro.
pub fn zoom_in(ctx: &egui::Context, layer: egui::LayerId, rect: Rect, t: f32) {
    let s = 0.94 + 0.06 * t;
    ctx.set_transform_layer(layer, egui::emath::TSTransform::new(rect.center().to_vec2() * (1.0 - s), s));
}

/// Pulso lento de 0 a 1 (AO VIVO, conectando…). Redesenha só ~15 vezes por segundo.
pub fn pulse(ctx: &egui::Context, speed: f64) -> f32 {
    if !motion() {
        return 1.0;
    }
    ctx.request_repaint_after(Duration::from_millis(66));
    (0.5 + 0.5 * (ctx.input(|i| i.time) * speed).sin()) as f32
}

/// Encolhe para 95% enquanto o botão está apertado.
fn pressed_rect(ui: &Ui, id: Id, rect: Rect, down: bool) -> Rect {
    let k = if motion() { ui.ctx().animate_bool_with_time(id.with("aperto"), down, 0.08) } else if down { 1.0 } else { 0.0 };
    rect.shrink2(rect.size() * 0.025 * k)
}

pub fn setup_style(ctx: &egui::Context) {
    MOTION.store(read_motion(), Ordering::Relaxed);
    let mut v = egui::Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = PANEL;
    v.extreme_bg_color = BG;
    v.text_edit_bg_color = Some(BG);
    v.faint_bg_color = BG2;
    v.code_bg_color = BG;
    v.override_text_color = Some(TEXT);
    v.hyperlink_color = ACCENT2;
    v.selection.bg_fill = ACCENT.linear_multiply(0.45);
    v.selection.stroke = Stroke::new(1.0, ACCENT);
    v.window_stroke = Stroke::new(1.0, LINE);
    v.window_corner_radius = CornerRadius::same(12);
    v.menu_corner_radius = CornerRadius::same(10);
    v.window_shadow = egui::Shadow { offset: [0, 12], blur: 40, spread: 0, color: Color32::from_black_alpha(150) };
    v.popup_shadow = egui::Shadow { offset: [0, 8], blur: 24, spread: 0, color: Color32::from_black_alpha(130) };
    v.indent_has_left_vline = false;
    v.interact_cursor = Some(egui::CursorIcon::PointingHand);
    v.slider_trailing_fill = true;
    let r = CornerRadius::same(8);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    v.widgets.noninteractive.corner_radius = r;
    v.widgets.inactive.weak_bg_fill = BG;
    v.widgets.inactive.bg_fill = PANEL2;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, LINE);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    v.widgets.inactive.corner_radius = r;
    v.widgets.hovered.weak_bg_fill = HOVER;
    v.widgets.hovered.bg_fill = HOVER;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, LINE2);
    v.widgets.hovered.fg_stroke = Stroke::new(1.0, TEXT);
    v.widgets.hovered.corner_radius = r;
    v.widgets.hovered.expansion = 0.0;
    v.widgets.active.weak_bg_fill = PANEL2;
    v.widgets.active.bg_fill = ACCENT;
    v.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
    v.widgets.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    v.widgets.active.corner_radius = r;
    v.widgets.active.expansion = 0.0;
    v.widgets.open.weak_bg_fill = PANEL2;
    v.widgets.open.bg_stroke = Stroke::new(1.0, ACCENT);
    v.widgets.open.corner_radius = r;
    ctx.set_visuals(v);
    ctx.global_style_mut(|s| {
        s.spacing.item_spacing = vec2(8.0, 6.0);
        s.spacing.button_padding = vec2(12.0, 7.0);
        s.spacing.interact_size = vec2(32.0, 30.0);
        s.spacing.menu_margin = Margin::same(6);
        s.spacing.combo_height = 320.0;
        s.spacing.scroll = egui::style::ScrollStyle::thin();
        s.spacing.scroll.bar_width = 6.0;
        s.spacing.scroll.floating_allocated_width = 0.0;
        s.text_styles.insert(egui::TextStyle::Body, FontId::proportional(14.5));
        s.text_styles.insert(egui::TextStyle::Button, FontId::proportional(14.0));
        s.text_styles.insert(egui::TextStyle::Small, FontId::proportional(12.5));
        s.text_styles.insert(egui::TextStyle::Heading, FontId::new(18.0, FontFamily::Name("bold".into())));
        s.text_styles.insert(egui::TextStyle::Monospace, FontId::monospace(13.0));
        if !motion() {
            s.animation_time = 0.0;
        }
    });
}

pub fn bold(text: impl Into<String>) -> RichText {
    RichText::new(text).family(FontFamily::Name("bold".into()))
}

pub fn bold_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

pub fn muted(text: impl Into<String>) -> RichText {
    RichText::new(text).color(MUTED)
}

pub fn small(text: impl Into<String>) -> RichText {
    RichText::new(text).size(12.5).color(MUTED)
}

// ── ícones e botões ──────────────────────────────────────────────────────────────

pub fn icon(ui: &mut Ui, i: Icon, size: f32, color: Color32) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    super::icons::paint(ui.painter(), rect, i, color);
    resp
}

#[derive(Clone, Copy, PartialEq)]
pub enum Tone {
    Normal,
    /// desligado (microfone/som): ícone vermelho
    Off,
    /// ação perigosa (sair da chamada)
    Danger,
    /// ligado em destaque (transmitindo a tela)
    Live,
}

/// Botão só de ícone (como o `.icon-btn` da web): cinza, acende no hover, dica ao parar o mouse.
pub struct IconBtn<'a> {
    icon: Icon,
    tip: &'a str,
    tone: Tone,
    size: f32,
    icon_size: f32,
}

impl<'a> IconBtn<'a> {
    pub fn new(icon: Icon, tip: &'a str) -> Self {
        IconBtn { icon, tip, tone: Tone::Normal, size: 32.0, icon_size: 20.0 }
    }
    pub fn tone(mut self, tone: Tone) -> Self {
        self.tone = tone;
        self
    }
    pub fn size(mut self, size: f32, icon: f32) -> Self {
        self.size = size;
        self.icon_size = icon;
        self
    }
}

impl Widget for IconBtn<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        let enabled = ui.is_enabled();
        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(self.size), Sense::click());
        let hot = enabled && resp.hovered();
        let down = hot && resp.is_pointer_button_down_on();
        let (bg, fg) = match self.tone {
            Tone::Live => (if hot { Color32::from_rgb(0x4c, 0xd0, 0x8d) } else { OK.gamma_multiply(0.8 + 0.2 * pulse(ui.ctx(), 3.0)) }, Color32::WHITE),
            Tone::Off => (if hot { PANEL2 } else { Color32::TRANSPARENT }, DANGER),
            Tone::Danger => (if hot { DANGER.linear_multiply(0.18) } else { Color32::TRANSPARENT }, DANGER),
            Tone::Normal => (if hot { PANEL2 } else { Color32::TRANSPARENT }, if hot { TEXT } else { MUTED }),
        };
        let fg = if enabled { fg } else { fg.linear_multiply(0.35) };
        let rect = pressed_rect(ui, resp.id, rect, down);
        let p = ui.painter();
        if bg != Color32::TRANSPARENT {
            p.rect_filled(rect, CornerRadius::same(7), bg);
        }
        let r = Rect::from_center_size(rect.center(), Vec2::splat(self.icon_size * rect.width() / self.size));
        super::icons::paint(p, r, self.icon, fg);
        if self.tip.is_empty() {
            resp
        } else if enabled {
            resp.on_hover_text(self.tip)
        } else {
            resp.on_disabled_hover_text(self.tip)
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Primary,
    Secondary,
    Danger,
    /// vermelho cheio (confirmar algo que apaga)
    DangerSolid,
    /// sem fundo, só texto (links de ação)
    Ghost,
}

/// Botão com texto (e ícone opcional), como o `.btn` da web.
pub struct Btn<'a> {
    text: &'a str,
    icon: Option<Icon>,
    kind: Kind,
    height: f32,
    width: Option<f32>,
    font: f32,
}

impl<'a> Btn<'a> {
    pub fn new(text: &'a str, kind: Kind) -> Self {
        Btn { text, icon: None, kind, height: 34.0, width: None, font: 14.0 }
    }
    pub fn primary(text: &'a str) -> Self {
        Self::new(text, Kind::Primary)
    }
    pub fn secondary(text: &'a str) -> Self {
        Self::new(text, Kind::Secondary)
    }
    pub fn danger(text: &'a str) -> Self {
        Self::new(text, Kind::Danger)
    }
    pub fn ghost(text: &'a str) -> Self {
        Self::new(text, Kind::Ghost)
    }
    pub fn icon(mut self, i: Icon) -> Self {
        self.icon = Some(i);
        self
    }
    pub fn small(mut self) -> Self {
        self.height = 28.0;
        self.font = 13.0;
        self
    }
    pub fn big(mut self) -> Self {
        self.height = 42.0;
        self.font = 15.5;
        self
    }
    pub fn width(mut self, w: f32) -> Self {
        self.width = Some(w);
        self
    }
}

impl Widget for Btn<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        let enabled = ui.is_enabled();
        let font = if matches!(self.kind, Kind::Primary | Kind::DangerSolid) { bold_font(self.font) } else { FontId::proportional(self.font) };
        let galley = ui.painter().layout_no_wrap(self.text.to_string(), font, TEXT);
        let icon_w = if self.icon.is_some() { self.font + 4.0 + if self.text.is_empty() { 0.0 } else { 7.0 } } else { 0.0 };
        let pad = if self.height < 30.0 { 10.0 } else { 14.0 };
        let content = icon_w + galley.size().x;
        let w = self.width.unwrap_or(content + pad * 2.0).max(self.height);
        let (rect, resp) = ui.allocate_exact_size(vec2(w, self.height), Sense::click());
        let hot = enabled && resp.hovered();
        let down = hot && resp.is_pointer_button_down_on();
        let (bg, stroke, fg) = match self.kind {
            Kind::Primary => (if down { Color32::from_rgb(0x6c, 0x4c, 0xef) } else if hot { ACCENT2 } else { ACCENT }, Color32::TRANSPARENT, Color32::WHITE),
            Kind::Secondary => (if down { PANEL } else if hot { HOVER } else { PANEL2 }, if hot { LINE2 } else { LINE }, TEXT),
            Kind::Danger => (if down { PANEL } else if hot { DANGER.linear_multiply(0.16) } else { PANEL2 }, if hot { DANGER.linear_multiply(0.6) } else { LINE }, DANGER),
            Kind::DangerSolid => (if down { Color32::from_rgb(0xd0, 0x3e, 0x4b) } else if hot { Color32::from_rgb(0xf2, 0x66, 0x72) } else { DANGER }, Color32::TRANSPARENT, Color32::WHITE),
            Kind::Ghost => (if hot { PANEL2 } else { Color32::TRANSPARENT }, Color32::TRANSPARENT, if hot { TEXT } else { MUTED }),
        };
        let alpha = if enabled { 1.0 } else { 0.45 };
        let rect = pressed_rect(ui, resp.id, rect, down);
        let p = ui.painter();
        let radius = CornerRadius::same(8);
        if bg != Color32::TRANSPARENT {
            p.rect_filled(rect, radius, bg.linear_multiply(alpha));
        }
        if stroke != Color32::TRANSPARENT {
            p.rect_stroke(rect, radius, Stroke::new(1.0, stroke.linear_multiply(alpha)), StrokeKind::Inside);
        }
        let fg = fg.linear_multiply(alpha);
        let x0 = rect.center().x - content / 2.0;
        if let Some(i) = self.icon {
            let s = self.font + 4.0;
            super::icons::paint(p, Rect::from_center_size(pos2(x0 + s / 2.0, rect.center().y), Vec2::splat(s)), i, fg);
        }
        p.galley(pos2(x0 + icon_w, rect.center().y - galley.size().y / 2.0), galley, fg);
        resp
    }
}

// ── controles ─────────────────────────────────────────────────────────────────────

/// Slider de volume 0–200%: trilho fino, parte preenchida em roxo, bolinha que cresce no
/// hover. Clique pula para o ponto, arrastar ajusta, duplo clique volta a 100%. A roda do mouse
/// só mexe no volume com Shift apertado; sem Shift, rola a tela normalmente.
pub fn volume_slider(ui: &mut Ui, percent: &mut f32, width: f32) -> Response {
    let (rect, mut resp) = ui.allocate_exact_size(vec2(width, 20.0), Sense::click_and_drag());
    let (x0, x1) = (rect.left() + 7.0, rect.right() - 7.0);
    let old = *percent;
    if resp.double_clicked() {
        *percent = 100.0;
    } else if let Some(p) = resp.interact_pointer_pos().filter(|_| resp.is_pointer_button_down_on() || resp.clicked()) {
        *percent = (((p.x - x0) / (x1 - x0)).clamp(0.0, 1.0) * 200.0 / 5.0).round() * 5.0;
    }
    if resp.hovered() && ui.input(|i| i.modifiers.shift) {
        // com Shift o Windows/egui manda a roda como rolagem horizontal: soma os dois eixos
        let scroll = ui.input(|i| i.smooth_scroll_delta.y + i.smooth_scroll_delta.x);
        if scroll.abs() > 0.5 {
            *percent = ((*percent + scroll.signum() * 5.0).clamp(0.0, 200.0) / 5.0).round() * 5.0;
            // a roda mexeu no volume: a janela por trás não rola junto
            ui.input_mut(|i| i.smooth_scroll_delta = Vec2::ZERO);
        }
    }
    if (*percent - old).abs() > f32::EPSILON {
        resp.mark_changed();
    }
    let t = (*percent / 200.0).clamp(0.0, 1.0);
    let cy = rect.center().y;
    let hot = resp.hovered() || resp.dragged();
    let p = ui.painter();
    let track = Rect::from_min_max(pos2(x0, cy - 2.5), pos2(x1, cy + 2.5));
    p.rect_filled(track, CornerRadius::same(3), LINE);
    let kx = x0 + (x1 - x0) * t;
    p.rect_filled(Rect::from_min_max(track.min, pos2(kx, track.max.y)), CornerRadius::same(3), if *percent > 100.0 { ACCENT2 } else { ACCENT });
    // marca dos 100%
    let mid = x0 + (x1 - x0) * 0.5;
    p.line_segment([pos2(mid, cy - 5.0), pos2(mid, cy + 5.0)], Stroke::new(1.0, if t >= 0.5 { ACCENT.linear_multiply(0.0) } else { LINE2 }));
    if hot {
        p.circle_filled(pos2(kx, cy), 11.0, ACCENT.linear_multiply(0.22));
    }
    p.circle_filled(pos2(kx, cy), if hot { 7.5 } else { 6.5 }, Color32::WHITE);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Rótulo à esquerda, valor à direita e o slider embaixo (como o `.slider` da web).
/// Devolve o novo valor (0–2) quando muda.
pub fn volume_row(ui: &mut Ui, label: &str, value: f32) -> Option<f32> {
    let mut pct = (value * 100.0).round();
    let w = ui.available_width();
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(13.5).color(MUTED));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(bold(format!("{pct:.0}%")).size(13.5));
        });
    });
    ui.add_space(-2.0);
    let changed = volume_slider(ui, &mut pct, w).changed();
    changed.then_some(pct / 100.0)
}

/// Chave liga/desliga com texto ao lado; a linha toda é clicável.
pub fn toggle(ui: &mut Ui, on: &mut bool, label: &str) -> Response {
    let galley = ui.painter().layout(label.to_string(), FontId::proportional(14.0), TEXT, ui.available_width() - 52.0);
    let h = galley.size().y.max(22.0);
    let (rect, mut resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool(resp.id, *on);
    let sw = Rect::from_min_size(pos2(rect.left(), rect.center().y - 10.0), vec2(36.0, 20.0));
    let p = ui.painter();
    let off_bg = if resp.hovered() { LINE2 } else { LINE };
    p.rect_filled(sw, CornerRadius::same(10), lerp_color(off_bg, ACCENT, t));
    let kx = egui::lerp(sw.left() + 10.0..=sw.right() - 10.0, t);
    p.circle_filled(pos2(kx, sw.center().y), 7.5, Color32::WHITE);
    p.galley(pos2(sw.right() + 10.0, rect.center().y - galley.size().y / 2.0), galley, TEXT);
    resp
}

/// Opção de uma lista (bolinha, título e uma linha embaixo); a linha toda é clicável.
/// Devolve `clicked()` quando escolhem esta opção.
pub fn radio(ui: &mut Ui, selected: bool, title: &str, sub: &str) -> Response {
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 44.0), Sense::click());
    let hot = resp.hovered();
    let t = ui.ctx().animate_bool(resp.id, selected);
    let p = ui.painter();
    if hot && !selected {
        p.rect_filled(rect, CornerRadius::same(8), PANEL2);
    }
    let c = pos2(rect.left() + 18.0, rect.center().y);
    // aro cinza (mais claro no hover) → bolinha roxa cheia com o miolo branco
    p.circle_stroke(c, 9.0, Stroke::new(2.0, lerp_color(if hot { TEXT } else { MUTED }, ACCENT, t)));
    if t > 0.0 {
        p.circle_filled(c, 10.0 * t, ACCENT);
        p.circle_filled(c, 4.0 * t, Color32::WHITE);
    }
    let x = rect.left() + 38.0;
    p.text(pos2(x, rect.center().y - 1.0), Align2::LEFT_BOTTOM, title, if selected { bold_font(14.0) } else { FontId::proportional(14.0) }, TEXT);
    p.text(pos2(x, rect.center().y + 2.0), Align2::LEFT_TOP, sub, FontId::proportional(12.5), MUTED);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

/// Seletor em pílula (ex.: 720p | 1080p). Devolve true quando muda.
pub fn segmented(ui: &mut Ui, value: &mut String, options: &[(&str, &str)], width: f32) -> bool {
    let h = 34.0;
    let (rect, _) = ui.allocate_exact_size(vec2(width, h), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(9), BG);
    ui.painter().rect_stroke(rect, CornerRadius::same(9), Stroke::new(1.0, LINE), StrokeKind::Inside);
    let seg = (width - 6.0) / options.len() as f32;
    let mut changed = false;
    for (i, (id, label)) in options.iter().enumerate() {
        let r = Rect::from_min_size(pos2(rect.left() + 3.0 + seg * i as f32, rect.top() + 3.0), vec2(seg, h - 6.0));
        let resp = ui.interact(r, ui.scope_id().with(("seg", i)), Sense::click());
        let selected = value == id;
        if resp.clicked() && !selected {
            *value = id.to_string();
            changed = true;
        }
        let p = ui.painter();
        if selected {
            p.rect_filled(r, CornerRadius::same(7), ACCENT);
        } else if resp.hovered() {
            p.rect_filled(r, CornerRadius::same(7), PANEL2);
        }
        let color = if selected { Color32::WHITE } else if resp.hovered() { TEXT } else { MUTED };
        p.text(r.center(), Align2::CENTER_CENTER, *label, if selected { bold_font(14.0) } else { FontId::proportional(14.0) }, color);
    }
    changed
}

/// Campo de texto no estilo da web (fundo escuro, borda, roxo quando focado).
pub fn text_field<'a>(text: &'a mut dyn egui::TextBuffer, hint: &str) -> egui::TextEdit<'a> {
    egui::TextEdit::singleline(text).hint_text(RichText::new(hint).color(FAINT)).margin(Margin::symmetric(11, 8)).min_size(vec2(0.0, 36.0))
}

/// Título de seção em caixa alta, pequeno e cinza.
pub fn section_title(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text.to_uppercase()).font(bold_font(11.5)).color(MUTED).extra_letter_spacing(0.6));
}

/// Etiqueta em pílula (como o `.tag` da web).
pub fn tag(ui: &mut Ui, text: &str, color: Color32) -> Response {
    egui::Frame::NONE
        .fill(color.linear_multiply(0.14))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(7, 1))
        .show(ui, |ui| ui.label(RichText::new(text).size(11.5).color(color)))
        .response
}

/// "AO VIVO" vermelho.
pub fn live_tag(ui: &mut Ui) -> Response {
    egui::Frame::NONE
        .fill(live_color(ui.ctx()))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(5, 0))
        .show(ui, |ui| ui.label(RichText::new("AO VIVO").font(bold_font(10.0)).color(Color32::WHITE).extra_letter_spacing(0.4)))
        .response
}

/// Vermelho do "AO VIVO", pulsando devagar.
pub fn live_color(ctx: &egui::Context) -> Color32 {
    DANGER.gamma_multiply(0.72 + 0.28 * pulse(ctx, 3.0))
}

/// Linha horizontal fina.
pub fn hline(ui: &mut Ui) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(r, CornerRadius::ZERO, LINE);
}

/// Item de menu (clique direito): ícone, texto e hover em toda a largura.
pub fn menu_item(ui: &mut Ui, i: Icon, text: &str, danger: bool) -> Response {
    let w = ui.available_width().max(180.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 32.0), Sense::click());
    let color = if danger { DANGER } else { TEXT };
    let p = ui.painter();
    if resp.hovered() {
        p.rect_filled(rect, CornerRadius::same(6), if danger { DANGER.linear_multiply(0.15) } else { PANEL2 });
    }
    super::icons::paint(p, Rect::from_center_size(pos2(rect.left() + 18.0, rect.center().y), Vec2::splat(16.0)), i, if danger { DANGER } else { MUTED });
    p.text(pos2(rect.left() + 36.0, rect.center().y), Align2::LEFT_CENTER, text, FontId::proportional(14.0), color);
    resp
}

// ── janelas ───────────────────────────────────────────────────────────────────────

/// Janela no centro com fundo escurecido (como o `.modal` da web). Fecha no X, no Esc ou no
/// clique fora. Devolve false quando a pessoa fechou.
pub fn modal(ctx: &egui::Context, id: &str, title: &str, width: f32, body: impl FnOnce(&mut Ui)) -> bool {
    modal_layer(ctx, id, title, width, false, body)
}

/// Igual a `modal`, mas por cima de qualquer outra janela (confirmações). Precisa ser
/// desenhada antes das outras no quadro, para ficar com o Esc.
pub fn modal_top(ctx: &egui::Context, id: &str, title: &str, width: f32, body: impl FnOnce(&mut Ui)) -> bool {
    modal_layer(ctx, id, title, width, true, body)
}

fn modal_layer(ctx: &egui::Context, id: &str, title: &str, width: f32, top: bool, body: impl FnOnce(&mut Ui)) -> bool {
    let screen = ctx.content_rect();
    let mut open = true;
    let t = appear(ctx, Id::unique((id, "animação")), 0.16);
    let back = egui::Area::new(Id::unique((id, "fundo"))).order(if top { egui::Order::Foreground } else { egui::Order::Middle }).fixed_pos(screen.min).show(ctx, |ui| {
        let (r, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
        ui.painter().rect_filled(r, CornerRadius::ZERO, Color32::from_black_alpha((150.0 * t) as u8));
        if resp.clicked() {
            open = false;
        }
    });
    if top {
        ctx.move_to_top(back.response.layer_id);
    }
    let width = width.min(screen.width() - 32.0);
    let panel = egui::Area::new(Id::unique(id)).order(egui::Order::Foreground).anchor(Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
        ui.multiply_opacity(t);
        egui::Frame::NONE
            .fill(PANEL)
            .stroke(Stroke::new(1.0, LINE))
            .corner_radius(CornerRadius::same(16))
            .shadow(egui::Shadow { offset: [0, 20], blur: 60, spread: 0, color: Color32::from_black_alpha(170) })
            .show(ui, |ui| {
                ui.set_width(width);
                egui::Frame::NONE.inner_margin(Margin { left: 20, right: 12, top: 12, bottom: 12 }).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(bold(title).size(17.0));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.add(IconBtn::new(Icon::X, "Fechar (Esc)")).clicked() {
                                open = false;
                            }
                        });
                    });
                });
                hline(ui);
                // O Area do egui limita o espaço ao tamanho do quadro anterior: sem o
                // min_scrolled_height o modal "trava" na altura da primeira aba e nunca cresce.
                // Como na web, a altura segue o conteúdo até quase a tela inteira.
                let body_max = (screen.height() - 100.0).max(200.0);
                egui::ScrollArea::vertical().max_height(body_max).min_scrolled_height(body_max).auto_shrink([false, true]).show(ui, |ui| {
                    egui::Frame::NONE.inner_margin(Margin::same(20)).show(ui, |ui| {
                        ui.set_width(width - 40.0);
                        body(ui);
                    });
                });
            });
    });
    if top {
        ctx.move_to_top(panel.response.layer_id);
    }
    // o centro usa o tamanho do quadro anterior: se mudou (troca de aba), redesenha já
    let size_id = Id::unique((id, "tamanho"));
    let size = panel.response.rect.size();
    if ctx.data(|d| d.get_temp::<Vec2>(size_id)) != Some(size) {
        ctx.data_mut(|d| d.insert_temp(size_id, size));
        ctx.request_repaint();
    }
    zoom_in(ctx, panel.response.layer_id, panel.response.rect, t);
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        open = false;
    }
    open
}

/// Texto numa linha só, cortado com "…" se não couber em `max_width`.
pub fn elided(ui: &Ui, text: &str, font: FontId, color: Color32, max_width: f32) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), font, color);
    job.wrap = egui::text::TextWrapping { max_width: max_width.max(10.0), max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
    ui.painter().layout_job(job)
}

/// Brilho roxo suave no fundo (como o gradiente radial da tela de entrar da web).
pub fn glow(p: &egui::Painter, center: Pos2, radius: f32, color: Color32) {
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(center, color);
    let n = 64;
    for k in 0..=n {
        let a = k as f32 / n as f32 * std::f32::consts::TAU;
        mesh.colored_vertex(center + vec2(a.cos(), a.sin()) * radius, Color32::TRANSPARENT);
    }
    for k in 1..=n as u32 {
        mesh.add_triangle(0, k, k + 1);
    }
    p.add(egui::Shape::mesh(mesh));
}

/// Marca do Concord: quadrado roxo arredondado com o "C" e o ponto (o mesmo do ícone do app).
pub fn logo(p: &egui::Painter, rect: Rect) {
    let s = rect.width();
    p.rect_filled(rect, CornerRadius::same((s * 0.25) as u8), ACCENT);
    let c = rect.center() - vec2(s * 0.03, 0.0);
    let r = s * 0.24;
    let pts: Vec<Pos2> = (0..=40).map(|k| 0.75 + (std::f32::consts::TAU - 1.5) * k as f32 / 40.0).map(|a| c + vec2(a.cos(), a.sin()) * r).collect();
    p.add(egui::Shape::line(pts, Stroke::new(s * 0.1, Color32::WHITE)));
    p.circle_filled(rect.center() + vec2(s * 0.19, 0.0), s * 0.075, Color32::WHITE);
}

/// Seção de uma janela de ajustes: título e conteúdo, com uma linha separando da próxima.
pub fn settings_section(ui: &mut Ui, title: &str, last: bool, body: impl FnOnce(&mut Ui)) {
    ui.label(bold(title).size(15.5));
    ui.add_space(8.0);
    body(ui);
    if !last {
        ui.add_space(16.0);
        hline(ui);
        ui.add_space(16.0);
    }
}

// ── pessoas, horários, texto ─────────────────────────────────────────────────────

/// A mesma cor por nome da web: hsl(h, 55%, 45%).
pub fn color_of(name: &str) -> Color32 {
    let mut h: u32 = 0;
    for c in name.chars() {
        h = h.wrapping_mul(31).wrapping_add(c as u32);
    }
    let hue = (h % 360) as f32 / 360.0;
    let (s, l) = (0.55f32, 0.45f32);
    let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
    let p = 2.0 * l - q;
    let f = |mut t: f32| {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        let v = if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        };
        (v * 255.0) as u8
    };
    Color32::from_rgb(f(hue + 1.0 / 3.0), f(hue), f(hue - 1.0 / 3.0))
}

/// Avatar redondo com a inicial; anel verde por fora quando a pessoa fala.
pub fn avatar(ui: &mut Ui, name: &str, size: f32, speaking: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    paint_avatar(ui.painter(), rect.center(), name, size, speaking, PANEL);
    resp
}

/// `ring_bg`: cor do fundo atrás do avatar (o vão entre a foto e o anel).
pub fn paint_avatar(p: &egui::Painter, c: Pos2, name: &str, size: f32, speaking: bool, ring_bg: Color32) {
    let r = size / 2.0;
    if speaking {
        // anel verde pulsando
        let k = if motion() {
            p.ctx().request_repaint_after(Duration::from_millis(33));
            (0.5 + 0.5 * (p.ctx().input(|i| i.time) * 7.0).sin()) as f32
        } else {
            1.0
        };
        p.circle_filled(c, r, OK.gamma_multiply(0.55 + 0.45 * k));
        p.circle_filled(c, r - 2.0, ring_bg);
    }
    let inner = if speaking { r - 3.5 } else { r };
    // foto de perfil (recortada em círculo) ou a inicial do nome numa cor fixa
    if let Some(tex) = super::faces::photo(name) {
        let rect = Rect::from_center_size(c, Vec2::splat(inner * 2.0));
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        p.add(egui::epaint::RectShape::filled(rect, CornerRadius::same(inner.round().min(255.0) as u8), Color32::WHITE).with_texture(tex, uv));
        return;
    }
    p.circle_filled(c, inner, color_of(name));
    let initial = super::faces::shown(name).trim().chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_else(|| "?".into());
    p.text(c, Align2::CENTER_CENTER, initial, bold_font(size * 0.42), Color32::WHITE);
}

/// Bolinha de online/offline no canto do avatar (`ring`: cor do fundo atrás).
pub fn paint_status(p: &egui::Painter, c: Pos2, size: f32, online: bool, ring: Color32) {
    let r = (size * 0.17).max(5.0);
    let at = c + vec2(size / 2.0 - r + 1.0, size / 2.0 - r + 1.0);
    p.circle_filled(at, r + 2.5, ring);
    p.circle_filled(at, r, if online { OK } else { FAINT });
}

pub fn dot(ui: &mut Ui, color: Color32) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 4.0, color);
    resp
}

pub fn format_size(n: u64) -> String {
    match n {
        n if n < 1024 => format!("{n} B"),
        n if n < 1024 * 1024 => format!("{} KB", n / 1024),
        n if n < 1024 * 1024 * 1024 => format!("{:.1} MB", n as f64 / 1048576.0),
        n => format!("{:.2} GB", n as f64 / 1073741824.0),
    }
}

pub fn time_of(ms: i64) -> String {
    use chrono::TimeZone;
    chrono::Local.timestamp_millis_opt(ms).single().map(|t| t.format("%H:%M").to_string()).unwrap_or_default()
}

pub fn when(ms: i64) -> String {
    use chrono::{Datelike, TimeZone};
    let Some(t) = chrono::Local.timestamp_millis_opt(ms).single() else { return String::new() };
    let now = chrono::Local::now();
    let days = now.date_naive().signed_duration_since(t.date_naive()).num_days();
    match days {
        0 => format!("hoje às {}", t.format("%H:%M")),
        1 => format!("ontem às {}", t.format("%H:%M")),
        _ if t.year() == now.year() => t.format("%d/%m %H:%M").to_string(),
        _ => t.format("%d/%m/%Y %H:%M").to_string(),
    }
}

/// Texto com links clicáveis (http/https), quebrando linha normalmente.
pub fn rich_text(ui: &mut Ui, text: &str, edited: bool) {
    // caso comum (sem link): um rótulo só, quebrando no fim da linha
    if !text.contains("http://") && !text.contains("https://") {
        let mut job = egui::text::LayoutJob::default();
        job.wrap.max_width = ui.available_width();
        let fmt = egui::TextFormat { font_id: FontId::proportional(14.5), color: TEXT, line_height: Some(20.0), ..Default::default() };
        job.append(text, 0.0, fmt);
        if edited {
            job.append(" (editada)", 0.0, egui::TextFormat { font_id: FontId::proportional(11.5), color: FAINT, valign: egui::Align::BOTTOM, ..Default::default() });
        }
        ui.label(job);
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for (i, line) in text.split('\n').enumerate() {
            if i > 0 {
                ui.end_row();
            }
            let mut rest = line;
            while !rest.is_empty() {
                let start = rest.find("https://").or_else(|| rest.find("http://"));
                match start {
                    Some(s) => {
                        if s > 0 {
                            ui.label(&rest[..s]);
                        }
                        let tail = &rest[s..];
                        let end = tail.find(|c: char| c.is_whitespace() || c == '<' || c == '>' || c == '"').unwrap_or(tail.len());
                        let mut url = &tail[..end];
                        while url.ends_with(['.', ',', ';', ':', '!', '?', ')', ']']) {
                            url = &url[..url.len() - 1];
                        }
                        ui.hyperlink_to(url, url);
                        rest = &tail[url.len()..];
                    }
                    None => {
                        ui.label(rest);
                        rest = "";
                    }
                }
            }
        }
        if edited {
            ui.label(RichText::new(" (editada)").size(11.5).color(FAINT));
        }
    });
}

/// Bolinha girando (carregando).
pub fn spinner(ui: &mut Ui, size: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let t = ui.input(|i| i.time) as f32;
    let c = rect.center();
    let r = size / 2.0 - 2.0;
    ui.painter().circle_stroke(c, r, Stroke::new(2.0, LINE));
    let a0 = t * 6.0;
    let pts: Vec<Pos2> = (0..=12).map(|k| a0 + k as f32 * 0.13).map(|a| c + vec2(a.cos(), a.sin()) * r).collect();
    ui.painter().add(egui::Shape::line(pts, Stroke::new(2.0, ACCENT)));
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(16));
}

// ── imagens do chat ───────────────────────────────────────────────────────────────

pub enum Img {
    Loading,
    Ready(egui::TextureHandle, [usize; 2]),
    Failed,
}

/// Imagens do chat (miniaturas e originais) e capas de música, baixadas e decodificadas fora
/// da interface.
#[derive(Clone, Default)]
pub struct Images {
    map: Arc<Mutex<HashMap<String, Img>>>,
}

impl Images {
    pub fn get(&self, core: &Core, path: &str) -> Option<(egui::TextureId, [usize; 2])> {
        let mut map = self.map.lock().unwrap();
        match map.get(path) {
            Some(Img::Ready(t, s)) => return Some((t.id(), *s)),
            Some(_) => return None,
            None => {}
        }
        map.insert(path.to_string(), Img::Loading);
        drop(map);
        let (core2, images, path) = (core.clone(), self.clone(), path.to_string());
        core.spawn(async move {
            // capa de música (Escutify) vem de outro site; o resto, do Concord
            let res = if path.starts_with("http") { core2.get_external(&path).await } else { core2.bytes(&path).await };
            let decoded = match res {
                Ok(bytes) => tokio::task::spawn_blocking(move || {
                    image::load_from_memory(&bytes).ok().map(|img| {
                        let rgba = img.to_rgba8();
                        let size = [rgba.width() as usize, rgba.height() as usize];
                        (egui::ColorImage::from_rgba_unmultiplied(size, &rgba), size)
                    })
                })
                .await
                .ok()
                .flatten(),
                Err(_) => None,
            };
            let state = match decoded {
                Some((color, size)) => Img::Ready(core2.ctx.load_texture(&path, color, egui::TextureOptions::LINEAR), size),
                None => Img::Failed,
            };
            images.map.lock().unwrap().insert(path, state);
            core2.ctx.request_repaint();
        });
        None
    }
}

/// Retângulo de `w`×`h` que cabe em `area` sem distorcer, centralizado.
pub fn fit_rect(area: Rect, w: usize, h: usize) -> Rect {
    if w == 0 || h == 0 {
        return area;
    }
    let s = (area.width() / w as f32).min(area.height() / h as f32);
    Rect::from_center_size(area.center(), vec2(w as f32 * s, h as f32 * s))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Passa o mouse sobre o slider e gira a roda (com ou sem Shift).
    fn wheel(shift: bool) -> f32 {
        let ctx = egui::Context::default();
        let mut value = 100.0;
        let modifiers = egui::Modifiers { shift, ..Default::default() };
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(400.0, 100.0));
        let frames = [
            vec![egui::Event::ModifiersChanged(modifiers), egui::Event::PointerMoved(pos2(100.0, 10.0))],
            vec![egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: vec2(0.0, 60.0), phase: egui::TouchPhase::Move, modifiers, source: egui::MouseWheelSource::Wheel }],
            vec![],
            vec![],
        ];
        for events in frames {
            let input = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| {
                volume_slider(ui, &mut value, 300.0);
            });
            out.drop_without_applying_deltas();
        }
        value
    }

    #[test]
    fn wheel_changes_volume_only_with_shift() {
        assert_eq!(wheel(false), 100.0, "sem Shift a roda não mexe no volume");
        assert!(wheel(true) > 100.0, "com Shift a roda aumenta o volume");
    }
}
