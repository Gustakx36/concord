import { signal } from '@preact/signals'
import { useEffect, useRef } from 'preact/hooks'
import { canPower, channels, me, personOf, prefs, screenVolumeOf, setPrefs, shown, voiceChannels, voiceStates, voiceVolumeOf } from '../state'
import { has, PERM, POWER } from '../types'
import { applyMicGain, applyVolumes, moderate, moveMember, unwatch, voice, watch } from '../voice'
import { Avatar, VolumeSlider } from './Common'
import { Icon } from './Icon'
import { ActivityLine } from './Members'

/** Menu de uma pessoa na voz: volumes só para mim e, para quem pode, silenciar voz/tela, mover e desconectar. */
export const memberMenu = signal<{ name: string; channel: number; x: number; y: number } | null>(null)

export function openMemberMenu(e: MouseEvent, name: string, channel: number) {
  e.preventDefault()
  e.stopPropagation()
  const x = Math.min(e.clientX, window.innerWidth - 300)
  const y = Math.min(e.clientY, window.innerHeight - 520)
  memberMenu.value = { name, channel, x, y }
}

export function MemberMenu() {
  const m = memberMenu.value
  const ref = useRef<HTMLDivElement>(null)
  useEffect(() => {
    if (!m) return
    const close = (e: MouseEvent) => !ref.current?.contains(e.target as Node) && (memberMenu.value = null)
    const esc = (e: KeyboardEvent) => e.key === 'Escape' && (memberMenu.value = null)
    setTimeout(() => window.addEventListener('mousedown', close), 0)
    window.addEventListener('keydown', esc)
    return () => {
      window.removeEventListener('mousedown', close)
      window.removeEventListener('keydown', esc)
    }
  }, [m?.name, m?.channel])
  if (!m) return null

  const member = voiceStates.value[m.channel]?.find(x => x.name === m.name)
  const isMe = m.name === me.value?.name
  const channel = channels.value.find(c => c.id === m.channel)
  const iAmAdmin = !!me.value?.admin
  // ninguém mexe no admin; o resto: admin, moderador do canal ou quem tem o poder
  const touchable = !isMe && (iAmAdmin || !personOf(m.name)?.admin)
  const moderator = iAmAdmin || (!!channel && has(channel.perms, PERM.MODERATE))
  const canMute = touchable && (moderator || canPower(POWER.MUTE))
  const canMove = touchable && (moderator || canPower(POWER.MOVE))
  const targets = voiceChannels.value.filter(c => c.id !== m.channel)
  const activity = personOf(m.name)?.activity
  const v = voice.value
  const inSameCall = v.channel === m.channel && v.status !== 'idle'
  const watching = v.watching.includes(m.name)
  const p = prefs.value

  return (
    <div class="popover member-menu" ref={ref} style={{ left: m.x, top: m.y }}>
      <header>
        <Avatar name={m.name} size={36} />
        <div class="menu-who">
          <b>{shown(m.name)}</b>
          {activity && <ActivityLine a={activity} />}
          {member?.server_muted && <div class="tag danger">silenciado por moderador</div>}
          {member?.screen_blocked && <div class="tag danger">tela bloqueada</div>}
          {member && !member.can_speak && <div class="tag">sem permissão de falar</div>}
        </div>
      </header>
      {isMe ? (
        <VolumeSlider
          label="Volume do meu microfone"
          value={p.micGain}
          onInput={val => {
            setPrefs({ micGain: val })
            applyMicGain()
          }}
        />
      ) : (
        <>
          <VolumeSlider
            label="Volume da voz (só para mim)"
            value={voiceVolumeOf(m.name)}
            onInput={val => {
              setPrefs({ voiceVolume: { ...prefs.value.voiceVolume, [m.name]: val } })
              applyVolumes()
            }}
          />
          <VolumeSlider
            label="Volume do som da tela (só para mim)"
            value={screenVolumeOf(m.name)}
            onInput={val => {
              setPrefs({ screenVolume: { ...prefs.value.screenVolume, [m.name]: val } })
              applyVolumes()
            }}
          />
          <label class="check">
            <input
              type="checkbox"
              checked={!!p.localMute[m.name]}
              onChange={e => {
                setPrefs({ localMute: { ...prefs.value.localMute, [m.name]: (e.target as HTMLInputElement).checked } })
                applyVolumes()
              }}
            />
            Silenciar a voz só para mim
          </label>
        </>
      )}
      {member?.screen && inSameCall && (
        <button class="btn block" onClick={() => (watching ? unwatch(m.name) : watch(m.name), (memberMenu.value = null))}>
          {watching ? 'Parar de assistir a tela' : isMe ? 'Ver minha tela' : 'Assistir a tela'}
        </button>
      )}
      {(canMute || canMove) && member && (
        <div class="mod-actions">
          {canMute && (
            <>
              <button class={`btn block${member.server_muted ? '' : ' danger'}`} onClick={() => moderate(m.name, member.server_muted ? 'unmute' : 'mute')}>
                <Icon name={member.server_muted ? 'mic' : 'micOff'} size={16} />
                {member.server_muted ? 'Liberar a voz' : 'Silenciar a voz'}
              </button>
              <button class={`btn block${member.screen_blocked ? '' : ' danger'}`} onClick={() => moderate(m.name, member.screen_blocked ? 'screen_unblock' : 'screen_block')}>
                <Icon name={member.screen_blocked ? 'screen' : 'screenOff'} size={16} />
                {member.screen_blocked ? 'Liberar a tela' : 'Bloquear a tela'}
              </button>
            </>
          )}
          {canMove && targets.length > 0 && (
            <div class="move-to">
              <span class="muted small">
                <Icon name="move" size={13} /> Mover para
              </span>
              {targets.map(c => (
                <button key={c.id} class="btn small" disabled={!iAmAdmin && !canPower(POWER.MOVE) && !has(c.perms, PERM.MODERATE)} onClick={() => (moveMember(m.name, c.id), (memberMenu.value = null))}>
                  <Icon name="speaker" size={14} /> {c.name}
                </button>
              ))}
            </div>
          )}
          {canMove && (
            <button class="btn block danger" onClick={() => (moderate(m.name, 'disconnect'), (memberMenu.value = null))}>
              <Icon name="hangup" size={16} /> Desconectar da voz
            </button>
          )}
        </div>
      )}
    </div>
  )
}
