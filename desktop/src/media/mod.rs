pub mod audio;
pub mod decode;
pub mod encode;
pub mod legacy;
pub mod loopback;
pub mod opus;
pub mod poster;
pub mod quality;
pub mod screen;
pub mod session;
pub mod sounds;
pub mod voice;

/// Prioridade acima do normal para as threads de mídia (rede, decodificar, codificar): o
/// Windows não deixa um jogo ou o navegador atrasar o próximo quadro.
pub fn boost_thread() {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL};
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
    }
}

/// Os testes de captura de tela rodam um de cada vez: o Windows não deixa duplicar a mesma tela
/// duas vezes ao mesmo tempo.
#[cfg(test)]
pub static CAPTURE_TEST: std::sync::Mutex<()> = std::sync::Mutex::new(());
