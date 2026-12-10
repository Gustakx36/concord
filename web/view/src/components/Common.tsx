import type { ComponentChildren } from 'preact'
import { useEffect, useState } from 'preact/hooks'
import { avatarUrl, colorOf, initials, prefs, setPrefs, shown, toasts } from '../state'
import { PICKABLE, QUALITIES } from '../types'
import { Icon } from './Icon'

/** Foto da pessoa (ou a inicial numa cor fixa). `status`: bolinha de online/offline. */
export function Avatar({ name, size = 32, speaking = false, status, ring }: { name: string; size?: number; speaking?: boolean; status?: 'on' | 'off'; ring?: string }) {
  const url = avatarUrl(name)
  return (
    <span class={`avatar${speaking ? ' speaking' : ''}${url ? ' photo' : ''}`} style={{ width: size, height: size, background: url ? 'var(--panel2)' : colorOf(name), fontSize: size * 0.42 }}>
      {url ? <img src={url} alt="" draggable={false} /> : initials(shown(name))}
      {status && <i class={`status ${status}`} style={{ '--ring': ring ?? 'var(--bg2)' } as any} />}
    </span>
  )
}

/** Relógio que anda a cada segundo enquanto `active` (tempo de jogo). */
export function useNow(active: boolean) {
  const [now, setNow] = useState(Date.now())
  useEffect(() => {
    if (!active) return
    const t = setInterval(() => setNow(Date.now()), 1000)
    return () => clearInterval(t)
  }, [active])
  return now
}

export function Modal({ title, onClose, children, wide }: { title: string; onClose: () => void; children: ComponentChildren; wide?: boolean }) {
  useEffect(() => {
    const k = (e: KeyboardEvent) => e.key === 'Escape' && onClose()
    window.addEventListener('keydown', k)
    return () => window.removeEventListener('keydown', k)
  }, [onClose])
  return (
    <div class="backdrop" onMouseDown={e => e.target === e.currentTarget && onClose()}>
      <div class={`modal${wide ? ' wide' : ''}`} role="dialog" aria-label={title}>
        <header>
          <h2>{title}</h2>
          <button class="icon-btn" onClick={onClose} title="Fechar">
            <Icon name="x" />
          </button>
        </header>
        <div class="modal-body">{children}</div>
      </div>
    </div>
  )
}

/** Volume 0–200% com o número ao lado. */
export function VolumeSlider({ label, value, onInput }: { label: string; value: number; onInput: (v: number) => void }) {
  return (
    <label class="slider">
      <span class="slider-head">
        <span>{label}</span>
        <b>{Math.round(value * 100)}%</b>
      </span>
      <input type="range" min={0} max={200} step={5} value={Math.round(value * 100)} onInput={e => onInput(Number((e.target as HTMLInputElement).value) / 100)} />
    </label>
  )
}

export function Toasts() {
  return (
    <div class="toasts" aria-live="polite">
      {toasts.value.map(t => (
        <div key={t.id} class={`toast ${t.tone}`}>
          {t.text}
        </div>
      ))}
    </div>
  )
}

export function Spinner() {
  return <span class="spinner" aria-label="carregando" />
}

/** Qualidade da tela (sempre 30 fps) e som do computador: o mesmo no popover e nos ajustes. */
export function ScreenOptions() {
  const p = prefs.value
  return (
    <>
      <div class="seg" role="radiogroup">
        {PICKABLE.map(q => (
          <button key={q} type="button" role="radio" aria-checked={p.quality === q} class={p.quality === q ? 'on' : ''} onClick={() => setPrefs({ quality: q })}>
            {QUALITIES[q].label}
          </button>
        ))}
      </div>
      <label class="check" title='No Chrome/Edge, marque "Compartilhar áudio do sistema" na janela de escolha'>
        <input type="checkbox" checked={p.screenAudio} onChange={e => setPrefs({ screenAudio: (e.target as HTMLInputElement).checked })} />
        Som do computador
      </label>
    </>
  )
}
