//! Ajustes: perfil (nome e foto), microfone, saída, volumes, medidor, qualidade da tela,
//! conta e versão.

use egui::{pos2, vec2, CornerRadius, Rect, RichText, Sense, Stroke, StrokeKind, Ui};

use super::widgets::*;
use crate::media::audio::{self, Devices};
use crate::media::voice::VoiceCmd;
use crate::config::{Prefs, PROFILE_CUSTOM, PROFILE_ISOLATION, PROFILE_STUDIO};
use crate::net::Core;

pub struct Settings {
    devices: Devices,
    /// nome sendo editado (começa com o atual)
    display: Option<String>,
}

/// Lista de dispositivos ("Padrão do sistema" + os do Windows).
fn device_combo(ui: &mut Ui, id: &str, list: &[(String, String)], value: &mut String) {
    let name = if value.is_empty() { None } else { list.iter().find(|(i, _)| i == value).map(|(_, n)| n.clone()) };
    let selected = name.unwrap_or_else(|| "Padrão do sistema".into());
    ui.scope(|ui| {
        ui.spacing_mut().button_padding = vec2(12.0, 9.0);
        egui::ComboBox::from_id_salt(id).width(ui.available_width()).selected_text(selected).show_ui(ui, |ui| {
            ui.set_min_width(300.0);
            ui.selectable_value(value, String::new(), "Padrão do sistema");
            for (id, name) in list {
                ui.selectable_value(value, id.clone(), name);
            }
        });
    });
}

fn label(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(13.5).color(MUTED));
}

/// Perfil de entrada (como no Discord): Isolamento de Voz, Estúdio ou Personalizado, que abre
/// os ajustes avulsos. Vale na hora, sem reabrir o microfone.
fn input_profile(ui: &mut Ui, core: &Core, p: &Prefs) {
    label(ui, "Perfil de entrada");
    let current = p.input_profile();
    let options = [
        (PROFILE_ISOLATION, "Isolamento de Voz", "Só a sua voz: o Concord tira o ruído"),
        (PROFILE_STUDIO, "Estúdio", "Microfone puro, sem processamento"),
        (PROFILE_CUSTOM, "Personalizado", "Escolha cada ajuste"),
    ];
    for (id, title, sub) in options {
        if radio(ui, current == id, title, sub).clicked() && current != id {
            core.update_prefs(move |x| x.input_profile = id.to_string(), false);
        }
    }
    if current != PROFILE_CUSTOM {
        return;
    }
    ui.add_space(6.0);
    ui.indent("perfil-personalizado", |ui| {
        ui.spacing_mut().item_spacing.y = 8.0;
        let mut ns = p.noise_suppression;
        if toggle(ui, &mut ns, "Supressão de ruído").on_hover_text("Tira barulho de fundo (teclado, ventilador, rua) da sua voz").changed() {
            core.update_prefs(move |x| x.noise_suppression = ns, false);
        }
        let mut ec = p.echo_cancel;
        if toggle(ui, &mut ec, "Cancelamento de eco").on_hover_text("Não deixa o som da sua caixa voltar pelo microfone").changed() {
            core.update_prefs(move |x| x.echo_cancel = ec, false);
        }
        let mut ag = p.auto_gain;
        if toggle(ui, &mut ag, "Ganho automático").on_hover_text("Deixa sua voz sempre no mesmo volume").changed() {
            core.update_prefs(move |x| x.auto_gain = ag, false);
        }
        let mut vg = p.voice_gate;
        if toggle(ui, &mut vg, "Portão de voz").on_hover_text("Fecha o microfone quando você não está falando").changed() {
            core.update_prefs(move |x| x.voice_gate = vg, false);
        }
    });
}

