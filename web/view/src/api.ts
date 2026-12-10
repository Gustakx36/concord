// REST /api/*. O cookie HttpOnly (definido no /api/login) autentica tudo, inclusive
// <img>, <video> e o WebSocket.
import type { Attachment, Me, Message, SearchPage } from './types'

export class ApiError extends Error {
  constructor(public status: number, public code: string, message: string) {
    super(message)
  }
}

async function call<T>(method: string, path: string, body?: unknown): Promise<T> {
  let res: Response
  try {
    res = await fetch(path, {
      method,
      credentials: 'same-origin',
      headers: body === undefined ? {} : { 'content-type': 'application/json' },
      body: body === undefined ? undefined : JSON.stringify(body),
    })
  } catch {
    throw new ApiError(0, 'offline', 'Sem conexão com o servidor.')
  }
  const text = await res.text()
  const data = text ? JSON.parse(text) : null
  if (!res.ok) throw new ApiError(res.status, data?.code ?? 'error', data?.message ?? `Erro ${res.status}`)
  return data as T
}

export const api = {
  login: (key: string) => call<Me>('POST', '/api/login', { key }),
  logout: () => call('POST', '/api/logout'),
  me: () => call<Me>('GET', '/api/me'),
  updateMe: (patch: { display?: string }) => call('PATCH', '/api/me', patch),
  removeAvatar: () => call('DELETE', '/api/me/avatar'),
  search: (channel: number, q: string, before?: number) =>
    call<SearchPage>('GET', `/api/channels/${channel}/search?q=${encodeURIComponent(q)}${before ? `&before=${before}` : ''}`),

  messages: (channel: number, before?: number) =>
    call<Message[]>('GET', `/api/channels/${channel}/messages?limit=50${before ? `&before=${before}` : ''}`),
  send: (channel: number, content: string, attachments: number[]) =>
    call<Message>('POST', `/api/channels/${channel}/messages`, { content, attachments }),
  edit: (id: number, content: string) => call<Message>('PATCH', `/api/messages/${id}`, { content }),
  remove: (id: number) => call('DELETE', `/api/messages/${id}`),
  read: (channel: number, id: number) => call('POST', `/api/channels/${channel}/read`, { id }),

  createChannel: (kind: 'text' | 'voice', name: string) => call<{ id: number }>('POST', '/api/channels', { kind, name }),
  updateChannel: (id: number, patch: { name?: string; everyone?: number }) => call('PATCH', `/api/channels/${id}`, patch),
  reorder: (ids: number[]) => call('POST', '/api/channels/order', { ids }),
  deleteChannel: (id: number) => call('DELETE', `/api/channels/${id}`),
  setRule: (id: number, person: string, allow: number, deny: number) =>
    call('PUT', `/api/channels/${id}/rules/${encodeURIComponent(person)}`, { allow, deny }),
  deleteRule: (id: number, person: string) => call('DELETE', `/api/channels/${id}/rules/${encodeURIComponent(person)}`),

  people: () => call<AdminPerson[]>('GET', '/api/admin/people'),
  createToken: (name: string) => call<{ id: number; name: string; token: string }>('POST', '/api/admin/tokens', { name }),
  revokeToken: (id: number) => call('DELETE', `/api/admin/tokens/${id}`),
  deletePerson: (name: string) => call('DELETE', `/api/admin/people/${encodeURIComponent(name)}`),
  setPowers: (name: string, powers: number) => call('PUT', `/api/admin/people/${encodeURIComponent(name)}/powers`, { powers }),
  invites: () => call<Invite[]>('GET', '/api/invites'),
  revokeInvite: (id: number) => call('DELETE', `/api/invites/${id}`),
  latestApp: () => call<{ version?: string | null }>('GET', '/api/app/latest?platform=desktop'),
}

export interface Invite { id: number; name: string; last4: string; created_at: number; last_used?: number | null }

export interface AdminPerson {
  name: string
  display?: string | null
  avatar?: number | null
  admin: boolean
  online: boolean
  fixed: boolean
  powers: number
  tokens: { id: number; last4: string; created_at: number; created_by: string; last_used?: number | null }[]
}

/** Foto de perfil nova (o servidor recorta e reduz). */
export async function uploadAvatar(file: Blob) {
  const res = await fetch('/api/me/avatar', { method: 'PUT', body: file, credentials: 'same-origin', headers: { 'content-type': file.type || 'application/octet-stream' } })
  if (!res.ok) {
    const data = await res.json().catch(() => null)
    throw new ApiError(res.status, data?.code ?? 'error', data?.message ?? `Erro ${res.status}`)
  }
}

export const fileUrl = (a: Attachment) => `/api/attachments/${a.id}/file`
export const thumbUrl = (a: Attachment) => `/api/attachments/${a.id}/thumb`

/** Envia um arquivo direto para o storagebox (via servidor), com progresso. */
export function upload(channel: number, file: Blob & { name?: string }, onProgress: (f: number) => void): { promise: Promise<Attachment>; abort: () => void } {
  const xhr = new XMLHttpRequest()
  const promise = new Promise<Attachment>((resolve, reject) => {
    xhr.open('POST', `/api/channels/${channel}/attachments`)
    xhr.setRequestHeader('x-filename', encodeURIComponent(file.name || 'arquivo'))
    if (file.type) xhr.setRequestHeader('content-type', file.type)
    xhr.upload.onprogress = e => e.lengthComputable && onProgress(e.loaded / e.total)
    xhr.onload = () => {
      let data: any = null
      try {
        data = JSON.parse(xhr.responseText)
      } catch {}
      if (xhr.status >= 200 && xhr.status < 300) resolve(data)
      else reject(new ApiError(xhr.status, data?.code ?? 'error', data?.message ?? `Erro ${xhr.status}`))
    }
    xhr.onerror = () => reject(new ApiError(0, 'offline', 'Envio interrompido.'))
    xhr.onabort = () => reject(new ApiError(0, 'aborted', 'Envio cancelado.'))
    xhr.send(file)
  })
  return { promise, abort: () => xhr.abort() }
}

export async function uploadThumb(id: number, blob: Blob) {
  const res = await fetch(`/api/attachments/${id}/thumb`, { method: 'POST', body: blob, headers: { 'content-type': blob.type }, credentials: 'same-origin' })
  if (!res.ok) throw new ApiError(res.status, 'thumb', 'Capa do vídeo não enviada.')
}

/** Capa do vídeo: um quadro do primeiro segundo (o servidor não tem ffmpeg). */
export function videoPoster(file: File): Promise<Blob | null> {
  return new Promise(resolve => {
    const url = URL.createObjectURL(file)
    const v = document.createElement('video')
    v.muted = true
    v.preload = 'auto'
    v.src = url
    const done = (b: Blob | null) => {
      URL.revokeObjectURL(url)
      resolve(b)
    }
    v.onloadeddata = () => {
      v.currentTime = Math.min(1, (v.duration || 2) / 2)
    }
    v.onseeked = () => {
      const c = document.createElement('canvas')
      const scale = Math.min(1, 960 / Math.max(v.videoWidth, v.videoHeight))
      c.width = Math.round(v.videoWidth * scale)
      c.height = Math.round(v.videoHeight * scale)
      c.getContext('2d')!.drawImage(v, 0, 0, c.width, c.height)
      c.toBlob(b => done(b), 'image/jpeg', 0.85)
    }
    v.onerror = () => done(null)
    setTimeout(() => done(null), 8000)
  })
}
