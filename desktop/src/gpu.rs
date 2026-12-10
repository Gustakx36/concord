//! Placa de vídeo: qual API gráfica usar e o que fazer quando o driver derruba a placa.
//!
//! A ordem é DirectX 12 → Vulkan → OpenGL. Se a placa "cai" (driver reiniciou, falta de
//! memória de vídeo: o "Failed to create staging buffer" do egui), o Concord marca essa API
//! como ruim neste PC, reabre sozinho na próxima e volta para o canal de voz em que estava.
//! Mais de duas quedas em 10 minutos: mostra o erro (algo maior está errado).

use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, AtomicU8, Ordering};
use std::sync::Arc;

use eframe::egui_wgpu::{self, wgpu};
use serde::{Deserialize, Serialize};

/// Argumento do processo reaberto pela recuperação.
pub const RESTART: &str = "--reiniciar";
/// canal de voz em que a pessoa está (a interface atualiza; 0 = nenhum)
pub static VOICE_CHANNEL: AtomicI64 = AtomicI64::new(0);

const ORDER: [wgpu::Backend; 3] = [wgpu::Backend::Dx12, wgpu::Backend::Vulkan, wgpu::Backend::Gl];
/// API em uso agora: posição em ORDER + 1 (0 = ainda não escolhida)
static CURRENT: AtomicU8 = AtomicU8::new(0);

#[derive(Serialize, Deserialize, Default)]
struct State {
    /// APIs que já derrubaram a placa neste PC
    ruins: Vec<String>,
    /// quando o app se reabriu sozinho (unix s)
    quedas: Vec<i64>,
}

fn path() -> PathBuf {
    crate::config::dir().join("placa.json")
}

fn load() -> State {
    std::fs::read(path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn save(s: &State) {
    let _ = std::fs::create_dir_all(crate::config::dir());
    if let Ok(b) = serde_json::to_vec(s) {
        let _ = std::fs::write(path(), b);
    }
}

fn name(b: wgpu::Backend) -> &'static str {
    match b {
        wgpu::Backend::Dx12 => "dx12",
        wgpu::Backend::Vulkan => "vulkan",
        wgpu::Backend::Gl => "gl",
        _ => "outra",
    }
}

fn backends(b: wgpu::Backend) -> wgpu::Backends {
    match b {
        wgpu::Backend::Dx12 => wgpu::Backends::DX12,
        wgpu::Backend::Vulkan => wgpu::Backends::VULKAN,
        wgpu::Backend::Gl => wgpu::Backends::GL,
        _ => wgpu::Backends::empty(),
    }
}

/// Configuração do wgpu para a janela: só as APIs que ainda não falharam aqui.
pub fn setup() -> egui_wgpu::WgpuSetup {
    let mut state = load();
    let mut order: Vec<wgpu::Backend> = ORDER.into_iter().filter(|b| !state.ruins.iter().any(|r| r == name(*b))).collect();
    if order.is_empty() {
        // todas já falharam uma vez: começa de novo (o driver pode ter sido atualizado)
        state.ruins.clear();
        save(&state);
        order = ORDER.to_vec();
    }
    let mut s = egui_wgpu::WgpuSetupCreateNew::without_display_handle();
    s.instance_descriptor.backends = order.iter().fold(wgpu::Backends::empty(), |all, b| all | backends(*b));
    s.native_adapter_selector = Some(Arc::new(move |adapters: &[wgpu::Adapter], surface: Option<&wgpu::Surface<'_>>| pick(adapters, surface, &order)));
    egui_wgpu::WgpuSetup::CreateNew(s)
}

fn rank(t: wgpu::DeviceType) -> u8 {
    match t {
        wgpu::DeviceType::DiscreteGpu => 0,
        wgpu::DeviceType::IntegratedGpu => 1,
        wgpu::DeviceType::VirtualGpu => 2,
        wgpu::DeviceType::Other => 3,
        wgpu::DeviceType::Cpu => 4,
    }
}

/// Na ordem das APIs, a melhor placa (dedicada antes da integrada) que desenha na janela.
fn pick(adapters: &[wgpu::Adapter], surface: Option<&wgpu::Surface<'_>>, order: &[wgpu::Backend]) -> Result<wgpu::Adapter, String> {
    let fits = |a: &&wgpu::Adapter| surface.is_none_or(|s| a.is_surface_supported(s));
    for b in order {
        let mut list: Vec<&wgpu::Adapter> = adapters.iter().filter(|a| a.get_info().backend == *b && a.get_info().device_type != wgpu::DeviceType::Cpu).filter(fits).collect();
        list.sort_by_key(|a| rank(a.get_info().device_type));
        if let Some(a) = list.first() {
            let info = a.get_info();
            CURRENT.store(ORDER.iter().position(|x| x == b).map(|i| i as u8 + 1).unwrap_or(0), Ordering::Relaxed);
            crate::log_line(&format!("placa de vídeo: {} ({}, driver {})", info.name, name(*b), info.driver_info));
            return Ok((*a).clone());
        }
    }
    // nada nas APIs preferidas: qualquer uma que desenhe (até a de software)
    let mut list: Vec<&wgpu::Adapter> = adapters.iter().filter(fits).collect();
    list.sort_by_key(|a| rank(a.get_info().device_type));
    list.first().map(|a| (*a).clone()).ok_or_else(|| "nenhuma placa de vídeo desenha nesta janela".to_string())
}

/// Liga os avisos da placa: erro de validação vira linha no log (o padrão do wgpu é fechar o
/// app) e placa perdida reabre o Concord.
pub fn watch(rs: &egui_wgpu::RenderState) {
    rs.device.on_uncaptured_error(Arc::new(|e: wgpu::Error| crate::log_line(&format!("placa de vídeo: {e}"))));
    rs.device.set_device_lost_callback(|reason, msg| {
        if reason == wgpu::DeviceLostReason::Destroyed {
            return;
        }
        if recover(&format!("placa perdida ({reason:?}): {msg}")) {
            std::process::exit(0);
        }
    });
}

/// O pânico veio da placa de vídeo (wgpu/egui-wgpu)?
pub fn is_gpu_failure(text: &str) -> bool {
    text.contains("wgpu") || text.contains("staging buffer") || (text.contains("Device") && text.contains("lost"))
}

/// Marca a API atual como ruim e reabre o Concord (voltando para a voz). false = já caiu
/// demais em pouco tempo; quem chamou mostra o erro.
pub fn recover(why: &str) -> bool {
    let mut state = load();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    state.quedas.retain(|t| now - t < 600);
    if state.quedas.len() >= 2 {
        crate::log_line(&format!("placa de vídeo caiu de novo, sem reabrir: {why}"));
        return false;
    }
    state.quedas.push(now);
    let current = CURRENT.load(Ordering::Relaxed);
    if current > 0 {
        let n = name(ORDER[current as usize - 1]).to_string();
        if !state.ruins.contains(&n) {
            state.ruins.push(n);
        }
    }
    save(&state);
    crate::log_line(&format!("placa de vídeo caiu, reabrindo: {why}"));
    let Ok(exe) = std::env::current_exe() else { return false };
    let mut cmd = std::process::Command::new(exe);
    cmd.arg(RESTART);
    let ch = VOICE_CHANNEL.load(Ordering::Relaxed);
    if ch > 0 {
        cmd.arg(format!("--voz={ch}"));
    }
    let ok = cmd.spawn().is_ok();
    #[cfg(windows)]
    if ok {
        crate::tray::remove_icon();
    }
    ok
}
