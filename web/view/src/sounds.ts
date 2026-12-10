// Sons curtos da interface, sintetizados na hora (sem arquivos): entrar, alguém entrar/sair da
// voz, começar/parar de compartilhar a tela. Desligáveis nos ajustes.
import { prefs } from './state'

export type Sound = 'login' | 'join' | 'leave' | 'screenOn' | 'screenOff'

/** notas (Hz), início (s) e duração (s) de cada som */
const SOUNDS: Record<Sound, [number, number, number][]> = {
  login: [
    [523.25, 0, 0.22],
    [659.25, 0.07, 0.22],
    [783.99, 0.14, 0.32],
  ],
  join: [
    [587.33, 0, 0.14],
    [880, 0.09, 0.22],
  ],
  leave: [
    [880, 0, 0.14],
    [587.33, 0.09, 0.22],
  ],
  screenOn: [
    [659.25, 0, 0.1],
    [987.77, 0.06, 0.1],
    [1318.5, 0.12, 0.2],
  ],
  screenOff: [
    [1318.5, 0, 0.1],
    [987.77, 0.06, 0.1],
    [659.25, 0.12, 0.2],
  ],
}

let ctx: AudioContext | null = null
let last = 0

export function play(sound: Sound) {
  if (!prefs.value.sounds) return
  // várias mudanças juntas (ex.: entrar num canal cheio) tocam um som só
  const now = performance.now()
  if (now - last < 150) return
  last = now
  try {
    ctx ??= new AudioContext({ latencyHint: 'interactive' })
    if (ctx.state === 'suspended') void ctx.resume()
    const out = ctx.createGain()
    out.gain.value = 0.18 * prefs.value.masterGain
    out.connect(ctx.destination)
    const t0 = ctx.currentTime + 0.01
    for (const [freq, start, dur] of SOUNDS[sound]) {
      const osc = ctx.createOscillator()
      const env = ctx.createGain()
      osc.type = 'sine'
      osc.frequency.value = freq
      // ataque rápido e queda suave: "plim", sem estalo
      env.gain.setValueAtTime(0, t0 + start)
      env.gain.linearRampToValueAtTime(1, t0 + start + 0.012)
      env.gain.exponentialRampToValueAtTime(0.001, t0 + start + dur)
      osc.connect(env).connect(out)
      osc.start(t0 + start)
      osc.stop(t0 + start + dur + 0.02)
    }
  } catch {
    /* navegador sem áudio: segue sem som */
  }
}
