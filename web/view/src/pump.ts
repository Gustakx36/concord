// Faixa de vídeo com fps constante a partir da captura de tela.
//  - Chrome/Edge/Opera: MediaStreamTrackProcessor → worker → MediaStreamTrackGenerator (sem cópia).
//  - Firefox: desenha num canvas no ritmo fixo (o ritmo vem de um worker) e usa captureStream.

export interface Pumped {
  track: MediaStreamTrack
  stop: () => void
}

export function constantFps(source: MediaStreamTrack, fps: number): Pumped {
  const w = window as any
  if (w.MediaStreamTrackProcessor && w.MediaStreamTrackGenerator) {
    const processor = new w.MediaStreamTrackProcessor({ track: source })
    const generator = new w.MediaStreamTrackGenerator({ kind: "video" }) as MediaStreamTrack & { writable: WritableStream }
    const worker = new Worker(new URL('./pump.worker.ts', import.meta.url), { type: 'module' })
    worker.postMessage({ readable: processor.readable, writable: generator.writable, fps }, [processor.readable, generator.writable])
    return {
      track: generator,
      stop: () => {
        worker.postMessage({ stop: true })
        setTimeout(() => worker.terminate(), 500)
        source.stop()
        generator.stop()
      },
    }
  }

  const video = document.createElement('video')
  video.muted = true
  video.playsInline = true
  video.srcObject = new MediaStream([source])
  void video.play()
  const canvas = document.createElement('canvas')
  const s = source.getSettings()
  canvas.width = s.width || 1280
  canvas.height = s.height || 720
  const g = canvas.getContext('2d', { alpha: false })!
  const out = canvas.captureStream(fps).getVideoTracks()[0]
  const ticker = new Worker(
    URL.createObjectURL(new Blob(['let t;onmessage=e=>{clearInterval(t);if(e.data>0)t=setInterval(()=>postMessage(0),e.data)}'], { type: 'text/javascript' })),
  )
  ticker.onmessage = () => {
    if (!video.videoWidth) return
    if (canvas.width !== video.videoWidth || canvas.height !== video.videoHeight) {
      canvas.width = video.videoWidth
      canvas.height = video.videoHeight
    }
    g.drawImage(video, 0, 0)
  }
  ticker.postMessage(1000 / fps)
  return {
    track: out,
    stop: () => {
      ticker.terminate()
      source.stop()
      out.stop()
      video.srcObject = null
    },
  }
}
