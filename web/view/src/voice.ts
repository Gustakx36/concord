// Voz e tela no navegador (WebRTC). O servidor sempre faz a oferta; aqui só respondemos.
//
// Áudio: microfone (com cancelamento de eco/ruído do navegador) → ganho do microfone → faixa
// enviada. Cada áudio recebido → ganho próprio (volume da pessoa ou da tela dela) → volume
// geral → saída. Por isso dá para baixar/aumentar cada pessoa e cada tela de 0 a 200%.
import { signal } from '@preact/signals'
import { constantFps, type Pumped } from './pump'
import { play } from './sounds'
import { me, prefs, screenVolumeOf, shown, toast, voiceVolumeOf } from './state'
import { QUALITIES, type ClientMsg, type ModAction, type Quality, type TrackInfo, type VoiceMember } from './types'

export interface VoiceUi {
  channel: number | null
  status: 'idle' | 'connecting' | 'connected'
  muted: boolean
  deafened: boolean
  sharing: { quality: Quality; audio: boolean } | null
  watching: string[]
}
export const voice = signal<VoiceUi>({ channel: null, status: 'idle', muted: false, deafened: false, sharing: null, watching: [] })
/** quem está falando agora (inclui a própria pessoa) */
export const speaking = signal<Record<string, boolean>>({})
/** telas que estou assistindo: pessoa → vídeo */
export const screens = signal<Record<string, MediaStream>>({})
/** nível do microfone 0–1 (medidor dos ajustes) */
export const micLevel = signal(0)

let sendMsg: (m: ClientMsg) => void = () => {}
export function bindSender(fn: (m: ClientMsg) => void) {
  sendMsg = fn
}

let ctx: AudioContext | null = null
let master: GainNode
let micGain: GainNode
let micAnalyser: AnalyserNode
let micDest: MediaStreamAudioDestinationNode
let micStream: MediaStream | null = null
let micSource: MediaStreamAudioSourceNode | null = null
let micTesting = false
let pc: RTCPeerConnection | null = null
let tracks: TrackInfo[] = []
let negotiation: Promise<void> = Promise.resolve()
let screen: { stream: MediaStream; video: MediaStreamTrack; audio: MediaStreamTrack | null; pump: Pumped } | null = null
let mutedBeforeDeafen = false
let rejoin: number | null = null
let levelTimer = 0
/** quem está no meu canal de voz (nome → compartilhando a tela), para os sons; null = fora da voz */
let roster: Map<string, boolean> | null = null

interface Remote {
  info: TrackInfo
  track: MediaStreamTrack
  el?: HTMLAudioElement
  source?: MediaStreamAudioSourceNode
  gain?: GainNode
  analyser?: AnalyserNode
}
const remotes = new Map<string, Remote>()

const myName = () => me.value?.name ?? ''
const patch = (p: Partial<VoiceUi>) => (voice.value = { ...voice.value, ...p })

function ensureAudio() {
  if (!ctx) {
    ctx = new AudioContext({ latencyHint: 'interactive', sampleRate: 48000 })
    master = ctx.createGain()
    master.connect(ctx.destination)
    micGain = ctx.createGain()
    micAnalyser = ctx.createAnalyser()
    micAnalyser.fftSize = 512
    micDest = ctx.createMediaStreamDestination()
    micGain.connect(micDest)
    micGain.connect(micAnalyser)
    void applyOutput()
  }
  if (ctx.state === 'suspended') void ctx.resume()
}

/** a faixa enviada é sempre a mesma: trocar de microfone não renegocia nada */
const micTrack = () => micDest?.stream.getAudioTracks()[0] ?? null

async function openMic(): Promise<boolean> {
  ensureAudio()
  const base: MediaTrackConstraints = { echoCancellation: true, noiseSuppression: true, autoGainControl: true, channelCount: 1 }
  let stream: MediaStream | null = null
  try {
    const id = prefs.value.micId
    stream = await navigator.mediaDevices.getUserMedia({ audio: id ? { ...base, deviceId: { exact: id } } : base })
  } catch (e: any) {
    if (e?.name === 'OverconstrainedError' || e?.name === 'NotFoundError') {
      try {
        stream = await navigator.mediaDevices.getUserMedia({ audio: base })
      } catch {}
    }
    if (!stream) {
      toast(e?.name === 'NotAllowedError' ? 'O navegador bloqueou o microfone: libere no cadeado da barra de endereço.' : 'Nenhum microfone encontrado.', 'error')
      return false
    }
  }
  closeMic()
  micStream = stream
  micSource = ctx!.createMediaStreamSource(stream)
  micSource.connect(micGain)
  micGain.gain.value = prefs.value.micGain
  return true
}

