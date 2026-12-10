//! Som do computador junto com a tela: WASAPI "process loopback" (Windows 10 2004+) que
//! captura tudo que toca no PC MENOS o próprio Concord. Assim a voz dos outros na chamada
//! não volta para eles pelo som da tela. Opus estéreo 128 kbps, 20 ms.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use windows::core::{implement, Interface, Ref, HRESULT};
use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0};
use windows::Win32::System::Com::{CoInitializeEx, BLOB, COINIT_MULTITHREADED};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::Win32::System::Variant::VT_BLOB;

use super::opus;

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Done(Mutex<Option<mpsc::Sender<()>>>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Done_Impl {
    fn ActivateCompleted(&self, _op: Ref<IActivateAudioInterfaceAsyncOperation>) -> windows::core::Result<()> {
        if let Some(tx) = self.0.lock().unwrap().take() {
            let _ = tx.send(());
        }
        Ok(())
    }
}

pub struct Loopback {
    stop: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Loopback {
    pub fn start(packets: mpsc::Sender<Vec<u8>>) -> Result<Loopback, String> {
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let worker = std::thread::Builder::new()
            .name("som-da-tela".into())
            .spawn(move || {
                let client = match unsafe { open() } {
                    Ok(c) => {
                        let _ = ready_tx.send(Ok(()));
                        c
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };
                unsafe { run(client, flag, packets) };
            })
            .map_err(|e| e.to_string())?;
        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => Ok(Loopback { stop, worker: Some(worker) }),
            Ok(Err(e)) => Err(e),
            Err(_) => Err("o Windows não respondeu à captura do som".into()),
        }
    }
}

impl Drop for Loopback {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

struct Client {
    audio: IAudioClient,
    capture: IAudioCaptureClient,
    event: windows::Win32::Foundation::HANDLE,
}

unsafe fn open() -> Result<Client, String> {
    let e = |e: windows::core::Error| e.to_string();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let params = AUDIOCLIENT_ACTIVATION_PARAMS {
            ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
            Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                    TargetProcessId: std::process::id(),
                    ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
                },
            },
        };
        // ManuallyDrop: soltar um PROPVARIANT chama PropVariantClear, que liberaria o blob
        // (aqui ele aponta para `params`, na pilha) e corromperia o heap
        let pv = std::mem::ManuallyDrop::new(PROPVARIANT {
            Anonymous: PROPVARIANT_0 {
                Anonymous: std::mem::ManuallyDrop::new(PROPVARIANT_0_0 {
                    vt: VT_BLOB,
                    Anonymous: PROPVARIANT_0_0_0 {
                        blob: BLOB { cbSize: std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32, pBlobData: &params as *const _ as *mut u8 },
                    },
                    ..Default::default()
                }),
            },
        });
        let (tx, rx) = mpsc::channel();
        let handler: IActivateAudioInterfaceCompletionHandler = Done(Mutex::new(Some(tx))).into();
        let op = ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, &IAudioClient::IID, Some(&*pv), &handler)
            .map_err(|err| format!("som do computador indisponível (precisa do Windows 10 versão 2004 ou mais novo): {err}"))?;
        rx.recv_timeout(Duration::from_secs(5)).map_err(|_| "ativação do som não respondeu".to_string())?;
        let mut hr = HRESULT(0);
        let mut unknown = None;
        op.GetActivateResult(&mut hr, &mut unknown).map_err(e)?;
        hr.ok().map_err(e)?;
        let audio: IAudioClient = unknown.ok_or("sem cliente de áudio")?.cast().map_err(e)?;

        let format = WAVEFORMATEX {
            wFormatTag: 3, // WAVE_FORMAT_IEEE_FLOAT
            nChannels: 2,
            nSamplesPerSec: opus::RATE,
            nAvgBytesPerSec: opus::RATE * 8,
            nBlockAlign: 8,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        audio
            .Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
                200_000,
                0,
                &format,
                None,
            )
            .map_err(e)?;
        let event = CreateEventW(None, false, false, None).map_err(e)?;
        audio.SetEventHandle(event).map_err(e)?;
        let capture: IAudioCaptureClient = audio.GetService().map_err(e)?;
        audio.Start().map_err(e)?;
        Ok(Client { audio, capture, event })
    }
}

unsafe fn run(c: Client, stop: Arc<AtomicBool>, packets: mpsc::Sender<Vec<u8>>) {
    let Ok(mut enc) = opus::Encoder::new(2, false) else { return };
    let mut acc: Vec<f32> = Vec::with_capacity(opus::FRAME * 4);
    while !stop.load(Ordering::Relaxed) {
        if unsafe { WaitForSingleObject(c.event, 100) } != WAIT_OBJECT_0 {
            continue;
        }
        loop {
            let Ok(n) = (unsafe { c.capture.GetNextPacketSize() }) else { break };
            if n == 0 {
                break;
            }
            let mut data = std::ptr::null_mut();
            let mut frames = 0u32;
            let mut flags = 0u32;
            if unsafe { c.capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None) }.is_err() {
                break;
            }
            let count = frames as usize * 2;
            if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                acc.extend(std::iter::repeat_n(0.0, count));
            } else {
                acc.extend_from_slice(unsafe { std::slice::from_raw_parts(data as *const f32, count) });
            }
            unsafe {
                let _ = c.capture.ReleaseBuffer(frames);
            }
        }
        while acc.len() >= opus::FRAME * 2 {
            if let Some(pkt) = enc.encode(&acc[..opus::FRAME * 2]) {
                if packets.send(pkt).is_err() {
                    return;
                }
            }
            acc.drain(..opus::FRAME * 2);
        }
    }
    unsafe {
        let _ = c.audio.Stop();
        let _ = CloseHandle(c.event);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn captures_system_sound() {
        let (tx, rx) = std::sync::mpsc::channel();
        let lb = super::Loopback::start(tx).expect("loopback");
        std::thread::sleep(std::time::Duration::from_secs(2));
        drop(lb);
        // sem nada tocando no PC o Windows pode não entregar nada; o teste é não cair
        println!("pacotes do som do computador em 2 s: {}", rx.try_iter().count());
    }
}
