//! Ícones em traço, os mesmos da web (caminhos SVG de 24×24), desenhados pelo egui: nítidos em
//! qualquer tamanho e sem depender de fonte de emoji.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use egui::{pos2, Color32, Painter, Pos2, Rect, Shape, Stroke};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Icon {
    Hash,
    Speaker,
    Mic,
    MicOff,
    Head,
    HeadOff,
    Screen,
    ScreenOff,
    Hangup,
    Gear,
    Shield,
    Plus,
    X,
    Edit,
    Trash,
    Eye,
    EyeOff,
    Full,
    Download,
    File,
    Up,
    Down,
    Lock,
    Copy,
    Key,
    Volume,
    VolumeOff,
    Check,
    Window,
    Refresh,
    Logout,
    Search,
    Gamepad,
    Move,
    Camera,
    UserPlus,
    Users,
    Music,
    Next,
    Pause,
}

fn path(i: Icon) -> &'static str {
    match i {
        Icon::Hash => "M4 9h16M4 15h16M10 3 8 21M16 3l-2 18",
        Icon::Speaker => "M11 5 6 9H3v6h3l5 4V5zM15.5 8.5a5 5 0 0 1 0 7M18.5 5.5a9 9 0 0 1 0 13",
        Icon::Mic => "M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3zM19 10v2a7 7 0 0 1-14 0v-2M12 19v3",
        Icon::MicOff => "M2 2l20 20M9 9v3a3 3 0 0 0 5.12 2.12M15 9.34V5a3 3 0 0 0-5.94-.6M17 16.95A7 7 0 0 1 5 12v-2m14 0v2a7 7 0 0 1-.11 1.23M12 19v3",
        Icon::Head => "M3 18v-6a9 9 0 0 1 18 0v6M21 19a2 2 0 0 1-2 2h-1a2 2 0 0 1-2-2v-3a2 2 0 0 1 2-2h3zM3 19a2 2 0 0 0 2 2h1a2 2 0 0 0 2-2v-3a2 2 0 0 0-2-2H3z",
        Icon::HeadOff => "M2 2l20 20M3 18v-6a9 9 0 0 1 2.6-6.4M9 3.5A9 9 0 0 1 21 12v4M3 19a2 2 0 0 0 2 2h1a2 2 0 0 0 2-2v-3a2 2 0 0 0-2-2H3z",
        Icon::Screen => "M3 4h18v12H3zM8 20h8M12 16v4",
        Icon::ScreenOff => "M2 2l20 20M20.5 16H21V4H6.5M3 4v12h13M8 20h8M12 16v4",
        Icon::Hangup => "M10.7 13.3a16 16 0 0 0 3.4 2.6l1.3-1.3a2 2 0 0 1 2.1-.5 13 13 0 0 0 2.8.7 2 2 0 0 1 1.7 2V20a2 2 0 0 1-2.2 2A19.8 19.8 0 0 1 2 4.2 2 2 0 0 1 4 2h3.2a2 2 0 0 1 2 1.7c.1.9.4 1.9.7 2.8a2 2 0 0 1-.5 2.1L8 10M22 2 2 22",
        Icon::Gear => "M12 15a3 3 0 1 0 0-6 3 3 0 0 0 0 6zM19.4 15a1.7 1.7 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.8-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1.1-1.5 1.7 1.7 0 0 0-1.8.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.8 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1.1 1.7 1.7 0 0 0-.3-1.8l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.8.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.8-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.8V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1z",
        Icon::Shield => "M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10z",
        Icon::Plus => "M12 5v14M5 12h14",
        Icon::X => "M18 6 6 18M6 6l12 12",
        Icon::Edit => "M12 20h9M16.5 3.5a2.1 2.1 0 0 1 3 3L7 19l-4 1 1-4z",
        Icon::Trash => "M3 6h18M8 6V4h8v2M19 6l-1 14H6L5 6M10 11v6M14 11v6",
        Icon::Eye => "M1 12s4-8 11-8 11 8 11 8-4 8-11 8S1 12 1 12zM12 15a3 3 0 1 0 0-6 3 3 0 0 0 0 6z",
        Icon::EyeOff => "M2 2l20 20M10.6 10.6a3 3 0 0 0 4.2 4.2M9.9 4.2A10 10 0 0 1 12 4c7 0 11 8 11 8a18 18 0 0 1-2.2 3.2M6.6 6.6A18 18 0 0 0 1 12s4 8 11 8a10 10 0 0 0 5.4-1.6",
        Icon::Full => "M8 3H5a2 2 0 0 0-2 2v3M21 8V5a2 2 0 0 0-2-2h-3M3 16v3a2 2 0 0 0 2 2h3M16 21h3a2 2 0 0 0 2-2v-3",
        Icon::Download => "M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4M7 10l5 5 5-5M12 15V3",
        Icon::File => "M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8zM14 2v6h6",
        Icon::Up => "M18 15l-6-6-6 6",
        Icon::Down => "M6 9l6 6 6-6",
        Icon::Lock => "M5 11h14v10H5zM8 11V7a4 4 0 0 1 8 0v4",
        Icon::Copy => "M9 9h11v11H9zM5 15H4a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1h10a1 1 0 0 1 1 1v1",
        Icon::Key => "M21 2l-2 2m-7.6 7.6a5.5 5.5 0 1 1-7.8 7.8 5.5 5.5 0 0 1 7.8-7.8zm0 0L15.5 7.5m0 0 3 3L22 7l-3-3m-3.5 3.5L19 4",
        Icon::Volume => "M11 5 6 9H3v6h3l5 4V5zM15.5 8.5a5 5 0 0 1 0 7",
        Icon::VolumeOff => "M11 5 6 9H3v6h3l5 4V5zM22 9l-6 6M16 9l6 6",
        Icon::Check => "M20 6 9 17l-5-5",
        Icon::Window => "M3 4h18v16H3zM3 9h18",
        Icon::Refresh => "M21 12a9 9 0 1 1-2.6-6.4M21 3v6h-6",
        Icon::Logout => "M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4M16 17l5-5-5-5M21 12H9",
        Icon::Search => "M11 19a8 8 0 1 0 0-16 8 8 0 0 0 0 16zM21 21l-4.35-4.35",
        Icon::Gamepad => "M6 12h4M8 10v4M15 13h.01M18 11h.01M17.32 5H6.68a4 4 0 0 0-3.98 3.59l-.9 8.1A2.5 2.5 0 0 0 4.29 19.5c.86 0 1.67-.43 2.13-1.16L8 16h8l1.58 2.34c.46.73 1.27 1.16 2.13 1.16a2.5 2.5 0 0 0 2.49-2.81l-.9-8.1A4 4 0 0 0 17.32 5z",
        Icon::Move => "M5 9l-3 3 3 3M9 5l3-3 3 3M15 19l-3 3-3-3M19 9l3 3-3 3M2 12h20M12 2v20",
        Icon::Camera => "M4 7h3l2-3h6l2 3h3a1 1 0 0 1 1 1v11a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V8a1 1 0 0 1 1-1zM12 17a4 4 0 1 0 0-8 4 4 0 0 0 0 8z",
        Icon::UserPlus => "M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2M9 11a4 4 0 1 0 0-8 4 4 0 0 0 0 8zM19 8v6M22 11h-6",
        Icon::Users => "M17 21v-2a4 4 0 0 0-4-4H5a4 4 0 0 0-4 4v2M9 11a4 4 0 1 0 0-8 4 4 0 0 0 0 8zM23 21v-2a4 4 0 0 0-3-3.9M16 3.1a4 4 0 0 1 0 7.8",
        Icon::Music => "M9 18V5l12-2v13M9 18a3 3 0 1 1-6 0 3 3 0 0 1 6 0zM21 16a3 3 0 1 1-6 0 3 3 0 0 1 6 0z",
        Icon::Next => "M5 5v14l10-7zM19 5v14",
        Icon::Pause => "M8 5v14M16 5v14",
    }
}

