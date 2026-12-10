// Tela em fps CONSTANTE: o navegador só entrega quadro quando a imagem muda; aqui sai um
// quadro a cada 1/fps segundo (30 ou 60 por segundo), com a tela parada ou não.
//
// Cada quadro é criado de novo a partir de um canvas: um clone do quadro anterior
// (new VideoFrame(last)) leva o mesmo carimbo de captura e o WebRTC do Chrome descarta como
// repetido — medido: clone 20 fps, canvas 30 fps com fonte de 20 fps.
// Roda num worker porque timers da página são freados quando a aba fica em segundo plano.

let stopped = false

self.onmessage = async (e: MessageEvent) => {
  if (e.data?.stop) {
    stopped = true
    return
  }
  const { readable, writable, fps } = e.data as { readable: ReadableStream<VideoFrame>; writable: WritableStream<VideoFrame>; fps: number }
  const reader = readable.getReader()
  const writer = writable.getWriter()
  let canvas: OffscreenCanvas | null = null
  let g: OffscreenCanvasRenderingContext2D | null = null
  let ready = false

  ;(async () => {
    for (;;) {
      const { value, done } = await reader.read()
      if (done || stopped) {
        value?.close()
        break
      }
      if (!canvas || canvas.width !== value.displayWidth || canvas.height !== value.displayHeight) {
        canvas = new OffscreenCanvas(value.displayWidth, value.displayHeight)
        g = canvas.getContext('2d', { alpha: false, desynchronized: true }) as OffscreenCanvasRenderingContext2D
      }
      g!.drawImage(value, 0, 0)
      value.close()
      ready = true
    }
    stopped = true
  })()

  const interval = 1000 / fps
  let next = performance.now()
  const tick = async () => {
    if (stopped) {
      try {
        await writer.close()
      } catch {}
      return
    }
    if (ready && canvas) {
      try {
        // o gerador fecha o quadro depois de escrito
        await writer.write(new VideoFrame(canvas, { timestamp: Math.round(performance.now() * 1000) }))
      } catch {
        stopped = true
      }
    }
    next += interval
    const now = performance.now()
    if (next < now - interval) next = now // ficou para trás (máquina travou): não dispara em rajada
    setTimeout(tick, Math.max(0, next - now))
  }
  tick()
}
