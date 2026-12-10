import { useState } from 'preact/hooks'
import { api } from '../api'
import { canManageChannel, canPower, connection, current, hasUnread, me, modal, personOf, prefs, shown, textChannels, toast, voiceChannels, voiceStates } from '../state'
import { has, PERM, POWER, type Channel, type ChannelKind } from '../types'
import { join, leave, moveMember, speaking, startScreen, stopScreen, toggleDeafen, toggleMute, voice } from '../voice'
import { Avatar, Modal, ScreenOptions } from './Common'
import { Icon } from './Icon'
import { openMemberMenu } from './MemberMenu'

/** quem está sendo arrastado de um canal de voz para outro */
const DRAG = 'application/x-concord-member'

export function Sidebar({ onPick }: { onPick: () => void }) {
  const v = voice.value
  const [creating, setCreating] = useState<ChannelKind | null>(null)
  const [menu, setMenu] = useState<{ c: Channel; x: number; y: number } | null>(null)
  const canCreate = canPower(POWER.CHANNELS)
  const channelMenu = (e: MouseEvent, c: Channel) => {
    if (!canManageChannel(c)) return
    e.preventDefault()
    setMenu({ c, x: Math.min(e.clientX, window.innerWidth - 200), y: Math.min(e.clientY, window.innerHeight - 120) })
  }
  const section = (title: string, kind: ChannelKind) => (
    <div class="section-title">
      <span>{title}</span>
      {canCreate && (
        <button class="icon-btn tiny" title={kind === 'text' ? 'Criar canal de texto' : 'Criar canal de voz'} onClick={() => setCreating(kind)}>
          <Icon name="plus" size={15} />
        </button>
      )}
    </div>
  )
  return (
    <aside class="sidebar">
      <header class="server-head">
        <img src="/favicon.svg" width={22} height={22} alt="" />
        <span>Concord</span>
        <span class={`conn ${connection.value}`} title={connection.value === 'online' ? 'Conectado' : 'Reconectando…'} />
      </header>
      <nav class="channel-list">
        {section('Canais de texto', 'text')}
        {textChannels.value.map(c => (
          <button
            key={c.id}
            class={`channel${current.value === c.id ? ' active' : ''}${hasUnread(c.id) ? ' unread' : ''}`}
            onClick={() => ((current.value = c.id), onPick())}
            onContextMenu={e => channelMenu(e, c)}
          >
            <Icon name="hash" size={18} />
            <span class="name">{c.name}</span>
            {!has(c.perms, PERM.SEND) && <Icon name="lock" size={14} class="muted" />}
          </button>
        ))}
        {section('Canais de voz', 'voice')}
        {voiceChannels.value.map(c => (
          <VoiceChannelRow key={c.id} c={c} onPick={onPick} onMenu={e => channelMenu(e, c)} />
        ))}
      </nav>
      {creating && <NewChannel kind={creating} onClose={() => setCreating(null)} />}
      {menu && <ChannelMenu {...menu} onClose={() => setMenu(null)} />}
      {v.status !== 'idle' && <VoiceBar />}
      <footer class="user-panel">
        <button class="who-btn" title="Editar perfil" onClick={() => (modal.value = 'settings')}>
          <Avatar name={me.value?.name ?? ''} size={32} speaking={!!speaking.value[me.value?.name ?? '']} status="on" ring="#141519" />
          <div class="who">
            <b>{shown(me.value?.name ?? '')}</b>
            <span class="muted small">{personOf(me.value?.name ?? '')?.activity ? `Jogando ${personOf(me.value!.name)!.activity!.name}` : me.value?.admin ? 'administrador' : 'online'}</span>
          </div>
        </button>
        <button class={`icon-btn${v.muted ? ' off' : ''}`} onClick={toggleMute} title={v.muted ? 'Ligar microfone' : 'Mutar microfone'}>
          <Icon name={v.muted ? 'micOff' : 'mic'} />
        </button>
        <button class={`icon-btn${v.deafened ? ' off' : ''}`} onClick={toggleDeafen} title={v.deafened ? 'Ligar som' : 'Desligar som'}>
          <Icon name={v.deafened ? 'headOff' : 'head'} />
        </button>
        {me.value?.admin ? (
          <button class="icon-btn" onClick={() => (modal.value = 'admin')} title="Administração: acessos, canais e permissões">
            <Icon name="shield" />
          </button>
        ) : (
          canPower(POWER.INVITE) && (
            <button class="icon-btn" onClick={() => (modal.value = 'invites')} title="Criar login para alguém">
              <Icon name="userPlus" />
            </button>
          )
        )}
        <button class="icon-btn" onClick={() => (modal.value = 'settings')} title="Ajustes">
          <Icon name="gear" />
        </button>
      </footer>
    </aside>
  )
}