function closeMic() {
  micSource?.disconnect()
  micStream?.getTracks().forEach(t => t.stop())
  micSource = null
  micStream = null
}

export async function applyOutput() {
  const id = prefs.value.outId
  const c = ctx as any
  if (c?.setSinkId) {
    try {
      await c.setSinkId(id || '')
    } catch {
      toast('Não consegui usar essa saída de áudio.', 'error')
    }
  }
}

export function applyMicGain() {
  if (micGain) micGain.gain.value = prefs.value.micGain
}

/** Volumes: geral, por pessoa (voz), por tela (som da tela) e "silenciar para mim". */
export function applyVolumes() {
  if (!ctx) return
  const p = prefs.value
  master.gain.value = voice.value.deafened ? 0 : p.masterGain
  for (const r of remotes.values()) {
    if (!r.gain) continue
    const user = r.info.user
    r.gain.gain.value = r.info.kind === 'voice' ? (p.localMute[user] ? 0 : voiceVolumeOf(user)) : screenVolumeOf(user)
  }
}

export async function changeMic() {
  if (micStream || micTesting) await openMic()
}

export async function startMicTest() {
  micTesting = true
  if (!micStream) await openMic()
  startLevels()
}

export function stopMicTest() {
  micTesting = false
  if (voice.value.status === 'idle') {
    closeMic()
    stopLevels()
  }
}

// ── entrar e sair ──────────────────────────────────────────────────────────────

export async function join(channel: number) {
  const v = voice.value
  if (v.channel === channel && v.status !== 'idle') return
  ensureAudio()
  closePeer()
  stopScreenLocal()
  rejoin = channel
  roster = null
  patch({ channel, status: 'connecting', sharing: null, watching: [] })
  const ok = await openMic()
  if (!ok) patch({ muted: true })
  applyMute()
  startLevels()
  sendMsg({ t: 'voice_join', channel })
}

export function leave() {
  rejoin = null
  sendMsg({ t: 'voice_leave' })
  teardown()
}

function teardown() {
  if (roster) play('leave')
  roster = null
  closePeer()
  stopScreenLocal()
  if (!micTesting) {
    closeMic()
    stopLevels()
  }
  patch({ channel: null, status: 'idle', sharing: null, watching: [] })
}

export function onJoined(channel: number) {
  patch({ channel })
  sendState()
}

export function onLeft(reason?: string | null) {
  rejoin = null
  teardown()
  if (reason) toast(reason, 'error')
}

/** WebSocket caiu: o servidor já tirou a pessoa da voz. Volta sozinho quando reconectar. */
export function onSocketLost() {
  if (voice.value.status !== 'idle') {
    const ch = rejoin
    teardown()
    rejoin = ch
  }
}

export function onReady() {
  if (rejoin !== null) {
    const ch = rejoin
    rejoin = null
    void join(ch)
  }
}

function sendState() {
  if (voice.value.status !== 'idle') sendMsg({ t: 'voice_state', muted: voice.value.muted, deafened: voice.value.deafened })
}

function applyMute() {
  const t = micTrack()
  if (t) t.enabled = !voice.value.muted
}

export function toggleMute() {
  const muted = !voice.value.muted
  // desmutar com o som desligado religa o som também
  patch(!muted && voice.value.deafened ? { muted, deafened: false } : { muted })
  applyMute()
  applyVolumes()
  sendState()
}

export function toggleDeafen() {
  const deafened = !voice.value.deafened
  if (deafened) {
    mutedBeforeDeafen = voice.value.muted
    patch({ deafened, muted: true })
  } else {
    patch({ deafened, muted: mutedBeforeDeafen })
  }
  applyMute()
  applyVolumes()
  sendState()
}

// ── negociação ─────────────────────────────────────────────────────────────────

function createPeer() {
  const p = new RTCPeerConnection({ bundlePolicy: 'max-bundle', rtcpMuxPolicy: 'require', iceServers: [] })
  p.onconnectionstatechange = () => {
    if (pc !== p) return
    if (p.connectionState === 'connected') patch({ status: 'connected' })
    if (p.connectionState === 'failed') {
      const ch = voice.value.channel
      toast('A conexão de áudio caiu. Reconectando…', 'error')
      sendMsg({ t: 'voice_leave' })
      teardown()
      if (ch !== null) setTimeout(() => void join(ch), 1500)
    }
  }
  p.ontrack = () => syncRemotes()
  pc = p
}

