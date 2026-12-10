import { useState } from 'preact/hooks'
import { api } from '../api'
import { connect } from '../socket'
import { play } from '../sounds'
import { me } from '../state'

export function Login() {
  const [key, setKey] = useState('')
  const [error, setError] = useState('')
  const [busy, setBusy] = useState(false)

  const submit = async (e: Event) => {
    e.preventDefault()
    if (!key.trim()) return
    setBusy(true)
    setError('')
    try {
      me.value = await api.login(key.trim())
      play('login')
      connect()
    } catch (err: any) {
      setError(err.message)
    } finally {
      setBusy(false)
    }
  }

  return (
    <div class="login">
      <form class="login-card" onSubmit={submit}>
        <div class="brand">
          <img src="/favicon.svg" width={48} height={48} alt="" />
          <h1>Concord</h1>
        </div>
        <p>Cole a chave de acesso que o administrador te passou.</p>
        <input
          type="password"
          autoFocus
          placeholder="cnc_…"
          value={key}
          onInput={e => setKey((e.target as HTMLInputElement).value)}
          autoComplete="current-password"
          spellcheck={false}
        />
        {error && <div class="form-error">{error}</div>}
        <button class="btn primary" disabled={busy || !key.trim()}>
          {busy ? 'Entrando…' : 'Entrar'}
        </button>
        <a class="muted small" href="#desktop" onClick={e => (e.preventDefault(), document.getElementById('desktop-help')?.toggleAttribute('hidden'))}>
          App para Windows
        </a>
        <DesktopHelp id="desktop-help" hidden />
      </form>
    </div>
  )
}

/** Os apps (Windows e celular) ficam na loja da Cutwise; o download não é mais por aqui. */
const APPS_URL = 'https://app.cutwise.site/?app=concord'

export function DesktopHelp({ id, hidden }: { id?: string; hidden?: boolean }) {
  return (
    <div class="desktop-help" id={id} hidden={hidden}>
      <p class="muted small">
        O app para Windows fica na loja de apps:{' '}
        <a href={APPS_URL} target="_blank" rel="noopener noreferrer">
          app.cutwise.site
        </a>
        . Lá você copia o comando de instalação; depois ele se atualiza sozinho.
      </p>
    </div>
  )
}