/// Traços do ícone em coordenadas 0–24: (pontos, fechado).
type Strokes = Arc<Vec<(Vec<Pos2>, bool)>>;

fn strokes(i: Icon) -> Strokes {
    static CACHE: OnceLock<Mutex<HashMap<Icon, Strokes>>> = OnceLock::new();
    let mut map = CACHE.get_or_init(Default::default).lock().unwrap();
    map.entry(i).or_insert_with(|| Arc::new(parse(path(i)))).clone()
}

/// Desenha o ícone ocupando `rect` (quadrado), com traço proporcional ao tamanho.
pub fn paint(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let s = rect.width().min(rect.height()) / 24.0;
    let origin = rect.center() - egui::vec2(12.0 * s, 12.0 * s);
    let width = (2.0 * s).max(1.25);
    let stroke = Stroke::new(width, color);
    for (pts, closed) in strokes(icon).iter() {
        let pts: Vec<Pos2> = pts.iter().map(|p| origin + p.to_vec2() * s).collect();
        if pts.len() < 2 {
            continue;
        }
        if *closed {
            painter.add(Shape::closed_line(pts, stroke));
        } else {
            // pontas arredondadas, como o stroke-linecap="round" da web
            painter.circle_filled(pts[0], width / 2.0, color);
            painter.circle_filled(*pts.last().unwrap(), width / 2.0, color);
            painter.add(Shape::line(pts, stroke));
        }
    }
}