function closePeer() {
  for (const r of remotes.values()) detach(r)
  remotes.clear()
  screens.value = {}
  pc?.close()
  pc = null
  tracks = []
  negotiation = Promise.resolve()
}

export function onOffer(sdp: string, list: TrackInfo[]) {
  negotiation = negotiation
    .then(() => answerOffer(sdp, list))
    .catch(e => {
      console.error('negociação', e)
      toast('Falha na negociação da chamada.', 'error')
    })
}

async function answerOffer(sdp: string, list: TrackInfo[]) {
  if (voice.value.status === 'idle') return
  if (!pc) createPeer()
  const p = pc!
  tracks = list
  await p.setRemoteDescription({ type: 'offer', sdp: screenBitrateSdp(sdp) })
  const mine = myName()
  for (const t of p.getTransceivers()) {
    if (!t.mid || t.currentDirection === 'stopped' || (t as any).stopped) continue
    const info = tracks.find(x => x.mid === t.mid)
    if (!info) continue
    if (info.user === mine) {
      // o servidor quer receber esta mídia de mim
      const track = info.kind === 'voice' ? micTrack() : info.kind === 'screen' ? (screen?.video ?? null) : (screen?.audio ?? null)
      if (t.sender.track !== track) await t.sender.replaceTrack(track)
      t.direction = 'sendonly'
    } else {
      t.direction = 'recvonly'
    }
  }
  const answer = await p.createAnswer()
  await p.setLocalDescription(answer)
  sendMsg({ t: 'rtc_answer', sdp: p.localDescription!.sdp })
  await tuneSenders()
  syncRemotes()
}

/**
 * Banda da tela desde o primeiro quadro. Sem isso o Chrome começa em ~300 kbps e, com a tela
 * parada, não sobe (chega a cair para ~30 kbps): o primeiro quadro de 1080p sai borrado e fica.
 * Os parâmetros x-google-* da oferta do servidor configuram o envio daqui; só o H.264 (vídeo) tem
 * profile-level-id. Começa em 80% do máximo da qualidade e nunca desce de 50%.
 */
function screenBitrateSdp(sdp: string) {
  const kbps = QUALITIES[voice.value.sharing?.quality ?? prefs.value.quality].bitrate / 1000
  const extra = `;x-google-start-bitrate=${Math.round(kbps * 0.8)};x-google-min-bitrate=${Math.round(kbps * 0.5)};x-google-max-bitrate=${kbps}`
  return sdp.replace(/^(a=fmtp:\d+ [^\r\n]*profile-level-id=[^\r\n]*)/gm, `$1${extra}`)
}

/** Bitrate e fps fixos da tela; nitidez cai antes do fps e da resolução. */
async function tuneSenders() {
  if (!pc) return
  const mine = myName()
  for (const t of pc.getTransceivers()) {
    const info = tracks.find(x => x.mid === t.mid)
    if (!info || info.user !== mine || !t.sender.track) continue
    const params = t.sender.getParameters() as any
    if (!params.encodings?.length) continue
    const enc = params.encodings[0]
    if (info.kind === 'screen' && voice.value.sharing) {
      const q = QUALITIES[voice.value.sharing.quality]
      enc.maxBitrate = q.bitrate
      enc.maxFramerate = q.fps
      enc.scaleResolutionDownBy = 1
      enc.priority = 'high'
      enc.networkPriority = 'high'
    } else {
      enc.maxBitrate = info.kind === 'voice' ? 64_000 : 128_000
      enc.priority = 'high'
    }
    for (const pref of info.kind === 'screen' ? ['maintain-framerate-and-resolution', 'maintain-framerate'] : [undefined]) {
      try {
        if (pref) params.degradationPreference = pref
        await t.sender.setParameters(params)
        break
      } catch {
        /* navegador sem essa opção: tenta a próxima */
      }
    }
  }
}

function attach(info: TrackInfo, track: MediaStreamTrack): Remote {
  const r: Remote = { info, track }
  if (track.kind === 'audio' && ctx) {
    const stream = new MediaStream([track])
    // o Chrome só entrega o áudio remoto ao WebAudio se ele também estiver num <audio>
    r.el = new Audio()
    r.el.srcObject = stream
    r.el.muted = true
    void r.el.play().catch(() => {})
    r.source = ctx.createMediaStreamSource(stream)
    r.gain = ctx.createGain()
    r.analyser = ctx.createAnalyser()
    r.analyser.fftSize = 512
    r.source.connect(r.analyser)
    r.source.connect(r.gain)
    r.gain.connect(master)
  }
  return r
}

