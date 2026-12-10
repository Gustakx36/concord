//! Ícone na bandeja do Windows (perto do relógio).
//!
//! - Fechar a janela (X) só esconde o Concord: ele continua na voz e recebendo mensagens.
//! - Clique no ícone abre de novo; botão direito → "Abrir o Concord" / "Fechar o Concord".
//! - Uma instância só: abrir o Concord de novo traz a janela que já estava aberta.

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::OnceLock;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WAIT_ABANDONED, WAIT_OBJECT_0, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{CreateMutexW, WaitForSingleObject};
use windows::Win32::UI::Shell::{Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW};
use windows::Win32::UI::WindowsAndMessaging::*;

/// janela principal (HWND do egui)
static MAIN: AtomicIsize = AtomicIsize::new(0);
/// janela escondida que recebe os cliques do ícone
static TRAY: AtomicIsize = AtomicIsize::new(0);
static ACTIVE: AtomicBool = AtomicBool::new(false);
static CTX: OnceLock<egui::Context> = OnceLock::new();

const CLASS: PCWSTR = w!("ConcordBandeja");
const WM_TRAY: u32 = WM_APP + 1;
/// outra instância pediu para a janela aparecer
const WM_SHOW: u32 = WM_APP + 2;
const ID_OPEN: usize = 1;
const ID_QUIT: usize = 2;

/// Uma instância só. `wait`: o app acabou de ser reaberto por ele mesmo (atualização ou
/// recuperação da placa de vídeo) e espera o processo antigo sair. Devolve false se já tem
/// um Concord aberto: ele foi avisado para aparecer e este processo deve sair.
pub fn single_instance(wait: bool) -> bool {
    unsafe {
        let Ok(mutex) = CreateMutexW(None, false, w!("Local\\ConcordDesktop")) else { return true };
        // o mutex fica com esta thread até o processo acabar (não fecha o handle)
        let r = WaitForSingleObject(mutex, if wait { 10_000 } else { 0 });
        if r == WAIT_OBJECT_0 || r == WAIT_ABANDONED {
            return true;
        }
        if let Ok(other) = FindWindowW(CLASS, PCWSTR::null()) {
            // deixa a outra instância vir para a frente (quem abriu agora é o primeiro plano)
            let mut pid = 0u32;
            GetWindowThreadProcessId(other, Some(&mut pid));
            let _ = AllowSetForegroundWindow(pid);
            let _ = PostMessageW(Some(other), WM_SHOW, WPARAM(0), LPARAM(0));
        }
        false
    }
}

/// O ícone está na bandeja: fechar a janela só esconde.
pub fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// Põe o ícone na bandeja. `main`: a janela do Concord.
pub fn start(main: isize, ctx: egui::Context) {
    MAIN.store(main, Ordering::Relaxed);
    let _ = CTX.set(ctx);
    let _ = std::thread::Builder::new().name("bandeja".into()).spawn(|| unsafe { run() });
}

pub fn hide_main() {
    unsafe {
        let _ = ShowWindow(HWND(MAIN.load(Ordering::Relaxed) as *mut _), SW_HIDE);
    }
}

pub fn show_main() {
    unsafe {
        let h = HWND(MAIN.load(Ordering::Relaxed) as *mut _);
        if h.is_invalid() {
            return;
        }
        let _ = ShowWindow(h, SW_SHOW);
        if IsIconic(h).as_bool() {
            let _ = ShowWindow(h, SW_RESTORE);
        }
        let _ = SetForegroundWindow(h);
    }
    if let Some(ctx) = CTX.get() {
        ctx.request_repaint();
    }
}

/// Fecha de verdade: tira o ícone e sai (a conexão cai e o servidor tira da voz).
pub fn quit() -> ! {
    crate::music::before_exit();
    remove_icon();
    crate::log_line("fechado pela bandeja");
    std::process::exit(0)
}