// ── leitura de caminho SVG (M L H V C S Q T A Z, absolutos e relativos) ──────────

fn parse(d: &str) -> Vec<(Vec<Pos2>, bool)> {
    let tokens = tokenize(d);
    let mut out: Vec<(Vec<Pos2>, bool)> = vec![];
    let mut cur = pos2(0.0, 0.0);
    let mut start = cur;
    let mut last_ctrl: Option<Pos2> = None;
    let mut cmd = 'M';
    let mut i = 0;
    let num = |i: &mut usize| -> f32 {
        match tokens.get(*i) {
            Some(Tok::Num(n)) => {
                *i += 1;
                *n
            }
            _ => 0.0,
        }
    };
    let mut line: Vec<Pos2> = vec![];
    let flush = |line: &mut Vec<Pos2>, out: &mut Vec<(Vec<Pos2>, bool)>, closed: bool| {
        if line.len() > 1 {
            out.push((std::mem::take(line), closed));
        } else {
            line.clear();
        }
    };
    while i < tokens.len() {
        if let Tok::Cmd(c) = tokens[i] {
            cmd = c;
            i += 1;
            if c == 'Z' || c == 'z' {
                if line.len() > 1 && line.last() != Some(&start) {
                    line.push(start);
                }
                flush(&mut line, &mut out, true);
                cur = start;
                last_ctrl = None;
                continue;
            }
        }
        let rel = cmd.is_ascii_lowercase();
        let base = if rel { cur } else { pos2(0.0, 0.0) };
        match cmd.to_ascii_uppercase() {
            'M' => {
                flush(&mut line, &mut out, false);
                let p = pos2(base.x + num(&mut i), base.y + num(&mut i));
                cur = p;
                start = p;
                line.push(p);
                // pares seguintes depois de um M são linhas
                cmd = if rel { 'l' } else { 'L' };
                last_ctrl = None;
            }
            'L' => {
                let p = pos2(base.x + num(&mut i), base.y + num(&mut i));
                line.push(p);
                cur = p;
                last_ctrl = None;
            }
            'H' => {
                let x = num(&mut i) + if rel { cur.x } else { 0.0 };
                cur = pos2(x, cur.y);
                line.push(cur);
                last_ctrl = None;
            }
            'V' => {
                let y = num(&mut i) + if rel { cur.y } else { 0.0 };
                cur = pos2(cur.x, y);
                line.push(cur);
                last_ctrl = None;
            }
            'C' | 'S' => {
                let c1 = if cmd.eq_ignore_ascii_case(&'C') {
                    pos2(base.x + num(&mut i), base.y + num(&mut i))
                } else {
                    last_ctrl.map(|c| pos2(2.0 * cur.x - c.x, 2.0 * cur.y - c.y)).unwrap_or(cur)
                };
                let c2 = pos2(base.x + num(&mut i), base.y + num(&mut i));
                let p = pos2(base.x + num(&mut i), base.y + num(&mut i));
                if line.is_empty() {
                    line.push(cur);
                }
                for k in 1..=12 {
                    let t = k as f32 / 12.0;
                    let u = 1.0 - t;
                    let x = u * u * u * cur.x + 3.0 * u * u * t * c1.x + 3.0 * u * t * t * c2.x + t * t * t * p.x;
                    let y = u * u * u * cur.y + 3.0 * u * u * t * c1.y + 3.0 * u * t * t * c2.y + t * t * t * p.y;
                    line.push(pos2(x, y));
                }
                last_ctrl = Some(c2);
                cur = p;
            }
            'Q' | 'T' => {
                let c = if cmd.eq_ignore_ascii_case(&'Q') {
                    pos2(base.x + num(&mut i), base.y + num(&mut i))
                } else {
                    last_ctrl.map(|c| pos2(2.0 * cur.x - c.x, 2.0 * cur.y - c.y)).unwrap_or(cur)
                };
                let p = pos2(base.x + num(&mut i), base.y + num(&mut i));
                if line.is_empty() {
                    line.push(cur);
                }
                for k in 1..=8 {
                    let t = k as f32 / 8.0;
                    let u = 1.0 - t;
                    line.push(pos2(u * u * cur.x + 2.0 * u * t * c.x + t * t * p.x, u * u * cur.y + 2.0 * u * t * c.y + t * t * p.y));
                }
                last_ctrl = Some(c);
                cur = p;
            }
            'A' => {
                let (rx, ry, rot) = (num(&mut i), num(&mut i), num(&mut i));
                let (large, sweep) = (num(&mut i) != 0.0, num(&mut i) != 0.0);
                let p = pos2(base.x + num(&mut i), base.y + num(&mut i));
                if line.is_empty() {
                    line.push(cur);
                }
                arc(cur, rx, ry, rot, large, sweep, p, &mut line);
                cur = p;
                last_ctrl = None;
            }
            _ => i += 1,
        }
    }
    flush(&mut line, &mut out, false);
    out
}

