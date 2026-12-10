import { useEffect, useState } from 'preact/hooks'
import { api, type AdminPerson } from '../api'
import { channels, people, shown, toast } from '../state'
import { has, PERM, PERM_ALL, PERM_NAMES, POWER_NAMES, type Channel, type Rule } from '../types'
import { Avatar, Modal } from './Common'
import { Icon } from './Icon'

export function Admin({ onClose }: { onClose: () => void }) {
  const [tab, setTab] = useState<'people' | 'channels'>('people')
  return (
    <Modal title="Administração" onClose={onClose} wide>
      <div class="tabs">
        <button class={tab === 'people' ? 'active' : ''} onClick={() => setTab('people')}>
          <Icon name="key" size={16} /> Acessos
        </button>
        <button class={tab === 'channels' ? 'active' : ''} onClick={() => setTab('channels')}>
          <Icon name="hash" size={16} /> Canais e permissões
        </button>
      </div>
      {tab === 'people' ? <People /> : <Channels />}
    </Modal>
  )
}

const date = (ms?: number | null) => (ms ? new Date(ms).toLocaleString('pt-BR', { dateStyle: 'short', timeStyle: 'short' }) : 'nunca')

function People() {
  const [list, setList] = useState<AdminPerson[]>([])
  const [name, setName] = useState('')
  const [created, setCreated] = useState<{ name: string; token: string } | null>(null)

  const load = () => api.people().then(setList).catch(e => toast(e.message, 'error'))
  useEffect(() => void load(), [people.value])

  const create = async (who: string) => {
    try {
      const r = await api.createToken(who)
      setCreated({ name: r.name, token: r.token })
      setName('')
      void load()
    } catch (e: any) {
      toast(e.message, 'error')
    }
  }

  return (
    <div class="admin-people">
      <form
        class="row"
        onSubmit={e => {
          e.preventDefault()
          if (name.trim()) void create(name.trim())
        }}
      >
        <input placeholder="Nome da pessoa" value={name} maxLength={32} onInput={e => setName((e.target as HTMLInputElement).value)} />
        <button class="btn primary" disabled={!name.trim()}>
          Gerar chave
        </button>
      </form>
      {created && (
        <div class="token-reveal">
          <p>
            Chave de <b>{created.name}</b>. Ela aparece <b>só agora</b>: o servidor guarda apenas o hash.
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
      <ul class="person-list">
        {list.map(p => (
          <li key={p.name}>
            <div class="person-head">
              <Avatar name={p.name} size={32} />
              <b>{shown(p.name)}</b>
              {shown(p.name) !== p.name && <span class="muted small">{p.name}</span>}
              <span class={`dot ${p.online ? 'on' : ''}`} title={p.online ? 'online' : 'offline'} />
              {p.admin && <span class="tag">administrador{p.fixed ? ' · fixo no .env' : ''}</span>}
              <span class="spacer" />
              <button class="btn small" onClick={() => void create(p.name)} title="Gera mais uma chave para a mesma pessoa (outro aparelho)">
                Nova chave
              </button>
              {!p.fixed && (
                <button
                  class="btn small danger"
                  onClick={async () => {
                    if (!confirm(`Apagar ${p.name}? As chaves param na hora e as regras dela nos canais somem. As mensagens ficam.`)) return
                    try {
                      await api.deletePerson(p.name)
                      void load()
                    } catch (e: any) {
                      toast(e.message, 'error')
                    }
                  }}
                >
                  Apagar
                </button>
              )}
            </div>
            {!p.admin && <Powers p={p} onChange={load} />}
            {p.tokens.length > 0 && (
              <ul class="tokens">
                {p.tokens.map(t => (
                  <li key={t.id}>
                    <code>••••{t.last4}</code>
                    <span class="muted small">
                      criada {date(t.created_at)} por {t.created_by} · último uso {date(t.last_used)}
                    </span>
                    <button
                      class="btn small danger"
                      onClick={async () => {
                        if (!confirm('Revogar esta chave? Quem usa ela sai na hora.')) return
                        await api.revokeToken(t.id).catch(e => toast(e.message, 'error'))
                        void load()
                      }}
                    >
                      Revogar
                    </button>
                  </li>
                ))}
              </ul>
            )}
          </li>
        ))}
      </ul>
    </div>
  )
}

/** O que a pessoa pode fazer no servidor todo (o admin liga e desliga). */
function Powers({ p, onChange }: { p: AdminPerson; onChange: () => void }) {
  return (
    <div class="powers">
      {POWER_NAMES.map(([bit, label, help]) => {
        const on = has(p.powers, bit)
        return (
          <button
            key={bit}
            class={`power${on ? ' on' : ''}`}
            title={help}
            onClick={async () => {
              try {
                await api.setPowers(p.name, on ? p.powers & ~bit : p.powers | bit)
                onChange()
              } catch (e: any) {
                toast(e.message, 'error')
              }
            }}
          >
            {on ? '✓' : '+'} {label}
          </button>
        )
      })}
    </div>
  )
}

function Channels() {
  const [name, setName] = useState('')
  const [kind, setKind] = useState<'text' | 'voice'>('text')
  const [open, setOpen] = useState<number | null>(null)
  const list = channels.value

  const move = async (i: number, d: number) => {
    const ids = list.map(c => c.id)
    const j = i + d
    if (j < 0 || j >= ids.length) return
    ;[ids[i], ids[j]] = [ids[j], ids[i]]
    await api.reorder(ids).catch(e => toast(e.message, 'error'))
  }

  return (
    <div class="admin-channels">
      <form
        class="row"
        onSubmit={async e => {
          e.preventDefault()
          if (!name.trim()) return
          try {
            await api.createChannel(kind, name.trim())
            setName('')
          } catch (err: any) {
            toast(err.message, 'error')
          }
        }}
      >
        <select value={kind} onChange={e => setKind((e.target as HTMLSelectElement).value as 'text' | 'voice')}>
          <option value="text">Texto</option>
          <option value="voice">Voz</option>
        </select>
        <input placeholder="Nome do canal" value={name} maxLength={50} onInput={e => setName((e.target as HTMLInputElement).value)} />
        <button class="btn primary" disabled={!name.trim()}>
          Criar canal
        </button>
      </form>
      <ul class="channel-admin">
        {list.map((c, i) => (
          <li key={c.id}>
            <div class="channel-admin-row">
              <Icon name={c.kind === 'text' ? 'hash' : 'speaker'} size={18} />
              <b>{c.name}</b>
              {c.created_by && <span class="muted small">criado por {shown(c.created_by)}</span>}
              {c.everyone !== undefined && !has(c.everyone, PERM.VIEW) && <span class="tag">privado</span>}
              {(c.rules?.length ?? 0) > 0 && <span class="tag">{c.rules!.length} regra(s)</span>}
              <span class="spacer" />
              <button class="icon-btn" title="Subir" onClick={() => move(i, -1)}>
                <Icon name="up" size={16} />
              </button>
              <button class="icon-btn" title="Descer" onClick={() => move(i, 1)}>
                <Icon name="down" size={16} />
              </button>
              <button
                class="btn small"
                onClick={async () => {
                  const n = prompt('Novo nome do canal', c.name)
                  if (n && n.trim() !== c.name) await api.updateChannel(c.id, { name: n.trim() }).catch(e => toast(e.message, 'error'))
                }}
              >
                Renomear
              </button>
              <button class={`btn small${open === c.id ? ' primary' : ''}`} onClick={() => setOpen(open === c.id ? null : c.id)}>
                Permissões
              </button>
              <button
                class="btn small danger"
                onClick={async () => {
                  const what = c.kind === 'text' ? ' Todas as mensagens e arquivos dele serão apagados (o registro no storagebox fica).' : ''
                  if (!confirm(`Apagar o canal ${c.name}?${what}`)) return
                  await api.deleteChannel(c.id).catch(e => toast(e.message, 'error'))
                }}
              >
                Apagar
              </button>
            </div>
            {open === c.id && <PermEditor c={c} />}
          </li>
        ))}
      </ul>
    </div>
  )
}

type Tri = 'inherit' | 'allow' | 'deny'
const triOf = (r: Rule | undefined, bit: number): Tri => (r && has(r.allow, bit) ? 'allow' : r && has(r.deny, bit) ? 'deny' : 'inherit')

/** Permissões por canal: o que vale para todos + regra por pessoa (herda / permite / nega). */
function PermEditor({ c }: { c: Channel }) {
  const everyone = c.everyone ?? 0
  const rules = c.rules ?? []
  const [extra, setExtra] = useState<string[]>([])
  const names = [...rules.map(r => r.person), ...extra.filter(n => !rules.some(r => r.person === n))]
  const candidates = people.value.filter(p => !p.admin && !names.includes(p.name))

  const setEveryone = (bit: number, on: boolean) => {
    let next = on ? everyone | bit : everyone & ~bit
    // sem "ver", nada mais vale: desmarca o resto também para não confundir
    if (bit === PERM.VIEW && !on) next = 0
    if (on && bit !== PERM.VIEW) next |= PERM.VIEW
    void api.updateChannel(c.id, { everyone: next & PERM_ALL }).catch(e => toast(e.message, 'error'))
  }

  const cycle = (person: string, bit: number) => {
    const r = rules.find(x => x.person === person)
    let allow = r?.allow ?? 0
    let deny = r?.deny ?? 0
    const state = triOf(r, bit)
    allow &= ~bit
    deny &= ~bit
    if (state === 'inherit') allow |= bit
    else if (state === 'allow') deny |= bit
    void api.setRule(c.id, person, allow, deny).catch(e => toast(e.message, 'error'))
  }

  const effective = (person: string, bit: number) => {
    const r = rules.find(x => x.person === person)
    let p = everyone
    if (r) p = (p & ~r.deny) | r.allow
    if (!has(p, PERM.VIEW)) return false
    return has(p, bit)
  }

  const bits = PERM_NAMES.filter(([bit]) => c.kind === 'text' ? ![PERM.CONNECT, PERM.SPEAK, PERM.SCREEN].includes(bit as never) : bit !== PERM.SEND && bit !== PERM.ATTACH)

  return (
    <div class="perm-editor">
      <table>
        <thead>
          <tr>
            <th />
            {bits.map(([bit, label, help]) => (
              <th key={bit} title={help}>
                {label}
              </th>
            ))}
            <th />
          </tr>
        </thead>
        <tbody>
          <tr class="everyone">
            <td>
              <b>Todos</b>
            </td>
            {bits.map(([bit]) => (
              <td key={bit}>
                <input type="checkbox" checked={has(everyone, bit)} onChange={e => setEveryone(bit, (e.target as HTMLInputElement).checked)} />
              </td>
            ))}
            <td />
          </tr>
          {names.map(person => {
            const r = rules.find(x => x.person === person)
            return (
              <tr key={person}>
                <td>
                  <Avatar name={person} size={20} /> {person}
                </td>
                {bits.map(([bit, label]) => {
                  const t = triOf(r, bit)
                  const eff = effective(person, bit)
                  return (
                    <td key={bit}>
                      <button
                        class={`tri ${t}`}
                        title={`${label}: ${t === 'inherit' ? `herda de Todos (${eff ? 'pode' : 'não pode'})` : t === 'allow' ? 'permitido' : 'negado'} — clique para trocar`}
                        onClick={() => cycle(person, bit)}
                      >
                        {t === 'allow' ? '✓' : t === 'deny' ? '✕' : eff ? '·✓' : '·✕'}
                      </button>
                    </td>
                  )
                })}
                <td>
                  <button
                    class="icon-btn"
                    title="Tirar a regra (volta a herdar de Todos)"
                    onClick={() => {
                      setExtra(extra.filter(n => n !== person))
                      if (r) void api.deleteRule(c.id, person).catch(e => toast(e.message, 'error'))
                    }}
                  >
                    <Icon name="x" size={14} />
                  </button>
                </td>
              </tr>
            )
          })}
        </tbody>
      </table>
      <div class="row">
        <select
          value=""
          onChange={e => {
            const v = (e.target as HTMLSelectElement).value
            if (v) setExtra([...extra, v])
          }}
        >
          <option value="">+ Regra para uma pessoa…</option>
          {candidates.map(p => (
            <option key={p.name} value={p.name}>
              {p.name}
            </option>
          ))}
        </select>
      </div>
      <p class="muted small">
        <b>Todos</b> vale para quem não tem regra. Na linha de uma pessoa, clique para alternar: <span class="tri inherit">·</span> herda de Todos →{' '}
        <span class="tri allow">✓</span> permite → <span class="tri deny">✕</span> nega. Sem <b>Ver o canal</b>, a pessoa nem vê o canal. O administrador sempre pode tudo.
        Mudanças valem na hora: quem perde "Entrar na voz" sai da chamada, quem perde "Falar" fica mudo e quem perde "Compartilhar tela" tem a tela parada.
      </p>
    </div>
  )
}