/// Tira o ícone da bandeja (antes de o processo sair por outro caminho).
pub fn remove_icon() {
    let h = TRAY.load(Ordering::Relaxed);
    if h != 0 {
        let nid = NOTIFYICONDATAW { cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32, hWnd: HWND(h as *mut _), uID: 1, ..Default::default() };
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        }
    }
}

unsafe fn add_icon(hwnd: HWND) -> bool {
    let module = GetModuleHandleW(None).unwrap_or_default();
    // o ícone do .exe (recurso 1), no tamanho pequeno do sistema
    let (cx, cy) = (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON));
    // MAKEINTRESOURCE(1): o ícone do Concord.exe tem o número 1
    #[allow(clippy::manual_dangling_ptr)]
    let res = PCWSTR(1 as *const u16);
    let icon = LoadImageW(Some(module.into()), res, IMAGE_ICON, cx, cy, LR_DEFAULTCOLOR)
        .map(|h| HICON(h.0))
        .or_else(|_| LoadIconW(None, IDI_APPLICATION))
        .unwrap_or_default();
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        hIcon: icon,
        ..Default::default()
    };
    for (d, s) in nid.szTip.iter_mut().zip("Concord".encode_utf16()) {
        *d = s;
    }
    Shell_NotifyIconW(NIM_ADD, &nid).as_bool()
}

static TASKBAR_CREATED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

unsafe fn run() {
    let module = GetModuleHandleW(None).unwrap_or_default();
    let class = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: module.into(), lpszClassName: CLASS, ..Default::default() };
    RegisterClassW(&class);
    // janela comum nunca mostrada (uma "message-only" não recebe o aviso de que o Explorer reiniciou)
    let Ok(hwnd) = CreateWindowExW(WINDOW_EX_STYLE(0), CLASS, w!("Concord"), WS_OVERLAPPED, 0, 0, 0, 0, None, None, Some(module.into()), None) else {
        crate::log_line("bandeja: não consegui criar a janela do ícone");
        return;
    };
    TRAY.store(hwnd.0 as isize, Ordering::Relaxed);
    TASKBAR_CREATED.store(RegisterWindowMessageW(w!("TaskbarCreated")), Ordering::Relaxed);
    if add_icon(hwnd) {
        ACTIVE.store(true, Ordering::Relaxed);
    } else {
        crate::log_line("bandeja: o Windows recusou o ícone");
    }
    let mut msg = MSG::default();
    while GetMessageW(&mut msg, None, 0, 0).as_bool() {
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
}

unsafe fn menu(hwnd: HWND) {
    let Ok(m) = CreatePopupMenu() else { return };
    let _ = AppendMenuW(m, MF_STRING, ID_OPEN, w!("Abrir o Concord"));
    let _ = AppendMenuW(m, MF_SEPARATOR, 0, PCWSTR::null());
    let _ = AppendMenuW(m, MF_STRING, ID_QUIT, w!("Fechar o Concord"));
    let _ = SetMenuDefaultItem(m, ID_OPEN as u32, 0);
    let mut pt = Default::default();
    let _ = GetCursorPos(&mut pt);
    // sem isso o menu não fecha ao clicar fora
    let _ = SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(m, TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY | TPM_BOTTOMALIGN, pt.x, pt.y, None, hwnd, None);
    let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
    let _ = DestroyMenu(m);
    match cmd.0 as usize {
        ID_OPEN => show_main(),
        ID_QUIT => quit(),
        _ => {}
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_TRAY => {
            match lparam.0 as u32 {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => show_main(),
                WM_RBUTTONUP | WM_CONTEXTMENU => menu(hwnd),
                _ => {}
            }
            LRESULT(0)
        }
        WM_SHOW => {
            show_main();
            LRESULT(0)
        }
        m if m != 0 && m == TASKBAR_CREATED.load(Ordering::Relaxed) => {
            // o Explorer reiniciou: o ícone sumiu, põe de novo
            if add_icon(hwnd) {
                ACTIVE.store(true, Ordering::Relaxed);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