#[allow(clippy::too_many_arguments)]
fn arc(p0: Pos2, rx: f32, ry: f32, rot_deg: f32, large: bool, sweep: bool, p1: Pos2, out: &mut Vec<Pos2>) {
    let (mut rx, mut ry) = (rx.abs(), ry.abs());
    if rx < 1e-4 || ry < 1e-4 || p0 == p1 {
        out.push(p1);
        return;
    }
    let phi = rot_deg.to_radians();
    let (cos, sin) = (phi.cos(), phi.sin());
    let (dx, dy) = ((p0.x - p1.x) / 2.0, (p0.y - p1.y) / 2.0);
    let x1 = cos * dx + sin * dy;
    let y1 = -sin * dx + cos * dy;
    let lambda = x1 * x1 / (rx * rx) + y1 * y1 / (ry * ry);
    if lambda > 1.0 {
        rx *= lambda.sqrt();
        ry *= lambda.sqrt();
    }
    let num = rx * rx * ry * ry - rx * rx * y1 * y1 - ry * ry * x1 * x1;
    let den = rx * rx * y1 * y1 + ry * ry * x1 * x1;
    let mut coef = (num / den).max(0.0).sqrt();
    if large == sweep {
        coef = -coef;
    }
    let (cxp, cyp) = (coef * rx * y1 / ry, -coef * ry * x1 / rx);
    let cx = cos * cxp - sin * cyp + (p0.x + p1.x) / 2.0;
    let cy = sin * cxp + cos * cyp + (p0.y + p1.y) / 2.0;
    let angle = |ux: f32, uy: f32, vx: f32, vy: f32| (ux * vy - uy * vx).atan2(ux * vx + uy * vy);
    let (ux, uy) = ((x1 - cxp) / rx, (y1 - cyp) / ry);
    let (vx, vy) = ((-x1 - cxp) / rx, (-y1 - cyp) / ry);
    let theta = angle(1.0, 0.0, ux, uy);
    let mut delta = angle(ux, uy, vx, vy);
    if !sweep && delta > 0.0 {
        delta -= std::f32::consts::TAU;
    } else if sweep && delta < 0.0 {
        delta += std::f32::consts::TAU;
    }
    let n = ((delta.abs() / (std::f32::consts::PI / 16.0)).ceil() as usize).max(2);
    for k in 1..=n {
        let t = theta + delta * k as f32 / n as f32;
        let (ct, st) = (t.cos(), t.sin());
        out.push(pos2(cos * rx * ct - sin * ry * st + cx, sin * rx * ct + cos * ry * st + cy));
    }
}