function detach(r: Remote) {
  r.source?.disconnect()
  r.gain?.disconnect()
  if (r.el) r.el.srcObject = null
}

/** buffer de quem assiste a tela: absorve variação da rede sem engasgar (a voz fica sem atraso) */
const SCREEN_BUFFER_MS = 200

function smoothScreen(r: RTCRtpReceiver) {
  const x = r as any
  if ('jitterBufferTarget' in x) x.jitterBufferTarget = SCREEN_BUFFER_MS
  else if ('playoutDelayHint' in x) x.playoutDelayHint = SCREEN_BUFFER_MS / 1000
}

function syncRemotes() {
  if (!pc) return
  const mine = myName()
  const live = new Set<string>()
  for (const t of pc.getTransceivers()) {
    if (!t.mid || t.currentDirection === 'stopped' || (t as any).stopped) continue
    const info = tracks.find(x => x.mid === t.mid)
    if (!info || info.user === mine) continue
    live.add(t.mid)
    const old = remotes.get(t.mid)
    if (old && old.track === t.receiver.track && old.info.user === info.user && old.info.kind === info.kind) continue
    if (old) detach(old)
    remotes.set(t.mid, attach(info, t.receiver.track))
    if (info.kind !== 'voice') smoothScreen(t.receiver)
  }
  for (const [mid, r] of remotes) {
    if (!live.has(mid)) {
      detach(r)
      remotes.delete(mid)
    }
  }
  const s: Record<string, MediaStream> = {}
  for (const r of remotes.values()) {
    if (r.info.kind === 'screen') s[r.info.user] = new MediaStream([r.track])
  }
  if (selfView) s[mine] = selfView
  const prev = screens.value
  const same = Object.keys(s).length === Object.keys(prev).length && Object.entries(s).every(([k, v]) => prev[k]?.getTracks()[0] === v.getTracks()[0])
  if (!same) screens.value = s
  applyVolumes()
}

// ── quem está falando ──────────────────────────────────────────────────────────

const lastSpoke: Record<string, number> = {}
const buf = new Float32Array(512)
function rms(a: AnalyserNode) {
  a.getFloatTimeDomainData(buf)
  let s = 0
  for (let i = 0; i < buf.length; i++) s += buf[i] * buf[i]
  return Math.sqrt(s / buf.length)
}

function startLevels() {
  if (levelTimer) return
  levelTimer = window.setInterval(() => {
    if (!ctx) return
    const now = performance.now()
    const level = micStream && !voice.value.muted ? rms(micAnalyser) : 0
    micLevel.value = Math.min(1, level * 4)
    if (level > 0.012) lastSpoke[myName()] = now
    for (const r of remotes.values()) {
      if (r.info.kind === 'voice' && r.analyser && rms(r.analyser) > 0.008) lastSpoke[r.info.user] = now
    }
    const next: Record<string, boolean> = {}
    for (const [name, t] of Object.entries(lastSpoke)) if (now - t < 350) next[name] = true
    const prev = speaking.value
    const changed = Object.keys(next).length !== Object.keys(prev).length || Object.keys(next).some(k => !prev[k])
    if (changed) speaking.value = next
  }, 100)
}

function stopLevels() {
  clearInterval(levelTimer)
  levelTimer = 0
  speaking.value = {}
  micLevel.value = 0
}

// ── tela ───────────────────────────────────────────────────────────────────────

export async function startScreen(quality: Quality, withAudio: boolean) {
  if (voice.value.status === 'idle') return
  const q = QUALITIES[quality]
  let stream: MediaStream
  try {
    stream = await navigator.mediaDevices.getDisplayMedia({
      video: { width: { ideal: q.w, max: q.w }, height: { ideal: q.h, max: q.h }, frameRate: { ideal: q.fps, max: q.fps } },
      audio: withAudio ? ({ echoCancellation: false, noiseSuppression: false, autoGainControl: false } as MediaTrackConstraints) : false,
      ...({ systemAudio: withAudio ? 'include' : 'exclude', selfBrowserSurface: 'exclude', surfaceSwitching: 'include', monitorTypeSurfaces: 'include' } as object),
    })
  } catch (e: any) {
    if (e?.name !== 'NotAllowedError' && e?.name !== 'AbortError') toast('O navegador não deixou compartilhar a tela.', 'error')
    return
  }
  const source = stream.getVideoTracks()[0]
  source.contentHint = 'motion'
  const pump = constantFps(source, q.fps)
  pump.track.contentHint = 'motion'
  const audio = stream.getAudioTracks()[0] ?? null
  if (audio) audio.contentHint = 'music'
  stopScreenLocal()
  screen = { stream, video: pump.track, audio, pump }
  source.onended = () => stopScreen()
  patch({ sharing: { quality, audio: !!audio } })
  await attachLocalScreen()
  sendMsg({ t: 'screen_start', quality, audio: !!audio })
}

