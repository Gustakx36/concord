// Estado da interface (signals): tudo que o servidor avisa pelo WebSocket cai aqui.
import { computed, signal } from '@preact/signals'
import { api } from './api'
import { PICKABLE, POWER, type Channel, type Me, type Message, type Person, type Quality, type VoiceMember } from './types'

export const me = signal<Me | null>(null)
export const booted = signal(false)
export const connection = signal<'connecting' | 'online' | 'offline'>('connecting')
export const serverVersion = signal('')
export const channels = signal<Channel[]>([])
export const people = signal<Person[]>([])
export const voiceStates = signal<Record<number, VoiceMember[]>>({})
export const current = signal<number | null>(null)

export interface ChannelLog {
  list: Message[]
  loading: boolean
  /** chegou ao começo do canal */
  complete: boolean
}
export const logs = signal<Record<number, ChannelLog>>({})
/** canal → [última lida, última do canal] */
export const unread = signal<Record<number, [number, number]>>({})

/** pessoa pelo nome do acesso (mensagens, voz e regras usam ele) */
export const personMap = computed(() => new Map(people.value.map(p => [p.name, p])))
export const personOf = (name: string): Person | undefined => personMap.value.get(name)
/** o nome que aparece: o escolhido pela pessoa ou o do acesso */
export const shown = (name: string) => personOf(name)?.display || name
export const avatarUrl = (name: string) => {
  const v = personOf(name)?.avatar
  return v ? `/api/people/${encodeURIComponent(name)}/avatar?v=${v}` : null
}
export const iconUrl = (hash: string) => `/api/games/icons/${hash}`
export const powers = computed(() => (me.value?.admin ? 15 : me.value?.powers ?? 0))
export const canPower = (bit: number) => (powers.value & bit) === bit
export const canManageChannel = (c: Channel) => !!me.value?.admin || (c.created_by === me.value?.name && canPower(POWER.CHANNELS))

export const currentChannel = computed(() => channels.value.find(c => c.id === current.value) ?? null)
export const textChannels = computed(() => channels.value.filter(c => c.kind === 'text'))
export const voiceChannels = computed(() => channels.value.filter(c => c.kind === 'voice'))
export const hasUnread = (id: number) => {
  const u = unread.value[id]
  return !!u && u[1] > u[0]
}

/** janela aberta por cima de tudo */
export const modal = signal<null | 'settings' | 'admin' | 'invites'>(null)

// ── avisos ─────────────────────────────────────────────────────────────────────

export interface Toast { id: number; text: string; tone: 'info' | 'error' | 'ok' }
export const toasts = signal<Toast[]>([])
let toastId = 0
export function toast(text: string, tone: Toast['tone'] = 'info') {
  const id = ++toastId
  toasts.value = [...toasts.value, { id, text, tone }]
  setTimeout(() => (toasts.value = toasts.value.filter(t => t.id !== id)), tone === 'error' ? 7000 : 4000)
}

// ── preferências (ficam no navegador) ──────────────────────────────────────────

export interface Prefs {
  micId: string
  outId: string
  /** 0–2 (0–200%) */
  micGain: number
  /** 0–2: volume geral de tudo que se ouve */
  masterGain: number
  /** por pessoa, 0–2 */
  voiceVolume: Record<string, number>
  /** som da tela de cada pessoa, 0–2 */
  screenVolume: Record<string, number>
  /** silenciada só para mim */
  localMute: Record<string, boolean>
  quality: Quality
  screenAudio: boolean
  /** sons de entrar/sair da voz e de tela */
  sounds: boolean
  /** lista de pessoas à direita */
  members: boolean
}
const PREFS_KEY = 'concord.prefs'
const defaults: Prefs = {
  micId: '',
  outId: '',
  micGain: 1,
  masterGain: 1,
  voiceVolume: {},
  screenVolume: {},
  localMute: {},
  quality: '1080p30',
  screenAudio: true,
  sounds: true,
  members: true,
}
function loadPrefs(): Prefs {
  try {
    const p: Prefs = { ...defaults, ...JSON.parse(localStorage.getItem(PREFS_KEY) || '{}') }
    // 1080p60 saiu das opções: quem tinha escolhido vai para 1080p
    if (!PICKABLE.includes(p.quality)) p.quality = defaults.quality
    return p
  } catch {
    return { ...defaults }
  }
}
export const prefs = signal<Prefs>(loadPrefs())
export function setPrefs(patch: Partial<Prefs>) {
  prefs.value = { ...prefs.value, ...patch }
  localStorage.setItem(PREFS_KEY, JSON.stringify(prefs.value))
}
export const voiceVolumeOf = (name: string) => prefs.value.voiceVolume[name] ?? 1
export const screenVolumeOf = (name: string) => prefs.value.screenVolume[name] ?? 1