#[derive(Debug, PartialEq)]
enum Tok {
    Cmd(char),
    Num(f32),
}

fn tokenize(d: &str) -> Vec<Tok> {
    let b = d.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        let c = b[i] as char;
        if c.is_ascii_alphabetic() && c != 'e' && c != 'E' {
            out.push(Tok::Cmd(c));
            i += 1;
        } else if c == '-' || c == '+' || c == '.' || c.is_ascii_digit() {
            let start = i;
            i += 1;
            let mut dot = c == '.';
            while i < b.len() {
                let ch = b[i] as char;
                if ch.is_ascii_digit() {
                    i += 1;
                } else if ch == '.' && !dot {
                    dot = true;
                    i += 1;
                } else if (ch == 'e' || ch == 'E') && i + 1 < b.len() {
                    i += 1;
                    if b[i] == b'-' || b[i] == b'+' {
                        i += 1;
                    }
                } else {
                    break;
                }
            }
            out.push(Tok::Num(d[start..i].parse().unwrap_or(0.0)));
        } else {
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_glued_together() {
        assert_eq!(tokenize("a1.7 1.7 0 0 0-1.8.3"), vec![Tok::Cmd('a'), Tok::Num(1.7), Tok::Num(1.7), Tok::Num(0.0), Tok::Num(0.0), Tok::Num(0.0), Tok::Num(-1.8), Tok::Num(0.3)]);
    }

    #[test]
    fn every_icon_draws_inside_the_box() {
        use Icon::*;
        for i in [Hash, Speaker, Mic, MicOff, Head, HeadOff, Screen, ScreenOff, Hangup, Gear, Shield, Plus, X, Edit, Trash, Eye, EyeOff, Full, Download, File, Up, Down, Lock, Copy, Key, Volume, VolumeOff, Check, Window, Refresh, Logout, Search, Gamepad, Move, Camera, UserPlus, Users, Music, Next, Pause] {
            let s = parse(path(i));
            assert!(!s.is_empty(), "{i:?}");
            for (pts, _) in &s {
                for p in pts {
                    assert!(p.x > -1.0 && p.x < 25.0 && p.y > -1.0 && p.y < 25.0, "{i:?}: {p:?}");
                }
            }
        }
    }

    #[test]
    fn plus_is_two_lines() {
        let s = parse(path(Icon::Plus));
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].0, vec![pos2(12.0, 5.0), pos2(12.0, 19.0)]);
    }
}
