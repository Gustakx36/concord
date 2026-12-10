//! Concord para Windows: chat, voz e tela, nativo (Rust + egui + WebRTC/str0m + Media Foundation).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod games;
mod gpu;
mod media;
mod music;
mod net;
#[cfg(windows)]
mod tray;
mod ui;
mod update;

use std::io::Write;
use std::time::{Duration, Instant};

pub(crate) fn log_line(text: &str) {
    let dir = config::dir();
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("concord.log")) {
        let _ = writeln!(f, "[{}] {text}", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"));
    }
}

/// O Windows, por padrão, acorda as threads a cada ~15,6 ms e, com a janela em segundo plano
/// (Windows 11), ainda corta o clock e ignora timers precisos do app. Para voz e tela isso vira
/// travada: a rede é lida atrasada e o quadro sai fora do ritmo. Aqui o app pede timer de 1 ms
/// e sai do modo de economia ("EcoQoS") mesmo minimizado.
#[cfg(windows)]
fn tune_windows() {
    use windows::Win32::Media::timeBeginPeriod;
    use windows::Win32::System::Threading::{
        GetCurrentProcess, ProcessPowerThrottling, SetProcessInformation, PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION, PROCESS_POWER_THROTTLING_STATE,
    };
    unsafe {
        timeBeginPeriod(1);
        let state = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED | PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION,
            StateMask: 0,
        };
        let _ = SetProcessInformation(GetCurrentProcess(), ProcessPowerThrottling, &state as *const _ as *const _, std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32);
    }
}

fn main() {
    #[cfg(windows)]
    tune_windows();
    // falha inesperada vai para %APPDATA%\Concord\concord.log (e aparece numa caixa de aviso)
    std::panic::set_hook(Box::new(|info| {
        let msg = format!("falha: {info}");
        log_line(&msg);
        // a placa de vídeo caiu (driver reiniciou, sem memória de vídeo): reabre sozinho
        if gpu::is_gpu_failure(&msg) && gpu::recover(&msg) {
            return;
        }
        let _ = rfd::MessageDialog::new().set_title("Concord").set_description(format!("O Concord encontrou um erro e vai fechar.\n\n{msg}")).show();
    }));
    let after_update = update::on_launch();
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).thread_name("concord-rede").enable_all().build().expect("runtime");

    let args: Vec<String> = std::env::args().collect();
    if cfg!(debug_assertions) && args.get(1).map(String::as_str) == Some("--probe") {
        probe(&rt, &args[2..]);
        return;
    }
    if cfg!(debug_assertions) && args.get(1).map(String::as_str) == Some("--probe-musica") {
        probe_music(&rt, &args[2..]);
        return;
    }
    // uma instância só: abrir de novo traz a que já está aberta (na bandeja, por exemplo)
    let restarted = args.iter().any(|a| a == gpu::RESTART);
    #[cfg(windows)]
    if !tray::single_instance(restarted || after_update) {
        return;
    }
    let rejoin: Option<i64> = args.iter().find_map(|a| a.strip_prefix("--voz=")).and_then(|v| v.parse().ok());

    let icon = image::load_from_memory(include_bytes!(concat!(env!("OUT_DIR"), "/concord.png"))).ok().map(|i| {
        let rgba = i.to_rgba8();
        egui::IconData { width: rgba.width(), height: rgba.height(), rgba: rgba.into_raw() }
    });
    let mut viewport = egui::ViewportBuilder::default().with_title("Concord").with_inner_size([1200.0, 760.0]).with_min_inner_size([760.0, 480.0]).with_app_id("Concord");
    if let Some(icon) = icon {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Wgpu,
        // no máximo um quadro na fila da placa: a tela assistida aparece sem atraso extra
        wgpu_options: eframe::egui_wgpu::WgpuConfiguration { surface: eframe::egui_wgpu::SurfaceConfig::LOW_LATENCY, wgpu_setup: gpu::setup(), ..Default::default() },
        ..Default::default()
    };
    let handle = rt.handle().clone();
    let res = eframe::run_native(
        "Concord",
        options,
        Box::new(move |cc| {
            ui::widgets::setup_fonts(&cc.egui_ctx);
            ui::widgets::setup_style(&cc.egui_ctx);
            if let Some(rs) = &cc.wgpu_render_state {
                gpu::watch(rs);
                ui::video::init(rs);
            }
            #[cfg(windows)]
            {
                use raw_window_handle::{HasWindowHandle, RawWindowHandle};
                if let Ok(h) = cc.window_handle() {
                    if let RawWindowHandle::Win32(w) = h.as_raw() {
                        tray::start(w.hwnd.get(), cc.egui_ctx.clone());
                    }
                }
            }
            let core = net::Core::start(handle, cc.egui_ctx.clone());
            ui::faces::init(&core);
            games::start(core.clone());
            if let Some(ch) = rejoin {
                core.voice.send(media::voice::VoiceCmd::RejoinWhenReady(ch));
            }
            if restarted {
                core.toast("A placa de vídeo travou e o Concord reabriu sozinho.", false);
            }
            // a cada 30 min procura versão nova
            let c = core.clone();
            core.spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_secs(30 * 60)).await;
                    c.check_update();
                }
            });
            Ok(Box::new(ui::App::new(core, after_update)))
        }),
    );
    if let Err(e) = res {
        log_line(&format!("janela: {e}"));
        let _ = rfd::MessageDialog::new()
            .set_title("Concord")
            .set_description(format!("Não consegui abrir a janela (placa de vídeo/driver): {e}\n\nAtualize o driver de vídeo ou use o Concord pelo navegador."))
            .show();
    }
}

