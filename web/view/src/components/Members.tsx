// Lista de pessoas à direita (online/offline, com o jogo de cada um) e o cartão de perfil.
import { signal } from '@preact/signals'
import { useEffect, useRef } from 'preact/hooks'
import { colorOf, elapsed, iconUrl, me, modal, people, personOf, shown } from '../state'
import type { Activity, Person } from '../types'
import { speaking } from '../voice'
import { Avatar, useNow } from './Common'
import { Icon } from './Icon'

const byName = (a: Person, b: Person) => shown(a.name).localeCompare(shown(b.name), 'pt-BR', { sensitivity: 'base' })

export function MemberList() {
  const list = people.value
  const online = list.filter(p => p.online).sort(byName)
  const offline = list.filter(p => !p.online).sort(byName)
  return (
    <aside class="members">
      <div class="section-title">Online — {online.length}</div>
      {online.map(p => (
        <MemberRow key={p.name} p={p} />
      ))}
      {offline.length > 0 && <div class="section-title">Offline — {offline.length}</div>}
      {offline.map(p => (
        <MemberRow key={p.name} p={p} />
      ))}
    </aside>
  )
}

function MemberRow({ p }: { p: Person }) {
  return (
    <button class={`member${p.online ? '' : ' offline'}`} onClick={e => openProfile(e, p.name, 'left')} title={p.activity ? `Jogando ${p.activity.name}` : shown(p.name)}>
      <Avatar name={p.name} size={32} status={p.online ? 'on' : 'off'} speaking={!!speaking.value[p.name]} />
      <span class="member-info">
        <span class="member-name" style={p.admin ? { color: 'var(--accent2)' } : undefined}>
          {shown(p.name)}
        </span>
        {p.activity && <ActivityLine a={p.activity} />}
      </span>
    </button>
  )
}

/** "🎮 ROBLOX [ícone]" embaixo do nome */
export function ActivityLine({ a }: { a: Activity }) {
  return (
    <span class="member-activity">
      <Icon name="gamepad" size={13} />
      <b>{a.name}</b>
      {a.icon && <img src={iconUrl(a.icon)} alt="" width={14} height={14} />}
    </span>
  )
}

/** Cartão "Jogando": ícone grande, nome e há quanto tempo. */
export function ActivityCard({ a }: { a: Activity }) {
  const now = useNow(true)
  return (
    <div class="activity-card">
      <div class="activity-title">Jogando</div>
      <div class="activity-body">
        {a.icon ? (
          <img class="activity-icon" src={iconUrl(a.icon)} alt="" />
        ) : (
          <span class="activity-icon none">
            <Icon name="gamepad" size={30} />
          </span>
        )}
        <div class="activity-text">
          <b>{a.name}</b>
          <span class="activity-time">
            <Icon name="gamepad" size={14} /> {elapsed(a.since, now)}
          </span>
        </div>
      </div>
    </div>
  )
}

export const profileCard = signal<{ name: string; x: number; y: number; side: 'left' | 'right' } | null>(null)

/** Abre o cartão de perfil perto de quem foi clicado (`side`: de que lado do elemento). */
export function openProfile(e: MouseEvent, name: string, side: 'left' | 'right' = 'right') {
  e.preventDefault()
  e.stopPropagation()
  const r = (e.currentTarget as HTMLElement).getBoundingClientRect()
  const x = side === 'left' ? r.left - 316 : Math.min(r.right + 12, window.innerWidth - 316)
  const y = Math.max(8, Math.min(r.top, window.innerHeight - 420))
  profileCard.value = { name, x: Math.max(8, x), y, side }
}

export function ProfileCard() {
  const c = profileCard.value
  const ref = useRef<HTMLDivElement>(null)
  useEffect(() => {
    if (!c) return
    const close = (e: MouseEvent) => !ref.current?.contains(e.target as Node) && (profileCard.value = null)
    const esc = (e: KeyboardEvent) => e.key === 'Escape' && (profileCard.value = null)
    setTimeout(() => window.addEventListener('mousedown', close), 0)
    window.addEventListener('keydown', esc)
    return () => {
      window.removeEventListener('mousedown', close)
      window.removeEventListener('keydown', esc)
    }
  }, [c?.name, c?.x, c?.y])
  if (!c) return null
  const p = personOf(c.name)
  const isMe = c.name === me.value?.name
  const display = shown(c.name)
  return (
    <div class="popover profile-card" ref={ref} style={{ left: c.x, top: c.y }}>
      <div class="profile-banner" style={{ background: colorOf(c.name) }} />
      <div class="profile-avatar">
        <Avatar name={c.name} size={84} status={p?.online ? 'on' : 'off'} ring="var(--panel)" />
      </div>
      <div class="profile-names">
        <b>{display}</b>
        {display !== c.name && <span class="muted small">{c.name}</span>}
        {p?.admin && <span class="tag">administrador</span>}
      </div>
      {p?.activity && <ActivityCard a={p.activity} />}
      {isMe && (
        <button class="btn small" onClick={() => ((profileCard.value = null), (modal.value = 'settings'))}>
          <Icon name="edit" size={14} /> Editar perfil
        </button>
      )}
    </div>
  )
}
