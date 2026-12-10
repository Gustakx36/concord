// WebSocket /api/ws: recebe os avisos do servidor e leva a sinalização da chamada.
import { api } from './api'
import {
  booted,
  channels,
  connection,
  current,
  dropMessage,
  logs,
  markRead,
  me,
  people,
  serverVersion,
  toast,
  unread,
  upsertMessage,
  voiceStates,
} from './state'
import type { ClientMsg, ServerMsg } from './types'
import * as voice from './voice'

let ws: WebSocket | null = null
let retry = 0
let stopped = false
let pingTimer = 0

export function send(m: ClientMsg) {
  if (ws?.readyState === WebSocket.OPEN) ws.send(JSON.stringify(m))
}
voice.bindSender(send)

export function connect() {
  stopped = false
  connection.value = 'connecting'
  const sock = new WebSocket(`${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}/api/ws`)
  ws = sock
  sock.onopen = () => {
    retry = 0
    clearInterval(pingTimer)
    pingTimer = window.setInterval(() => send({ t: 'ping' }), 25_000)
  }
  sock.onmessage = e => {
    try {
      dispatch(JSON.parse(e.data))
    } catch (err) {
      console.error('aviso inválido', err)
    }
  }
  sock.onclose = async () => {
    if (ws !== sock) return
    clearInterval(pingTimer)
    connection.value = 'offline'
    voice.onSocketLost()
    if (stopped) return
    // a chave ainda vale? (revogada → volta para a tela de entrar)
    try {
      await api.me()
    } catch (e: any) {
      if (e.status === 401) return logout(false)
    }
    retry = Math.min(retry + 1, 6)
    setTimeout(() => !stopped && connect(), 500 * 2 ** retry)
  }
}

export async function logout(callServer = true) {
  stopped = true
  voice.leave()
  ws?.close()
  ws = null
  if (callServer) await api.logout().catch(() => {})
  me.value = null
  logs.value = {}
  channels.value = []
}

function dispatch(m: ServerMsg) {
  switch (m.t) {
    case 'ready': {
      me.value = m.me
      serverVersion.value = m.version
      channels.value = m.channels
      people.value = m.people
      voiceStates.value = Object.fromEntries(m.voice.map(v => [v.channel, v.members]))
      unread.value = Object.fromEntries(m.unread.map(u => [u.channel, [u.last_read, u.last_message] as [number, number]]))
      // histórico pode ter mudado enquanto estava fora
      logs.value = {}
      if (current.value === null || !m.channels.some(c => c.id === current.value)) {
        current.value = m.channels.find(c => c.kind === 'text')?.id ?? m.channels[0]?.id ?? null
      }
      connection.value = 'online'
      booted.value = true
      voice.onReady()
      break
    }
    case 'channels': {
      channels.value = m.channels
      if (current.value !== null && !m.channels.some(c => c.id === current.value)) {
        current.value = m.channels.find(c => c.kind === 'text')?.id ?? null
      }
      const v = voice.voice.value
      if (v.channel !== null && !m.channels.some(c => c.id === v.channel)) voice.onLeft(null)
      break
    }
    case 'people':
      people.value = m.people
      break
    case 'presence':
      people.value = people.value.map(p => (p.name === m.name ? { ...p, online: m.online, activity: m.online ? p.activity : null } : p))
      break
    case 'me':
      me.value = m.me
      break
    case 'activity':
      people.value = people.value.map(p => (p.name === m.name ? { ...p, activity: m.activity ?? null } : p))
      break
    case 'voice_move':
      voice.onMoved(m.channel, m.by)
      break
    case 'message_create':
      upsertMessage(m.message)
      if (m.message.channel === current.value) markRead(m.message.channel)
      else if (m.message.author !== me.value?.name) notify()
      break
    case 'message_update':
      upsertMessage(m.message)
      break
    case 'message_delete':
      dropMessage(m.channel, m.id)
      break
    case 'voice':
      voiceStates.value = { ...voiceStates.value, [m.channel]: m.members }
      voice.onVoiceMembers(m.channel, m.members)
      break
    case 'voice_joined':
      voice.onJoined(m.channel)
      break
    case 'voice_left':
      voice.onLeft(m.reason)
      break
    case 'screen_stopped':
      voice.onScreenStopped(m.reason)
      break
    case 'rtc_offer':
      voice.onOffer(m.sdp, m.tracks)
      break
    case 'error':
      toast(m.message, 'error')
      if (m.code === 'forbidden' && voice.voice.value.status === 'connecting') voice.onLeft(null)
      break
    case 'revoked':
      toast('Sua chave foi revogada.', 'error')
      void logout(false)
      break
    case 'pong':
      break
  }
}

/** Som curto quando chega mensagem em outro canal com a janela sem foco. */
let lastBeep = 0
function notify() {
  if (document.hasFocus() || Date.now() - lastBeep < 3000) return
  lastBeep = Date.now()
  try {
    const c = new AudioContext()
    const o = c.createOscillator()
    const g = c.createGain()
    o.frequency.value = 880
    g.gain.setValueAtTime(0.08, c.currentTime)
    g.gain.exponentialRampToValueAtTime(0.0001, c.currentTime + 0.25)
    o.connect(g).connect(c.destination)
    o.start()
    o.stop(c.currentTime + 0.25)
    setTimeout(() => c.close(), 400)
  } catch {}
}