function VoiceChannelRow({ c, onPick, onMenu }: { c: Channel; onPick: () => void; onMenu: (e: MouseEvent) => void }) {
  const members = voiceStates.value[c.id] ?? []
  const v = voice.value
  const canConnect = has(c.perms, PERM.CONNECT)
  const [over, setOver] = useState(false)
  // arrastar alguém para cá: precisa do poder de mover (ou moderar os canais)
  const canMoveHere = !!me.value?.admin || canPower(POWER.MOVE) || has(c.perms, PERM.MODERATE)
  return (
    <div
      class={`voice-channel${over ? ' drop' : ''}`}
      onDragOver={e => {
        if (!canMoveHere || !e.dataTransfer?.types.includes(DRAG)) return
        e.preventDefault()
        setOver(true)
      }}
      onDragLeave={e => !(e.currentTarget as HTMLElement).contains(e.relatedTarget as Node) && setOver(false)}
      onDrop={e => {
        setOver(false)
        const data = e.dataTransfer?.getData(DRAG)
        if (!data) return
        e.preventDefault()
        const { name, from } = JSON.parse(data) as { name: string; from: number }
        if (from !== c.id) moveMember(name, c.id)
      }}
    >
      <button
        onContextMenu={onMenu}
        class={`channel${current.value === c.id ? ' active' : ''}${v.channel === c.id ? ' connected' : ''}`}
        onClick={() => {
          current.value = c.id
          onPick()
          if (canConnect && v.channel !== c.id) void join(c.id)
        }}
        title={canConnect ? 'Entrar na voz' : 'Sem permissão para entrar'}
      >
        <Icon name="speaker" size={18} />
        <span class="name">{c.name}</span>
        {!canConnect && <Icon name="lock" size={14} class="muted" />}
      </button>
      {members.map(m => (
        <div
          key={m.name}
          class="voice-member"
          draggable={canMoveHere && m.name !== me.value?.name && !(personOf(m.name)?.admin && !me.value?.admin)}
          onDragStart={e => e.dataTransfer?.setData(DRAG, JSON.stringify({ name: m.name, from: c.id }))}
          onClick={e => openMemberMenu(e, m.name, c.id)}
          onContextMenu={e => openMemberMenu(e, m.name, c.id)}
        >
          <Avatar name={m.name} size={22} speaking={!!speaking.value[m.name] && !m.muted && !m.server_muted} />
          <span class="name">{shown(m.name)}</span>
          {m.screen && <span class="live">AO VIVO</span>}
          {m.screen_blocked && (
            <span title="Tela bloqueada por moderador">
              <Icon name="screenOff" size={14} class="danger" />
            </span>
          )}
          {(m.server_muted || !m.can_speak) && <Icon name="micOff" size={14} class="danger" />}
          {m.muted && !m.server_muted && m.can_speak && <Icon name="micOff" size={14} class="muted" />}
          {m.deafened && <Icon name="headOff" size={14} class="muted" />}
        </div>
      ))}
    </div>
  )
}

