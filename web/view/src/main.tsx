import { effect } from '@preact/signals'
import { render } from 'preact'
import { useEffect, useState } from 'preact/hooks'
import { api } from './api'
import { Admin } from './components/Admin'
import { Chat } from './components/Chat'
import { Spinner, Toasts } from './components/Common'
import { Icon } from './components/Icon'
import { Invites } from './components/Invites'
import { Login } from './components/Login'
import { MemberList, ProfileCard } from './components/Members'
import { MemberMenu } from './components/MemberMenu'
import { search, SearchPanel } from './components/Search'
import { Settings } from './components/Settings'
import { Sidebar } from './components/Sidebar'
import { VoiceRoom } from './components/VoiceRoom'
import { connect } from './socket'
import { booted, channels, connection, currentChannel, hasUnread, me, modal, prefs } from './state'
import './styles.css'

function App() {
  const [checking, setChecking] = useState(true)
  const [nav, setNav] = useState(false)

  useEffect(() => {
    api
      .me()
      .then(m => {
        me.value = m
        connect()
      })
      .catch(() => {})
      .finally(() => setChecking(false))
  }, [])

  if (checking) return <Splash />
  if (!me.value) return <Login />
  if (!booted.value) return <Splash text={connection.value === 'offline' ? 'Sem conexão com o servidor. Tentando de novo…' : 'Conectando…'} />

  const ch = currentChannel.value
  const s = search.value
  // à direita: os resultados da busca (do canal aberto) ou a lista de pessoas
  const right = s && s.channel === ch?.id ? <SearchPanel s={s} /> : prefs.value.members ? <MemberList /> : null
  const close = () => (modal.value = null)
  return (
    <div class={`shell${nav ? ' nav-open' : ''}${right ? ' with-right' : ''}`}>
      <Sidebar onPick={() => setNav(false)} />
      <main>
        <button class="icon-btn nav-toggle" onClick={() => setNav(!nav)} title="Canais">
          <Icon name="menu" />
        </button>
        {connection.value !== 'online' && <div class="offline-bar">Reconectando ao servidor…</div>}
        {ch ? ch.kind === 'text' ? <Chat key={ch.id} channel={ch} /> : <VoiceRoom key={ch.id} channel={ch} /> : <div class="center muted">Nenhum canal disponível para você.</div>}
      </main>
      {right}
      {modal.value === 'settings' && <Settings onClose={close} />}
      {modal.value === 'admin' && <Admin onClose={close} />}
      {modal.value === 'invites' && <Invites onClose={close} />}
      <MemberMenu />
      <ProfileCard />
      <Toasts />
    </div>
  )
}

function Splash({ text }: { text?: string }) {
  return (
    <div class="splash">
      <img src="/favicon.svg" width={56} height={56} alt="" />
      <Spinner />
      {text && <p class="muted">{text}</p>}
    </div>
  )
}

// título com o número de canais com mensagem nova
effect(() => {
  const n = channels.value.filter(c => c.kind === 'text' && hasUnread(c.id)).length
  document.title = n ? `(${n}) Concord` : 'Concord'
})

render(<App />, document.getElementById('app')!)
