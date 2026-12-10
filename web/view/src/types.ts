// Protocolo do Concord: espelho de shared/src/lib.rs (servidor e desktop usam aquele).

export const PERM = {
  VIEW: 1 << 0,
  SEND: 1 << 1,
  ATTACH: 1 << 2,
  CONNECT: 1 << 3,
  SPEAK: 1 << 4,
  SCREEN: 1 << 5,
  MODERATE: 1 << 6,
} as const
export const PERM_ALL = 127
export const PERM_NAMES: [number, string, string][] = [
  [PERM.VIEW, 'Ver o canal', 'ver o canal, ler o histórico e ver quem está na voz'],
  [PERM.SEND, 'Mandar mensagens', 'escrever no canal de texto'],
  [PERM.ATTACH, 'Enviar arquivos', 'imagens, vídeos e arquivos (vão para o storagebox)'],
  [PERM.CONNECT, 'Entrar na voz', 'conectar no canal de voz'],
  [PERM.SPEAK, 'Falar', 'sem isso entra só para ouvir'],
  [PERM.SCREEN, 'Compartilhar tela', 'transmitir a tela no canal de voz'],
  [PERM.MODERATE, 'Moderar', 'apagar mensagens dos outros, silenciar para todos e desconectar da voz'],
]
export const has = (perms: number, bit: number) => (perms & bit) === bit

/** Poderes por pessoa (servidor todo). O admin tem todos; os outros, só o que o admin liberar. */
export const POWER = {
  CHANNELS: 1 << 0,
  MOVE: 1 << 1,
  MUTE: 1 << 2,
  INVITE: 1 << 3,
} as const
export const POWER_NAMES: [number, string, string][] = [
  [POWER.CHANNELS, 'Criar canais', 'criar canais de texto e voz (e renomear/apagar os que criou)'],
  [POWER.MOVE, 'Mover pessoas', 'mover pessoas entre canais de voz e desconectar da voz'],
  [POWER.MUTE, 'Silenciar voz e tela', 'silenciar a voz e bloquear a tela de outras pessoas, para todos'],
  [POWER.INVITE, 'Criar logins', 'gerar chave de acesso para pessoas novas'],
]

export interface Me { name: string; admin: boolean; powers?: number }
export type ChannelKind = 'text' | 'voice'
export interface Rule { person: string; allow: number; deny: number }
export interface Channel {
  id: number
  kind: ChannelKind
  name: string
  position: number
  perms: number
  everyone?: number
  rules?: Rule[]
  created_by?: string | null
}
export interface Activity { name: string; since: number; icon?: string | null }
export interface Person {
  name: string
  online: boolean
  admin: boolean
  /** nome escolhido pela pessoa */
  display?: string | null
  /** versão da foto (null = sem foto) */
  avatar?: number | null
  activity?: Activity | null
}
export type AttachmentKind = 'image' | 'video' | 'file'
export interface Attachment {
  id: number
  kind: AttachmentKind
  name: string
  mime: string
  size: number
  width?: number | null
  height?: number | null
  thumb: boolean
}
export interface Message {
  id: number
  channel: number
  author: string
  content: string
  at: number
  edited?: number | null
  attachments: Attachment[]
}
export interface ScreenInfo { quality: Quality; audio: boolean }
export interface VoiceMember {
  name: string
  muted: boolean
  deafened: boolean
  server_muted: boolean
  can_speak: boolean
  screen?: ScreenInfo | null
  screen_blocked?: boolean
}
export interface Unread { channel: number; last_read: number; last_message: number }
export type TrackKind = 'voice' | 'screen' | 'screen_audio'
export interface TrackInfo { mid: string; user: string; kind: TrackKind }

export type ServerMsg =
  | { t: 'ready'; me: Me; channels: Channel[]; people: Person[]; voice: { channel: number; members: VoiceMember[] }[]; unread: Unread[]; version: string }
  | { t: 'channels'; channels: Channel[] }
  | { t: 'people'; people: Person[] }
  | { t: 'presence'; name: string; online: boolean }
  | { t: 'me'; me: Me }
  | { t: 'activity'; name: string; activity?: Activity | null }
  | { t: 'voice_move'; channel: number; by: string }
  | { t: 'message_create'; message: Message }
  | { t: 'message_update'; message: Message }
  | { t: 'message_delete'; channel: number; id: number }
  | { t: 'voice'; channel: number; members: VoiceMember[] }
  | { t: 'voice_joined'; channel: number }
  | { t: 'voice_left'; reason?: string | null }
  | { t: 'screen_stopped'; reason?: string | null }
  | { t: 'rtc_offer'; sdp: string; tracks: TrackInfo[] }
  | { t: 'error'; code: string; message: string }
  | { t: 'revoked' }
  | { t: 'pong' }

export type ClientMsg =
  | { t: 'voice_join'; channel: number }
  | { t: 'voice_leave' }
  | { t: 'rtc_answer'; sdp: string }
  | { t: 'voice_state'; muted: boolean; deafened: boolean }
  | { t: 'screen_start'; quality: Quality; audio: boolean }
  | { t: 'screen_stop' }
  | { t: 'watch'; user: string }
  | { t: 'unwatch'; user: string }
  | { t: 'moderate'; user: string; action: ModAction }
  | { t: 'move'; user: string; channel: number }
  | { t: 'activity'; activity: Activity | null }
  | { t: 'ping' }

export type ModAction = 'mute' | 'unmute' | 'screen_block' | 'screen_unblock' | 'disconnect'
export interface SearchPage { messages: Message[]; more: boolean }

export type Quality = '720p30' | '1080p30' | '1080p60'
/** largura, altura, fps, bitrate máximo (bit/s): iguais a shared::screen_preset */
export const QUALITIES: Record<Quality, { w: number; h: number; fps: number; bitrate: number; label: string }> = {
  '720p30': { w: 1280, h: 720, fps: 30, bitrate: 2_500_000, label: '720p' },
  '1080p30': { w: 1920, h: 1080, fps: 30, bitrate: 4_500_000, label: '1080p' },
  // o servidor ainda aceita (app do Windows antigo), mas não aparece mais para escolher
  '1080p60': { w: 1920, h: 1080, fps: 60, bitrate: 8_000_000, label: '1080p · 60 fps' },
}
/** o que dá para escolher ao compartilhar: sempre 30 fps */
export const PICKABLE: Quality[] = ['720p30', '1080p30']