// ── mensagens ──────────────────────────────────────────────────────────────────

function patchLog(channel: number, fn: (l: ChannelLog) => ChannelLog) {
  const cur = logs.value[channel] ?? { list: [], loading: false, complete: false }
  logs.value = { ...logs.value, [channel]: fn(cur) }
}

export async function loadOlder(channel: number) {
  const l = logs.value[channel]
  if (l?.loading || l?.complete) return
  patchLog(channel, x => ({ ...x, loading: true }))
  try {
    const before = l?.list[0]?.id
    const page = await api.messages(channel, before)
    patchLog(channel, x => ({ list: [...page, ...x.list.filter(m => !page.some(p => p.id === m.id))], loading: false, complete: page.length < 50 }))
  } catch (e: any) {
    patchLog(channel, x => ({ ...x, loading: false }))
    toast(e.message, 'error')
  }
}

export function upsertMessage(m: Message) {
  if (logs.value[m.channel]) {
    patchLog(m.channel, x => {
      const i = x.list.findIndex(o => o.id === m.id)
      if (i >= 0) {
        const list = x.list.slice()
        list[i] = m
        return { ...x, list }
      }
      return { ...x, list: [...x.list, m].sort((a, b) => a.id - b.id) }
    })
  }
  const u = unread.value[m.channel] ?? [0, 0]
  if (m.id > u[1]) {
    const mine = m.author === me.value?.name
    unread.value = { ...unread.value, [m.channel]: [mine ? m.id : u[0], m.id] }
  }
}

export function dropMessage(channel: number, id: number) {
  if (logs.value[channel]) patchLog(channel, x => ({ ...x, list: x.list.filter(m => m.id !== id) }))
}

let readTimer = 0
/** Marca como lido o canal aberto (com a janela visível). */
export function markRead(channel: number) {
  const u = unread.value[channel]
  if (!u || u[1] <= u[0] || document.hidden) return
  unread.value = { ...unread.value, [channel]: [u[1], u[1]] }
  clearTimeout(readTimer)
  readTimer = window.setTimeout(() => api.read(channel, u[1]).catch(() => {}), 400)
}

/** "1:02:03" ou "12:03" desde `since` (para o tempo de jogo) */
export function elapsed(since: number, now = Date.now()) {
  const s = Math.max(0, Math.floor((now - since) / 1000))
  const h = Math.floor(s / 3600)
  const m = Math.floor((s % 3600) / 60)
  const sec = String(s % 60).padStart(2, '0')
  return h ? `${h}:${String(m).padStart(2, '0')}:${sec}` : `${m}:${sec}`
}

export function initials(name: string) {
  return name.trim().slice(0, 1).toUpperCase() || '?'
}
export function colorOf(name: string) {
  let h = 0
  for (const c of name) h = (h * 31 + c.charCodeAt(0)) >>> 0
  return `hsl(${h % 360} 55% 45%)`
}
export function formatSize(n: number) {
  if (n < 1024) return `${n} B`
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(0)} KB`
  if (n < 1024 * 1024 * 1024) return `${(n / 1024 / 1024).toFixed(1)} MB`
  return `${(n / 1024 / 1024 / 1024).toFixed(2)} GB`
}
