// Criar login para alguém (quem tem o poder de criar logins, sem ser admin).
import { useEffect, useState } from 'preact/hooks'
import { api, type Invite } from '../api'
import { toast } from '../state'
import { Avatar, Modal } from './Common'
import { Icon } from './Icon'

const date = (ms?: number | null) => (ms ? new Date(ms).toLocaleString('pt-BR', { dateStyle: 'short', timeStyle: 'short' }) : 'nunca')

export function Invites({ onClose }: { onClose: () => void }) {
  const [list, setList] = useState<Invite[]>([])
  const [name, setName] = useState('')
  const [created, setCreated] = useState<{ name: string; token: string } | null>(null)
  const load = () => api.invites().then(setList).catch(e => toast(e.message, 'error'))
  useEffect(() => void load(), [])

  const create = async () => {
    try {
      const r = await api.createToken(name.trim())
      setCreated({ name: r.name, token: r.token })
      setName('')
      void load()
    } catch (e: any) {
      toast(e.message, 'error')
    }
  }

  return (
    <Modal title="Criar login" onClose={onClose}>
      <form
        class="row"
        onSubmit={e => {
          e.preventDefault()
          if (name.trim()) void create()
        }}
      >
        <input style={{ flex: 1 }} placeholder="Nome da pessoa" value={name} maxLength={32} onInput={e => setName((e.target as HTMLInputElement).value)} />
        <button class="btn primary" disabled={!name.trim()}>
          Gerar chave
        </button>
      </form>
      {created && (
        <div class="token-reveal">
          <p>
            Chave de <b>{created.name}</b>. Ela aparece <b>só agora</b>.
          </p>
          <div class="copy-row">
            <code>{created.token}</code>
            <button class="btn small" onClick={() => navigator.clipboard.writeText(created.token).then(() => toast('Chave copiada', 'ok'))}>
              <Icon name="copy" size={14} /> Copiar
            </button>
          </div>
          <button class="btn small" onClick={() => setCreated(null)}>
            Já guardei
          </button>
        </div>
      )}
      {list.length > 0 && (
        <ul class="person-list">
          {list.map(t => (
            <li key={t.id}>
              <div class="person-head">
                <Avatar name={t.name} size={28} />
                <b>{t.name}</b>
                <code>••••{t.last4}</code>
                <span class="muted small">último uso {date(t.last_used)}</span>
                <span class="spacer" />
                <button
                  class="btn small danger"
                  onClick={async () => {
                    if (!confirm(`Revogar a chave de ${t.name}? Quem usa ela sai na hora.`)) return
                    await api.revokeInvite(t.id).catch(e => toast(e.message, 'error'))
                    void load()
                  }}
                >
                  Revogar
                </button>
              </div>
            </li>
          ))}
        </ul>
      )}
    </Modal>
  )
}