/// Teste automático sem janela (só no build de desenvolvimento):
/// concord --probe CHAVE CANAL SEGUNDOS [tela] [assistir=NOME]
fn probe(rt: &tokio::runtime::Runtime, args: &[String]) {
    use media::voice::{Status, VoiceCmd};
    let key = args.first().cloned().unwrap_or_default();
    let channel: i64 = args.get(1).and_then(|c| c.parse().ok()).unwrap_or(2);
    let secs: u64 = args.get(2).and_then(|c| c.parse().ok()).unwrap_or(10);
    let share = args.iter().any(|a| a == "tela");
    let watch = args.iter().find_map(|a| a.strip_prefix("assistir=")).map(str::to_string);
    let ctx = egui::Context::default();
    let core = net::Core::start(rt.handle().clone(), ctx);
    core.login(key);
    let wait = |what: &str, secs: u64, ok: &dyn Fn() -> bool| {
        let t = Instant::now();
        while !ok() {
            if t.elapsed() > Duration::from_secs(secs) {
                println!("FALHOU: {what}");
                std::process::exit(1);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        println!("ok   {what} ({} ms)", t.elapsed().as_millis());
    };
    wait("login e WebSocket", 15, &|| core.store.lock().unwrap().phase == net::Phase::Online);
    // canal 0 = o primeiro canal de voz que a chave pode ver
    let channel = if channel == 0 {
        core.store.lock().unwrap().channels.iter().find(|c| c.kind == concord_shared::ChannelKind::Voice).map(|c| c.id).unwrap_or(2)
    } else {
        channel
    };
    core.voice.send(VoiceCmd::Join(channel));
    wait("mídia conectada (WebRTC até o binário)", 25, &|| core.voice.ui.lock().unwrap().status == Status::Connected);
    if share {
        let src = media::screen::sources().into_iter().find(|s| matches!(s.source, media::screen::Source::Monitor(_)));
        match src {
            Some(s) => {
                println!("     compartilhando: {}", s.label);
                core.voice.send(VoiceCmd::StartScreen { source: s.source, quality: "1080p30".into(), audio: !args.iter().any(|a| a == "sem-som") });
            }
            None => println!("FALHOU: nenhuma tela para compartilhar"),
        }
    }
    if let Some(w) = &watch {
        let w = w.clone();
        wait("a outra pessoa compartilhando", 20, &|| core.store.lock().unwrap().voice.get(&channel).is_some_and(|m| m.iter().any(|m| m.name == w && m.screen.is_some())));
        core.voice.send(VoiceCmd::Watch(w));
    }
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(secs) {
        std::thread::sleep(Duration::from_secs(1));
        let v = core.voice.ui.lock().unwrap();
        let screens: Vec<String> = v.screens.iter().filter_map(|(u, s)| s.info().map(|([w, h], fps)| format!("{u}: {w}x{h} {fps:.0} fps"))).collect();
        println!(
            "     {:?} falando={:?} mic={:.3} tela={} enviando={:.0}fps {}kbps (alvo {}) codificador={} assistindo=[{}]",
            v.status,
            v.speaking,
            v.mic_level,
            v.sharing.as_ref().map(|s| s.quality.as_str()).unwrap_or("-"),
            v.sent_fps,
            v.sent_kbps,
            v.target_kbps,
            v.encoder,
            screens.join(", ")
        );
    }
    core.voice.send(VoiceCmd::Leave);
    std::thread::sleep(Duration::from_millis(500));
}

/// Teste automático da música (só no build de desenvolvimento): entra na voz, põe as faixas na
/// fila e transmite o bot. Com ESCUTIFY_SERVER/ESCUTIFY_KEY apontando para um Escutify de teste.
/// concord --probe-musica CHAVE CANAL SEGUNDOS FAIXA[,FAIXA…] [parar]
fn probe_music(rt: &tokio::runtime::Runtime, args: &[String]) {
    use media::voice::{Status, VoiceCmd};
    let key = args.first().cloned().unwrap_or_default();
    let channel: i64 = args.get(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    let secs: u64 = args.get(2).and_then(|c| c.parse().ok()).unwrap_or(20);
    let tracks: Vec<String> = args.get(3).map(|t| t.split(',').map(str::to_string).collect()).unwrap_or_default();
    let stop = args.iter().any(|a| a == "parar");
    let ctx = egui::Context::default();
    let core = net::Core::start(rt.handle().clone(), ctx);
    core.login(key);
    let wait = |what: &str, secs: u64, ok: &dyn Fn() -> bool| {
        let t = Instant::now();
        while !ok() {
            if t.elapsed() > Duration::from_secs(secs) {
                println!("FALHOU: {what}");
                std::process::exit(1);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        println!("ok   {what} ({} ms)", t.elapsed().as_millis());
    };
    wait("login e WebSocket", 15, &|| core.store.lock().unwrap().phase == net::Phase::Online);
    let channel = if channel == 0 {
        core.store.lock().unwrap().channels.iter().find(|c| c.kind == concord_shared::ChannelKind::Voice).map(|c| c.id).unwrap_or(2)
    } else {
        channel
    };
    core.voice.send(VoiceCmd::Join(channel));
    wait("minha voz conectada", 25, &|| core.voice.ui.lock().unwrap().status == Status::Connected);
    let m = music::Music::get(&core);
    wait("estado da música no Escutify", 15, &|| m.ui().state.is_some());
    let admin = m.ui().state.as_ref().is_some_and(|s| s.me.concord_admin);
    if m.ui().state.as_ref().is_some_and(|s| s.bot.is_none()) {
        if !admin {
            println!("FALHOU: o bot não existe e esta chave não é de admin");
            std::process::exit(1);
        }
        m.setup_bot();
        wait("bot criado no Concord e guardado no Escutify", 20, &|| m.ui().state.as_ref().is_some_and(|s| s.bot.is_some()));
    }
    for t in &tracks {
        let track = if t.starts_with("yt_") {
            music::Track { id: t.clone(), title: t.clone(), ..Default::default() }
        } else {
            m.search(t.clone());
            wait(&format!("busca \"{t}\""), 60, &|| !m.ui().search.loading);
            let r = m.ui().search.results.first().cloned();
            match r {
                Some(r) => r,
                None => {
                    println!("FALHOU: nada encontrado para \"{t}\"");
                    std::process::exit(1);
                }
            }
        };
        m.add(&track);
        std::thread::sleep(Duration::from_millis(600));
    }
    let bot = music::bot_name().unwrap_or_default();
    if !tracks.is_empty() {
        wait("este app transmitindo o bot", 20, &|| m.hosting());
        wait("bot na call", 25, &|| core.store.lock().unwrap().voice.get(&channel).is_some_and(|l| l.iter().any(|x| x.name == bot)));
    }
    if args.iter().any(|a| a == "sair-da-voz") {
        // eu saio da call; o bot continua (só ele na call: sai sozinho depois de 1 min)
        core.voice.send(VoiceCmd::Leave);
    }
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(secs) {
        std::thread::sleep(Duration::from_secs(1));
        let pos = m.position_ms();
        let (cur, queue, host) = {
            let st = m.ui().state.clone().unwrap_or_default();
            (st.current.map(|c| format!("{}{}", c.track.title, if c.paused { " (pausa)" } else { "" })), st.queue.len(), st.host.map(|h| h.name))
        };
        let members: Vec<String> = core.store.lock().unwrap().voice.get(&channel).map(|l| l.iter().map(|x| x.name.clone()).collect()).unwrap_or_default();
        let speaking = core.voice.ui.lock().unwrap().speaking.contains(&bot);
        println!("     tocando={cur:?} pos={:.1}s fila={queue} anfitrião={host:?} transmitindo={} bot_soando={speaking} na_call={members:?}", pos as f64 / 1000.0, m.hosting());
    }
    if stop {
        m.stop();
        wait("bot fora da call", 15, &|| !core.store.lock().unwrap().voice.get(&channel).is_some_and(|l| l.iter().any(|x| x.name == bot)));
    }
    core.voice.send(VoiceCmd::Leave);
    music::before_exit();
    std::thread::sleep(Duration::from_millis(500));
}