/** Tela já negociada (troca de qualidade): troca a faixa na hora, sem renegociar. */
async function attachLocalScreen() {
  if (!pc) return
  const mine = myName()
  for (const t of pc.getTransceivers()) {
    const info = tracks.find(x => x.mid === t.mid)
    if (!info || info.user !== mine || info.kind === 'voice') continue
    await t.sender.replaceTrack(info.kind === 'screen' ? (screen?.video ?? null) : (screen?.audio ?? null))
  }
  await tuneSenders()
}

export function stopScreen() {
  if (!screen && !voice.value.sharing) return
  sendMsg({ t: 'screen_stop' })
  stopScreenLocal()
}

/** minha própria tela, vista aqui mesmo (a faixa que sai para os outros; não passa pelo servidor) */
let selfView: MediaStream | null = null

function stopSelfView() {
  if (!selfView) return
  selfView = null
  const mine = myName()
  const { [mine]: _, ...rest } = screens.value
  screens.value = rest
  patch({ watching: voice.value.watching.filter(u => u !== mine) })
}

function stopScreenLocal() {
  stopSelfView()
  if (screen) {
    screen.pump.stop()
    screen.stream.getTracks().forEach(t => t.stop())
    screen = null
    void attachLocalScreen()
  }
  if (voice.value.sharing) patch({ sharing: null })
}

export function onScreenStopped(reason?: string | null) {
  stopScreenLocal()
  if (reason) toast(reason, 'error')
}

export function watch(user: string) {
  if (voice.value.watching.includes(user)) return
  if (user === myName()) {
    if (!screen) return
    selfView = new MediaStream([screen.video])
    screens.value = { ...screens.value, [user]: selfView }
    patch({ watching: [...voice.value.watching, user] })
    return
  }
  patch({ watching: [...voice.value.watching, user] })
  sendMsg({ t: 'watch', user })
}

export function unwatch(user: string) {
  if (user === myName()) return stopSelfView()
  patch({ watching: voice.value.watching.filter(u => u !== user) })
  sendMsg({ t: 'unwatch', user })
}

/** Quem parou de compartilhar sai da lista de telas assistidas. */
export function onVoiceMembers(channel: number, members: VoiceMember[]) {
  if (channel !== voice.value.channel || voice.value.status === 'idle') return
  playRosterSounds(members)
  const sharing = new Set(members.filter(m => m.screen).map(m => m.name))
  const watching = voice.value.watching.filter(u => sharing.has(u))
  if (watching.length !== voice.value.watching.length) patch({ watching })
}

/** Som de quem entrou/saiu da voz e de quem começou/parou de compartilhar a tela. */
function playRosterSounds(members: VoiceMember[]) {
  const mine = myName()
  const next = new Map(members.map(m => [m.name, !!m.screen]))
  const prev = roster
  // só começa a contar quando eu apareço na lista (eu entrei)
  if (!next.has(mine)) return
  roster = next
  if (!prev) return play('join')
  for (const [name, screen] of next) {
    if (!prev.has(name)) return play('join')
    if (screen && !prev.get(name)) return play('screenOn')
    if (!screen && prev.get(name)) return play('screenOff')
  }
  for (const name of prev.keys()) if (!next.has(name)) return play('leave')
}

export function moderate(user: string, action: ModAction) {
  sendMsg({ t: 'moderate', user, action })
}

/** Leva a pessoa para outro canal de voz (poder de mover pessoas). */
export function moveMember(user: string, channel: number) {
  sendMsg({ t: 'move', user, channel })
}

/** Alguém me moveu: o servidor já me tirou do canal antigo; entro no novo. */
export function onMoved(channel: number, by: string) {
  toast(`${shown(by)} levou você para outro canal de voz.`)
  void join(channel)
}

export const outputSelectable = () => typeof (AudioContext.prototype as any).setSinkId === 'function'

/** Diagnóstico (console do navegador e testes automáticos): estatísticas WebRTC da chamada. */
;(window as any).__concordStats = async () => (pc ? [...(await pc.getStats()).values()] : [])
