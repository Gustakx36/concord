import { useEffect, useRef } from 'preact/hooks'
import { me, prefs, screenVolumeOf, setPrefs, shown, voiceStates } from '../state'
import { has, PERM, QUALITIES, type Channel, type VoiceMember } from '../types'
import { applyVolumes, join, screens, speaking, unwatch, voice, watch } from '../voice'
import { Avatar } from './Common'
import { Icon } from './Icon'
import { MembersToggle } from './Chat'
import { openMemberMenu } from './MemberMenu'

export function VoiceRoom({ channel }: { channel: Channel }) {
  const members = voiceStates.value[channel.id] ?? []
  const v = voice.value
  const inThis = v.channel === channel.id && v.status !== 'idle'
  const canConnect = has(channel.perms, PERM.CONNECT)
  const myName = me.value?.name

  return (
    <section class="voice-room">
      <header class="topbar">
        <Icon name="speaker" />
        <b>{channel.name}</b>
        <span class="muted small">{members.length === 1 ? '1 pessoa na voz' : `${members.length} pessoas na voz`}</span>
        <span class="spacer" />
        <MembersToggle />
      </header>
      <div class="stage">
        {inThis && v.watching.length > 0 && (
          <div class={`screens n${Math.min(v.watching.length, 4)}`}>
            {v.watching.map(user => (
              <ScreenView key={user} user={user} member={members.find(m => m.name === user)} stream={screens.value[user]} />
            ))}
          </div>
        )}
        <div class="tiles">
          {members.map(m => (
            <MemberTile key={m.name} m={m} channel={channel.id} canWatch={inThis && m.name !== myName} />
          ))}
          {members.length === 0 && <p class="muted">Ninguém na voz ainda.</p>}
        </div>
        {!inThis && (
          <div class="join-cta">
            {canConnect ? (
              <button class="btn primary big" onClick={() => void join(channel.id)}>
                Entrar na voz
              </button>
            ) : (
              <p class="muted">
                <Icon name="lock" size={16} /> Você não tem permissão para entrar neste canal.
              </p>
            )}
            {canConnect && !has(channel.perms, PERM.SPEAK) && <p class="muted small">Você entra só para ouvir (sem permissão de falar).</p>}
          </div>
        )}
      </div>
    </section>
  )
}

function MemberTile({ m, channel, canWatch }: { m: VoiceMember; channel: number; canWatch: boolean }) {
  const talking = !!speaking.value[m.name] && !m.muted && !m.server_muted
  const watching = voice.value.watching.includes(m.name)
  const isMe = m.name === me.value?.name
  return (
    <div class={`tile${talking ? ' talking' : ''}`} onContextMenu={e => openMemberMenu(e, m.name, channel)} onClick={e => openMemberMenu(e, m.name, channel)}>
      <Avatar name={m.name} size={72} speaking={talking} />
      <div class="tile-name">
        <span>{shown(m.name)}</span>
        {m.screen_blocked && <Icon name="screenOff" size={16} class="danger" />}
        {(m.server_muted || !m.can_speak) && <Icon name="micOff" size={16} class="danger" />}
        {m.muted && !m.server_muted && m.can_speak && <Icon name="micOff" size={16} />}
        {m.deafened && <Icon name="headOff" size={16} />}
      </div>
      {m.screen && (
        <div class="tile-screen" onClick={e => e.stopPropagation()}>
          <span class="live">AO VIVO</span>
          <span class="muted small">
            {QUALITIES[m.screen.quality]?.label}
            {m.screen.audio ? ' · com som' : ''}
          </span>
          {isMe ? (
            <button class="btn small" title="Ver a sua tela como os outros veem" onClick={() => (watching ? unwatch(m.name) : watch(m.name))}>
              <Icon name={watching ? 'eyeOff' : 'eye'} size={14} /> {watching ? 'Parar de ver' : 'Ver minha tela'}
            </button>
          ) : (
            canWatch && (
              <button class={`btn small${watching ? '' : ' primary'}`} onClick={() => (watching ? unwatch(m.name) : watch(m.name))}>
                <Icon name={watching ? 'eyeOff' : 'eye'} size={14} /> {watching ? 'Parar de assistir' : 'Assistir'}
              </button>
            )
          )}
        </div>
      )}
    </div>
  )
}

function ScreenView({ user, member, stream }: { user: string; member?: VoiceMember; stream?: MediaStream }) {
  const video = useRef<HTMLVideoElement>(null)
  const box = useRef<HTMLDivElement>(null)
  useEffect(() => {
    if (video.current && video.current.srcObject !== (stream ?? null)) {
      video.current.srcObject = stream ?? null
      if (stream) void video.current.play().catch(() => {})
    }
  }, [stream])
  const vol = screenVolumeOf(user)
  const hasAudio = !!member?.screen?.audio && user !== me.value?.name
  return (
    <div class="screen-view" ref={box}>
      {/* o som da tela sai pelo mixador (volume próprio), não pelo <video> */}
      <video ref={video} autoplay playsInline muted onDblClick={() => box.current?.requestFullscreen()} />
      {!stream && <div class="screen-wait">Conectando à tela de {shown(user)}…</div>}
      <div class="screen-bar">
        <span class="live">AO VIVO</span>
        <b>{shown(user)}</b>
        {member?.screen && <span class="muted small">{QUALITIES[member.screen.quality]?.label}</span>}
        <span class="spacer" />
        {hasAudio && (
          <label class="inline-volume" title="Volume do som da tela (só para mim)">
            <button
              class="icon-btn"
              onClick={() => {
                setPrefs({ screenVolume: { ...prefs.value.screenVolume, [user]: vol > 0 ? 0 : 1 } })
                applyVolumes()
              }}
            >
              <Icon name={vol > 0 ? 'volume' : 'volumeOff'} size={18} />
            </button>
            <input
              type="range"
              min={0}
              max={200}
              step={5}
              value={Math.round(vol * 100)}
              onInput={e => {
                setPrefs({ screenVolume: { ...prefs.value.screenVolume, [user]: Number((e.target as HTMLInputElement).value) / 100 } })
                applyVolumes()
              }}
            />
            <span class="small">{Math.round(vol * 100)}%</span>
          </label>
        )}
        <button class="icon-btn" title="Tela cheia" onClick={() => box.current?.requestFullscreen()}>
          <Icon name="full" size={18} />
        </button>
        <button class="icon-btn" title="Parar de assistir" onClick={() => unwatch(user)}>
          <Icon name="x" size={18} />
        </button>
      </div>
    </div>
  )
}