function VoiceBar() {
  const v = voice.value
  const [picker, setPicker] = useState(false)
  const channel = voiceChannels.value.find(c => c.id === v.channel)
  const canScreen = !!channel && has(channel.perms, PERM.SCREEN)
  return (
    <div class="voice-bar">
      <div class="voice-status">
        <b class={v.status === 'connected' ? 'ok' : 'warn'}>{v.status === 'connected' ? 'Voz conectada' : 'Conectando…'}</b>
        <span class="muted small">{channel?.name}</span>
      </div>
      {v.sharing ? (
        <button class="icon-btn live-btn" onClick={stopScreen} title="Parar de compartilhar a tela">
          <Icon name="screenOff" />
        </button>
      ) : (
        <button class="icon-btn" disabled={!canScreen} onClick={() => setPicker(!picker)} title={canScreen ? 'Compartilhar a tela' : 'Sem permissão para compartilhar a tela'}>
          <Icon name="screen" />
        </button>
      )}
      <button class="icon-btn danger" onClick={leave} title="Sair da voz">
        <Icon name="hangup" />
      </button>
      {picker && <ScreenPicker onClose={() => setPicker(false)} />}
    </div>
  )
}

function ScreenPicker({ onClose }: { onClose: () => void }) {
  return (
    <div class="popover screen-picker">
      <b>Compartilhar a tela</b>
      <ScreenOptions />
      <div class="row">
        <button class="btn" onClick={onClose}>
          Cancelar
        </button>
        <button
          class="btn primary"
          onClick={() => {
            onClose()
            void startScreen(prefs.value.quality, prefs.value.screenAudio)
          }}
        >
          Compartilhar
        </button>
      </div>
    </div>
  )
}

function NewChannel({ kind: initial, onClose }: { kind: ChannelKind; onClose: () => void }) {
  const [kind, setKind] = useState<ChannelKind>(initial)
  const [name, setName] = useState('')
  const [busy, setBusy] = useState(false)
  const create = async () => {
    if (!name.trim() || busy) return
    setBusy(true)
    try {
      const { id } = await api.createChannel(kind, name.trim())
      current.value = id
      onClose()
    } catch (e: any) {
      toast(e.message, 'error')
    } finally {
      setBusy(false)
    }
  }
  return (
    <Modal title="Criar canal" onClose={onClose}>
      <div class="seg" role="radiogroup">
        <button type="button" class={kind === 'text' ? 'on' : ''} onClick={() => setKind('text')}>
          Texto
        </button>
        <button type="button" class={kind === 'voice' ? 'on' : ''} onClick={() => setKind('voice')}>
          Voz
        </button>
      </div>
      <form
        class="row"
        onSubmit={e => {
          e.preventDefault()
          void create()
        }}
      >
        <input autoFocus style={{ flex: 1 }} placeholder="Nome do canal" value={name} maxLength={50} onInput={e => setName((e.target as HTMLInputElement).value)} />
        <button class="btn primary" disabled={!name.trim() || busy}>
          Criar
        </button>
      </form>
    </Modal>
  )
}

/** Clique direito num canal que a pessoa pode mudar: renomear ou apagar. */
function ChannelMenu({ c, x, y, onClose }: { c: Channel; x: number; y: number; onClose: () => void }) {
  return (
    <div class="backdrop clear" onMouseDown={e => e.target === e.currentTarget && onClose()} onContextMenu={e => (e.preventDefault(), onClose())}>
      <div class="popover menu" style={{ left: x, top: y }}>
        <button
          class="menu-item"
          onClick={async () => {
            onClose()
            const n = prompt('Novo nome do canal', c.name)
            if (n && n.trim() !== c.name) await api.updateChannel(c.id, { name: n.trim() }).catch(e => toast(e.message, 'error'))
          }}
        >
          <Icon name="edit" size={15} /> Renomear
        </button>
        <button
          class="menu-item danger"
          onClick={async () => {
            onClose()
            const what = c.kind === 'text' ? ' As mensagens e arquivos dele serão apagados.' : ''
            if (!confirm(`Apagar o canal ${c.name}?${what}`)) return
            await api.deleteChannel(c.id).catch(e => toast(e.message, 'error'))
          }}
        >
          <Icon name="trash" size={15} /> Apagar
        </button>
      </div>
    </div>
  )
}