impl Settings {
    /// Foto (clique troca) e o nome que aparece para os outros.
    fn profile(&mut self, ui: &mut Ui, core: &Core) {
        let (name, current, has_photo, share) = {
            let s = core.store.lock().unwrap();
            let name = s.me.as_ref().map(|m| m.name.clone()).unwrap_or_default();
            let p = s.person(&name);
            (name.clone(), p.and_then(|p| p.display.clone()).unwrap_or_default(), p.is_some_and(|p| p.avatar.is_some()), core.prefs.lock().unwrap().share_game)
        };
        let display = self.display.get_or_insert_with(|| current.clone());
        ui.horizontal(|ui| {
            let (rect, resp) = ui.allocate_exact_size(vec2(72.0, 72.0), Sense::click());
            paint_avatar(ui.painter(), rect.center(), &name, 72.0, false, PANEL);
            if resp.hovered() {
                ui.painter().circle_filled(rect.center(), 36.0, egui::Color32::from_black_alpha(150));
                super::icons::paint(ui.painter(), Rect::from_center_size(rect.center(), vec2(24.0, 24.0)), Icon::Camera, egui::Color32::WHITE);
            }
            if resp.on_hover_text("Trocar a foto").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                if let Some(path) = rfd::FileDialog::new().add_filter("Imagem", &["png", "jpg", "jpeg", "gif", "webp"]).pick_file() {
                    core.upload_avatar(path);
                }
            }
            ui.add_space(10.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                ui.horizontal(|ui| {
                    let edit = ui.add(text_field(display, &name).desired_width(ui.available_width() - 90.0).char_limit(32));
                    let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    let changed = display.trim() != current.trim();
                    if (ui.add_enabled(changed, Btn::primary("Salvar").small()).clicked() || (enter && changed)) && changed {
                        core.set_display(display.clone());
                    }
                });
                ui.horizontal(|ui| {
                    ui.label(small(format!("Login: {name}")));
                    if has_photo {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.add(Btn::ghost("Tirar a foto").small()).clicked() {
                                core.act("DELETE", "/api/me/avatar".into(), None);
                            }
                        });
                    }
                });
            });
        });
        ui.add_space(10.0);
        let mut on = share;
        if toggle(ui, &mut on, "Mostrar o jogo que estou jogando").changed() {
            core.update_prefs(move |x| x.share_game = on, false);
            if !on {
                core.set_activity(None);
            }
        }
    }

    pub fn open(core: &Core) -> Settings {
        // o medidor precisa do microfone ligado mesmo fora da chamada
        core.voice.send(VoiceCmd::MicTest(true));
        Settings { devices: audio::devices(), display: None }
    }

    /// Devolve false quando a janela fecha.
    pub fn show(&mut self, ctx: &egui::Context, core: &Core) -> bool {
        let p = core.prefs.lock().unwrap().clone();
        let level = core.voice.ui.lock().unwrap().mic_level;
        let open = modal(ctx, "ajustes", "Ajustes", 520.0, |ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
            settings_section(ui, "Perfil", false, |ui| self.profile(ui, core));
            settings_section(ui, "Voz", false, |ui| {
                ui.horizontal(|ui| {
                    label(ui, "Microfone");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(IconBtn::new(Icon::Refresh, "Atualizar a lista de dispositivos").size(24.0, 15.0)).clicked() {
                            self.devices = audio::devices();
                        }
                    });
                });
                let mut mic = p.mic_id.clone();
                device_combo(ui, "mic", &self.devices.inputs, &mut mic);
                if mic != p.mic_id {
                    core.update_prefs(move |x| x.mic_id = mic, true);
                }
                // medidor: fale para ver a barra mexer
                ui.add_space(2.0);
                let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 8.0), Sense::hover());
                ui.painter().rect_filled(rect, CornerRadius::same(4), BG);
                ui.painter().rect_stroke(rect, CornerRadius::same(4), Stroke::new(1.0, LINE), StrokeKind::Inside);
                let f = (level * 4.0).min(1.0);
                if f > 0.01 {
                    let fill = Rect::from_min_max(rect.min, pos2(rect.left() + rect.width() * f, rect.bottom()));
                    ui.painter().rect_filled(fill, CornerRadius::same(4), OK);
                }
                ui.add_space(12.0);
                input_profile(ui, core, &p);
                ui.add_space(12.0);
                let mut so = p.sounds;
                if toggle(ui, &mut so, "Sons").on_hover_text("Entrar e sair da voz, tela, assistir, mutar e desligar o som").changed() {
                    core.update_prefs(move |x| x.sounds = so, false);
                }
                ui.add_space(8.0);
                if let Some(g) = volume_row(ui, "Volume do microfone", p.mic_gain) {
                    core.update_prefs(move |x| x.mic_gain = g, false);
                }
                ui.add_space(12.0);
                label(ui, "Saída de áudio");
                let mut out = p.out_id.clone();
                device_combo(ui, "saida", &self.devices.outputs, &mut out);
                if out != p.out_id {
                    core.update_prefs(move |x| x.out_id = out, true);
                }
                ui.add_space(8.0);
                if let Some(m) = volume_row(ui, "Volume geral", p.master_gain) {
                    core.update_prefs(move |x| x.master_gain = m, false);
                }
                ui.add_space(4.0);
                ui.label(small("Volume de cada pessoa: clique no nome dela na voz."));
            });

            settings_section(ui, "Tela", false, |ui| {
                let mut q = crate::media::quality::preset(&p.quality).wire.to_string();
                if segmented(ui, &mut q, super::QUALITY_OPTIONS, 220.0) {
                    let q2 = q.clone();
                    core.update_prefs(move |x| x.quality = q2, false);
                }
                ui.add_space(8.0);
                let mut sa = p.screen_audio;
                if toggle(ui, &mut sa, "Som do computador").changed() {
                    core.update_prefs(move |x| x.screen_audio = sa, false);
                }
            });

            settings_section(ui, "Conta", true, |ui| {
                let (name, admin, version) = {
                    let s = core.store.lock().unwrap();
                    (s.me.as_ref().map(|m| m.name.clone()).unwrap_or_default(), s.me.as_ref().is_some_and(|m| m.admin), s.version.clone())
                };
                ui.horizontal(|ui| {
                    avatar(ui, &name, 38.0, false);
                    ui.add_space(4.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.label(bold(&name).size(15.0));
                        ui.label(small(if admin { "administrador" } else { "membro" }));
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(Btn::danger("Sair").icon(Icon::Logout).small()).on_hover_text("Sair deste computador (a chave sai daqui)").clicked() {
                            core.logout();
                        }
                    });
                });
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    let server = if version.is_empty() { String::new() } else { format!(" · servidor {version}") };
                    ui.label(small(format!("Versão {}{server}", env!("CARGO_PKG_VERSION"))));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(Btn::ghost("Procurar atualização").icon(Icon::Refresh).small()).clicked() {
                            core.check_update();
                            core.toast("Procurando versão nova…", false);
                        }
                    });
                });
            });
        });
        if !open {
            core.voice.send(VoiceCmd::MicTest(false));
        } else {
            // medidor do microfone vivo enquanto a janela está aberta
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        open
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ajustes → Voz com cada perfil de entrada, desenhados pela placa de vídeo sem abrir janela
    /// (nem o microfone): CONCORD_SNAPSHOT_DIR=pasta cargo test settings_snapshots -- --ignored
    #[test]
    #[ignore]
    fn settings_snapshots() {
        let Ok(dir) = std::env::var("CONCORD_SNAPSHOT_DIR") else { return };
        let home = std::env::temp_dir().join("concord-teste-ajustes");
        let _ = std::fs::create_dir_all(&home);
        let _ = std::fs::remove_file(home.join("config.json"));
        std::env::set_var("CONCORD_HOME", &home);
        std::env::set_var("CONCORD_SERVER", "http://127.0.0.1:9");
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let slot: std::rc::Rc<std::cell::RefCell<Option<Core>>> = Default::default();
        let s2 = slot.clone();
        let mut settings = Settings { devices: Devices { inputs: vec![("1".into(), "Microfone (HyperX)".into())], outputs: vec![] }, display: None };
        let mut first = true;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(760.0, 1250.0)).wgpu().build_ui(move |ui| {
            if first {
                first = false;
                setup_fonts(ui.ctx());
                setup_style(ui.ctx());
                return;
            }
            if let Some(core) = s2.borrow().as_ref() {
                settings.show(ui.ctx(), core);
            }
        });
        let core = Core::start(rt.handle().clone(), h.ctx.clone());
        *slot.borrow_mut() = Some(core.clone());
        for (profile, name) in [(PROFILE_ISOLATION, "1-isolamento"), (PROFILE_STUDIO, "2-estudio"), (PROFILE_CUSTOM, "3-personalizado")] {
            core.update_prefs(|p| p.input_profile = profile.into(), false);
            for _ in 0..15 {
                h.step();
            }
            h.render().expect("desenhar").save(format!("{dir}/{name}.png")).unwrap();
        }
        drop(h);
    }
}
