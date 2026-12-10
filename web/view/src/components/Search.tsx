// Busca no canal de texto: resultados à direita; clicar leva até a mensagem no chat.
import { signal } from '@preact/signals'
import type { ComponentChildren } from 'preact'
import { api } from '../api'
import { loadOlder, logs, shown, toast } from '../state'
import type { Message } from '../types'
import { Avatar, Spinner } from './Common'
import { Icon } from './Icon'

export interface SearchState {
  channel: number
  q: string
  results: Message[]
  more: boolean
  loading: boolean
}
export const search = signal<SearchState | null>(null)
/** mensagem destacada depois de pular para ela */
export const highlight = signal<number | null>(null)

export async function runSearch(channel: number, q: string, more = false) {
  const text = q.trim()
  if (!text) return void (search.value = null)
  const prev = search.value
  const before = more && prev?.channel === channel && prev.q === text ? prev.results[prev.results.length - 1]?.id : undefined
  search.value = { channel, q: text, results: before ? prev!.results : [], more: false, loading: true }
  try {
    const page = await api.search(channel, text, before)
    if (search.value?.channel !== channel || search.value.q !== text) return
    search.value = { channel, q: text, results: [...(before ? prev!.results : []), ...page.messages], more: page.more, loading: false }
  } catch (e: any) {
    toast(e.message, 'error')
    if (search.value) search.value = { ...search.value, loading: false }
  }
}

const sleep = (ms: number) => new Promise(r => setTimeout(r, ms))

/** Carrega o histórico até a mensagem aparecer, rola até ela e pisca. */
export async function jumpTo(channel: number, id: number) {
  for (let i = 0; i < 60; i++) {
    const l = logs.value[channel]
    if (l?.list.some(m => m.id === id) || l?.complete) break
    if (l?.loading) await sleep(80)
    else await loadOlder(channel)
  }
  highlight.value = id
  requestAnimationFrame(() => document.getElementById(`msg-${id}`)?.scrollIntoView({ block: 'center', behavior: 'smooth' }))
  setTimeout(() => highlight.value === id && (highlight.value = null), 2600)
}

const norm = (s: string) => s.normalize('NFD').replace(/\p{M}/gu, '').toLowerCase()

/** Destaca as palavras que começam com algum termo da busca (sem acento e sem maiúscula). */
function marked(text: string, q: string): ComponentChildren[] {
  const terms = q.split(/\s+/).map(norm).filter(Boolean)
  const out: ComponentChildren[] = []
  let last = 0
  for (const m of text.matchAll(/[\p{L}\p{N}]+/gu)) {
    if (terms.some(t => norm(m[0]).startsWith(t))) {
      if (m.index! > last) out.push(text.slice(last, m.index))
      out.push(<mark>{m[0]}</mark>)
      last = m.index! + m[0].length
    }
  }
  if (last < text.length) out.push(text.slice(last))
  return out
}

const when = (ms: number) => new Date(ms).toLocaleString('pt-BR', { dateStyle: 'short', timeStyle: 'short' })

export function SearchPanel({ s }: { s: SearchState }) {
  return (
    <aside class="members search-panel">
      <header class="search-head">
        <b>{s.loading && !s.results.length ? 'Buscando…' : s.results.length ? `${s.results.length}${s.more ? '+' : ''} resultado${s.results.length > 1 ? 's' : ''}` : 'Nada encontrado'}</b>
        <button class="icon-btn" title="Fechar a busca" onClick={() => (search.value = null)}>
          <Icon name="x" size={16} />
        </button>
      </header>
      <div class="search-results">
        {s.results.map(m => (
          <button key={m.id} class="search-hit" onClick={() => void jumpTo(s.channel, m.id)} title="Ir até a mensagem">
            <Avatar name={m.author} size={28} />
            <span class="search-hit-body">
              <span class="search-hit-meta">
                <b>{shown(m.author)}</b>
                <time>{when(m.at)}</time>
              </span>
              <span class="search-hit-text">{m.content ? marked(m.content, s.q) : <i class="muted">{m.attachments.length} arquivo(s)</i>}</span>
            </span>
          </button>
        ))}
        {s.loading && (
          <div class="center">
            <Spinner />
          </div>
        )}
        {s.more && !s.loading && (
          <button class="btn small block" onClick={() => void runSearch(s.channel, s.q, true)}>
            Mais resultados
          </button>
        )}
      </div>
    </aside>
  )
}
