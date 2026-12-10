import { signal } from '@preact/signals'
import type { ComponentChildren } from 'preact'
import { useEffect, useLayoutEffect, useRef, useState } from 'preact/hooks'
import { api, fileUrl, thumbUrl, upload, uploadThumb, videoPoster } from '../api'
import { colorOf, formatSize, loadOlder, logs, markRead, me, prefs, setPrefs, shown, toast } from '../state'
import { has, PERM, type Attachment, type Channel, type Message } from '../types'
import { Avatar, Spinner } from './Common'
import { Icon } from './Icon'
import { openProfile } from './Members'
import { highlight, runSearch, search } from './Search'

const lightbox = signal<Attachment | null>(null)
let addToComposer: ((files: File[]) => void) | null = null

const URL_RE = /(https?:\/\/[^\s<>"']+[^\s<>"'.,;:!?)\]])/g
function linkify(text: string): ComponentChildren[] {
  const out: ComponentChildren[] = []
  let last = 0
  for (const m of text.matchAll(URL_RE)) {
    if (m.index! > last) out.push(text.slice(last, m.index))
    out.push(
      <a href={m[0]} target="_blank" rel="noopener noreferrer">
        {m[0]}
      </a>,
    )
    last = m.index! + m[0].length
  }
  if (last < text.length) out.push(text.slice(last))
  return out
}

const time = (ms: number) => new Date(ms).toLocaleTimeString('pt-BR', { hour: '2-digit', minute: '2-digit' })
function when(ms: number) {
  const d = new Date(ms)
  const today = new Date()
  const y = new Date(today.getFullYear(), today.getMonth(), today.getDate() - 1)
  if (d.toDateString() === today.toDateString()) return `hoje às ${time(ms)}`
  if (d.toDateString() === y.toDateString()) return `ontem às ${time(ms)}`
  return `${d.toLocaleDateString('pt-BR')} ${time(ms)}`
}

export function Chat({ channel }: { channel: Channel }) {
  const log = logs.value[channel.id]
  const scroller = useRef<HTMLDivElement>(null)
  const atBottom = useRef(true)
  const keepFromBottom = useRef<number | null>(null)
  const [dragging, setDragging] = useState(false)
  const canModerate = has(channel.perms, PERM.MODERATE)
  const canAttach = has(channel.perms, PERM.ATTACH)

  useEffect(() => {
    if (!log) void loadOlder(channel.id)
    markRead(channel.id)
    const onVis = () => markRead(channel.id)
    document.addEventListener('visibilitychange', onVis)
    window.addEventListener('focus', onVis)
    return () => {
      document.removeEventListener('visibilitychange', onVis)
      window.removeEventListener('focus', onVis)
    }
  }, [channel.id, !!log])

  const first = log?.list[0]?.id
  const lastId = log?.list[log.list.length - 1]?.id
  useLayoutEffect(() => {
    const el = scroller.current
    if (!el) return
    if (keepFromBottom.current !== null) {
      // carregou mensagens antigas: mantém o que estava na tela no mesmo lugar
      el.scrollTop = el.scrollHeight - keepFromBottom.current
      keepFromBottom.current = null
    } else if (atBottom.current) {
      el.scrollTop = el.scrollHeight
    }
  }, [first, lastId, log?.list.length])

  const onScroll = () => {
    const el = scroller.current!
    atBottom.current = el.scrollHeight - el.scrollTop - el.clientHeight < 80
    if (el.scrollTop < 300 && log && !log.loading && !log.complete) {
      keepFromBottom.current = el.scrollHeight - el.scrollTop
      void loadOlder(channel.id)
    }
  }

  const list = log?.list ?? []
  return (
    <section
      class="chat"
      onDragOver={e => {
        if (!canAttach || !e.dataTransfer?.types.includes('Files')) return
        e.preventDefault()
        setDragging(true)
      }}
      onDragLeave={e => e.currentTarget === e.target && setDragging(false)}
      onDrop={e => {
        e.preventDefault()
        setDragging(false)
        if (canAttach && e.dataTransfer?.files.length) addToComposer?.([...e.dataTransfer.files])
      }}
    >
      <header class="topbar">
        <Icon name="hash" />
        <b>{channel.name}</b>
        <span class="spacer" />
        <SearchBox channel={channel} />
        <MembersToggle />
      </header>
      <div class="messages" ref={scroller} onScroll={onScroll}>
        {log?.complete && (
          <div class="channel-start">
            <h3># {channel.name}</h3>
            <p class="muted">Começo do canal. Imagens, vídeos e mensagens ficam guardados no storagebox.</p>
          </div>
        )}
        {(!log || log.loading) && (
          <div class="center">
            <Spinner />
          </div>
        )}
        {list.map((m, i) => {
          const prev = list[i - 1]
          const head = !prev || prev.author !== m.author || m.at - prev.at > 7 * 60_000
          return <MessageView key={m.id} m={m} head={head} canModerate={canModerate} />
        })}
      </div>
      {has(channel.perms, PERM.SEND) ? (
        <Composer channel={channel} />
      ) : (
        <div class="composer disabled">
          <Icon name="lock" size={16} /> Você não tem permissão para mandar mensagens neste canal.
        </div>
      )}
      {dragging && <div class="drop-overlay">Solte para enviar para #{channel.name}</div>}
      {lightbox.value && <Lightbox a={lightbox.value} />}
    </section>
  )
}

/** Campo de busca da barra do canal (Enter busca, Esc limpa). */
function SearchBox({ channel }: { channel: Channel }) {
  const s = search.value
  const [text, setText] = useState(s?.channel === channel.id ? s.q : '')
  return (
    <label class={`search-box${text ? ' filled' : ''}`}>
      <input
        value={text}
        placeholder="Buscar"
        maxLength={200}
        onInput={e => setText((e.target as HTMLInputElement).value)}
        onKeyDown={e => {
          if (e.key === 'Enter') void runSearch(channel.id, text)
          if (e.key === 'Escape') {
            setText('')
            search.value = null
            ;(e.target as HTMLInputElement).blur()
          }
        }}
      />
      {text ? (
        <button class="icon-btn" title="Limpar" onClick={() => (setText(''), (search.value = null))}>
          <Icon name="x" size={14} />
        </button>
      ) : (
        <Icon name="search" size={15} class="muted" />
      )}
    </label>
  )
}

/** Mostra/esconde a lista de pessoas à direita. */
export function MembersToggle() {
  const on = prefs.value.members
  return (
    <button class={`icon-btn${on ? ' on' : ''}`} title={on ? 'Esconder a lista de pessoas' : 'Mostrar a lista de pessoas'} onClick={() => setPrefs({ members: !on })}>
      <Icon name="users" />
    </button>
  )
}

function MessageView({ m, head, canModerate }: { m: Message; head: boolean; canModerate: boolean }) {
  const mine = m.author === me.value?.name
  const [editing, setEditing] = useState(false)
  const [draft, setDraft] = useState(m.content)

  const save = async () => {
    try {
      await api.edit(m.id, draft)
      setEditing(false)
    } catch (e: any) {
      toast(e.message, 'error')
    }
  }
  const remove = async () => {
    const what = m.attachments.length ? ` e ${m.attachments.length} arquivo(s) do storagebox` : ''
    if (!confirm(`Apagar esta mensagem${what}?`)) return
    try {
      await api.remove(m.id)
    } catch (e: any) {
      toast(e.message, 'error')
    }
  }

  return (
    <div class={`msg${head ? ' head' : ''}${highlight.value === m.id ? ' flash' : ''}`} id={`msg-${m.id}`}>
      {head ? (
        <span class="msg-avatar" onClick={e => openProfile(e, m.author)}>
          <Avatar name={m.author} size={38} />
        </span>
      ) : (
        <span class="gutter-time">{time(m.at)}</span>
      )}
      <div class="msg-body">
        {head && (
          <div class="msg-meta">
            <b class="msg-author" style={{ color: colorOf(m.author) }} onClick={e => openProfile(e, m.author)}>
              {shown(m.author)}
            </b>
            <time title={new Date(m.at).toLocaleString('pt-BR')}>{when(m.at)}</time>
          </div>
        )}
        {editing ? (
          <div class="edit-box">
            <textarea
              value={draft}
              autoFocus
              onInput={e => setDraft((e.target as HTMLTextAreaElement).value)}
              onKeyDown={e => {
                if (e.key === 'Enter' && !e.shiftKey) {
                  e.preventDefault()
                  void save()
                }
                if (e.key === 'Escape') setEditing(false)
              }}
            />
            <span class="muted small">Enter salva · Esc cancela</span>
          </div>
        ) : (
          m.content && (
            <div class="msg-text">
              {linkify(m.content)}
              {m.edited && <span class="edited"> (editada)</span>}
            </div>
          )
        )}
        {m.attachments.map(a => (
          <AttachmentView key={a.id} a={a} />
        ))}
      </div>
      {!editing && (mine || canModerate) && (
        <div class="msg-actions">
          {mine && (
            <button class="icon-btn" title="Editar" onClick={() => (setDraft(m.content), setEditing(true))}>
              <Icon name="edit" size={16} />
            </button>
          )}
          <button class="icon-btn" title={mine ? 'Apagar' : 'Apagar (moderação)'} onClick={remove}>
            <Icon name="trash" size={16} />
          </button>
        </div>
      )}
    </div>
  )
}

function fit(w?: number | null, h?: number | null, maxW = 420, maxH = 320) {
  if (!w || !h) return { width: maxW, height: Math.round((maxW * 9) / 16) }
  const s = Math.min(1, maxW / w, maxH / h)
  return { width: Math.round(w * s), height: Math.round(h * s) }
}

function AttachmentView({ a }: { a: Attachment }) {
  if (a.kind === 'image') {
    const size = fit(a.width, a.height)
    const animated = a.mime === 'image/gif' && a.size < 15 * 1024 * 1024
    return (
      <img
        class="att-image"
        src={animated || !a.thumb ? fileUrl(a) : thumbUrl(a)}
        width={size.width}
        height={size.height}
        loading="lazy"
        alt={a.name}
        onClick={() => (lightbox.value = a)}
      />
    )
  }
  if (a.kind === 'video') {
    const size = fit(a.width, a.height, 520, 380)
    return (
      <div class="att-video">
        <video controls preload="none" poster={a.thumb ? thumbUrl(a) : undefined} src={fileUrl(a)} width={size.width} height={size.height} />
        <div class="att-caption">
          <span>{a.name}</span>
          <span class="muted">{formatSize(a.size)}</span>
          <a href={fileUrl(a)} download={a.name} title="Baixar">
            <Icon name="download" size={16} />
          </a>
        </div>
      </div>
    )
  }
  return (
    <a class="att-file" href={fileUrl(a)} download={a.name}>
      <Icon name="file" size={28} />
      <span class="att-file-info">
        <b>{a.name}</b>
        <span class="muted small">{formatSize(a.size)}</span>
      </span>
      <Icon name="download" size={18} />
    </a>
  )
}

function Lightbox({ a }: { a: Attachment }) {
  useEffect(() => {
    const k = (e: KeyboardEvent) => e.key === 'Escape' && (lightbox.value = null)
    window.addEventListener('keydown', k)
    return () => window.removeEventListener('keydown', k)
  }, [])
  return (
    <div class="lightbox" onClick={() => (lightbox.value = null)}>
      <img src={fileUrl(a)} alt={a.name} onClick={e => e.stopPropagation()} />
      <div class="lightbox-bar" onClick={e => e.stopPropagation()}>
        <span>{a.name}</span>
        <span class="muted">{formatSize(a.size)}</span>
        <a class="btn small" href={fileUrl(a)} download={a.name}>
          Baixar original
        </a>
      </div>
    </div>
  )
}

interface Pending {
  key: number
  file: File
  progress: number
  att?: Attachment
  error?: string
  preview?: string
  done: Promise<void>
  abort: () => void
}
let pendingKey = 0

function Composer({ channel }: { channel: Channel }) {
  const [text, setText] = useState('')
  const [files, setFiles] = useState<Pending[]>([])
  const filesRef = useRef(files)
  filesRef.current = files
  const [sending, setSending] = useState(false)
  const area = useRef<HTMLTextAreaElement>(null)
  const canAttach = has(channel.perms, PERM.ATTACH)
  const input = useRef<HTMLInputElement>(null)

  const update = (key: number, p: Partial<Pending>) => setFiles(list => list.map(f => (f.key === key ? { ...f, ...p } : f)))

  const add = (list: File[]) => {
    if (!canAttach) return toast('Sem permissão para enviar arquivos neste canal.', 'error')
    const items = list.slice(0, 10).map(file => {
      const key = ++pendingKey
      const up = upload(channel.id, file, progress => update(key, { progress }))
      const done = up.promise
        .then(async att => {
          if (att.kind === 'video') {
            const poster = await videoPoster(file)
            if (poster) await uploadThumb(att.id, poster).catch(() => {})
            att = { ...att, thumb: !!poster }
          }
          update(key, { att, progress: 1 })
        })
        .catch(e => update(key, { error: e.message }))
      return { key, file, progress: 0, done, abort: up.abort, preview: file.type.startsWith('image/') ? URL.createObjectURL(file) : undefined }
    })
    setFiles(f => [...f, ...items])
  }
  addToComposer = add
  useEffect(
    () => () => {
      addToComposer = null
    },
    [],
  )

  const resize = () => {
    const el = area.current
    if (!el) return
    el.style.height = 'auto'
    el.style.height = `${Math.min(el.scrollHeight, 240)}px`
  }

  const send = async () => {
    if (sending) return
    const content = text.trim()
    if (!content && files.length === 0) return
    setSending(true)
    // só o que está na tela agora vai nesta mensagem; o que for anexado durante o envio fica
    const batch = new Set(files.map(f => f.key))
    try {
      await Promise.all(files.map(f => f.done))
      // espera a tela atualizar com o resultado dos envios e lê o estado mais recente
      await new Promise(r => setTimeout(r, 20))
      const mine = filesRef.current.filter(f => batch.has(f.key))
      const ids = mine.filter(f => f.att).map(f => f.att!.id)
      const failed = mine.filter(f => f.error).length
      if (failed && !confirm(`${failed} arquivo(s) não foram enviados. Mandar a mensagem sem eles?`)) return
      if (!content && ids.length === 0) return
      await api.send(channel.id, content, ids)
      mine.forEach(f => f.preview && URL.revokeObjectURL(f.preview))
      setText(t => (t.trim() === content ? '' : t))
      setFiles(list => list.filter(f => !batch.has(f.key)))
      setTimeout(resize, 0)
    } catch (e: any) {
      toast(e.message, 'error')
    } finally {
      setSending(false)
      area.current?.focus()
    }
  }

  return (
    <div class="composer">
      {files.length > 0 && (
        <div class="pending-files">
          {files.map(f => (
            <div key={f.key} class={`pending${f.error ? ' failed' : ''}`} title={f.error ?? f.file.name}>
              {f.preview ? <img src={f.preview} alt="" /> : <Icon name="file" size={28} />}
              <span class="pending-name">{f.file.name}</span>
              <span class="pending-size muted small">{f.error ? f.error : f.att ? formatSize(f.file.size) : `${Math.round(f.progress * 100)}%`}</span>
              {!f.att && !f.error && <span class="bar" style={{ width: `${f.progress * 100}%` }} />}
              <button
                class="icon-btn remove"
                title="Tirar"
                onClick={() => {
                  f.abort()
                  setFiles(list => list.filter(x => x.key !== f.key))
                }}
              >
                <Icon name="x" size={14} />
              </button>
            </div>
          ))}
        </div>
      )}
      <div class="composer-row">
        {canAttach && (
          <>
            <button class="icon-btn" title="Enviar imagem, vídeo ou arquivo" onClick={() => input.current?.click()}>
              <Icon name="plus" />
            </button>
            <input
              ref={input}
              type="file"
              multiple
              hidden
              onChange={e => {
                const el = e.target as HTMLInputElement
                if (el.files?.length) add([...el.files])
                el.value = ''
              }}
            />
          </>
        )}
        <textarea
          ref={area}
          rows={1}
          value={text}
          placeholder={`Mensagem em #${channel.name}`}
          maxLength={4000}
          onInput={e => {
            setText((e.target as HTMLTextAreaElement).value)
            resize()
          }}
          onKeyDown={e => {
            if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) {
              e.preventDefault()
              void send()
            }
          }}
          onPaste={e => {
            const list = [...(e.clipboardData?.files ?? [])]
            if (list.length) {
              e.preventDefault()
              add(list.map((f, i) => (f.name && f.name !== 'image.png' ? f : new File([f], `colado-${Date.now()}-${i}.${f.type.split('/')[1] || 'png'}`, { type: f.type }))))
            }
          }}
        />
        <button class="btn primary send" disabled={sending || (!text.trim() && files.length === 0)} onClick={send}>
          {sending ? <Spinner /> : 'Enviar'}
        </button>
      </div>
    </div>
  )
}
