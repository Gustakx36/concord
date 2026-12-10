import { useEffect, useRef, useState } from 'preact/hooks'
import { api, uploadAvatar } from '../api'
import { logout } from '../socket'
import { avatarUrl, me, personOf, prefs, serverVersion, setPrefs, toast } from '../state'
import { applyMicGain, applyOutput, applyVolumes, changeMic, micLevel, outputSelectable, startMicTest, stopMicTest } from '../voice'
import { Avatar, Modal, ScreenOptions, Spinner, VolumeSlider } from './Common'
import { Icon } from './Icon'
import { DesktopHelp } from './Login'

/** Nome que aparece e foto de perfil (a própria pessoa troca). */
function Profile() {
  const name = me.value?.name ?? ''
  const current = personOf(name)?.display ?? ''
  const [display, setDisplay] = useState(current)
  const [busy, setBusy] = useState(false)
  const file = useRef<HTMLInputElement>(null)
  useEffect(() => setDisplay(current), [current])
  const save = async () => {
    try {
      await api.updateMe({ display: display.trim() })
      toast('Nome salvo', 'ok')
    } catch (e: any) {
      toast(e.message, 'error')
    }
  }
  const photo = async (f: File) => {
    setBusy(true)
    try {
      await uploadAvatar(f)
      toast('Foto trocada', 'ok')
    } catch (e: any) {
      toast(e.message, 'error')
    } finally {
      setBusy(false)
    }
  }
  return (
    <section class="settings-section">
      <h3>Perfil</h3>
      <div class="profile-edit">
        <button class="avatar-edit" title="Trocar a foto" onClick={() => file.current?.click()} disabled={busy}>
          <Avatar name={name} size={76} />
          <span class="avatar-edit-hover">{busy ? <Spinner /> : <Icon name="camera" size={22} />}</span>
        </button>
        <input
          ref={file}
          type="file"
          accept="image/png,image/jpeg,image/gif,image/webp"
          hidden
          onChange={e => {
            const el = e.target as HTMLInputElement
            if (el.files?.[0]) void photo(el.files[0])
            el.value = ''
          }}
        />
        <div class="profile-fields">
          <form
            class="row"
            onSubmit={e => {
              e.preventDefault()
              void save()
            }}
          >
            <input style={{ flex: 1 }} value={display} maxLength={32} placeholder={name} onInput={e => setDisplay((e.target as HTMLInputElement).value)} />
            <button class="btn primary" disabled={display.trim() === current}>
              Salvar
            </button>
          </form>
          <div class="row">
            <span class="muted small">Login: {name}</span>
            <span class="spacer" />
            {avatarUrl(name) && (
              <button class="btn small danger" onClick={() => api.removeAvatar().catch(e => toast(e.message, 'error'))}>
                Tirar a foto
              </button>
            )}
          </div>
        </div>
      </div>
    </section>
  )
}

export function Settings({ onClose }: { onClose: () => void }) {
  const [devices, setDevices] = useState<MediaDeviceInfo[]>([])
  const p = prefs.value

  useEffect(() => {
    void startMicTest().then(() => navigator.mediaDevices.enumerateDevices().then(setDevices))
    const onChange = () => navigator.mediaDevices.enumerateDevices().then(setDevices)
    navigator.mediaDevices.addEventListener('devicechange', onChange)
    return () => {
      navigator.mediaDevices.removeEventListener('devicechange', onChange)
      stopMicTest()
    }
  }, [])

  const inputs = devices.filter(d => d.kind === 'audioinput')
  const outputs = devices.filter(d => d.kind === 'audiooutput')

  return (
    <Modal title="Ajustes" onClose={onClose} wide>
      <Profile />
      <section class="settings-section">
        <h3>Voz</h3>
        <label class="field">
          <span>Microfone</span>
          <select
            value={p.micId}
            onChange={e => {
              setPrefs({ micId: (e.target as HTMLSelectElement).value })
              void changeMic()
            }}
          >
            <option value="">Padrão do sistema</option>
            {inputs.map(d => (
              <option key={d.deviceId} value={d.deviceId}>
                {d.label || 'Microfone'}
              </option>
            ))}
          </select>
        </label>
        <div class="meter" title="Fale para testar">
          <span style={{ width: `${micLevel.value * 100}%` }} />
        </div>
        <VolumeSlider
          label="Volume do microfone (o que os outros ouvem de você)"
          value={p.micGain}
          onInput={v => {
            setPrefs({ micGain: v })
            applyMicGain()
          }}
        />
        {outputSelectable() && (
          <label class="field">
            <span>Saída de áudio</span>
            <select
              value={p.outId}
              onChange={e => {
                setPrefs({ outId: (e.target as HTMLSelectElement).value })
                void applyOutput()
              }}
            >
              <option value="">Padrão do sistema</option>
              {outputs
                .filter(d => d.deviceId !== 'default' && d.deviceId !== 'communications')
                .map(d => (
                  <option key={d.deviceId} value={d.deviceId}>
                    {d.label || 'Saída'}
                  </option>
                ))}
            </select>
          </label>
        )}
        <VolumeSlider
          label="Volume geral (tudo que você ouve)"
          value={p.masterGain}
          onInput={v => {
            setPrefs({ masterGain: v })
            applyVolumes()
          }}
        />
        <label class="check">
          <input type="checkbox" checked={p.sounds} onChange={e => setPrefs({ sounds: (e.target as HTMLInputElement).checked })} />
          Sons de entrada, saída e tela
        </label>
        <p class="muted small">
          O volume de cada pessoa e o do som da tela de cada pessoa ficam no clique sobre o nome dela na voz (de 0 a 200%, só para você). Cancelamento de eco e de ruído
          ficam sempre ligados.
        </p>
      </section>

      <section class="settings-section">
        <h3>Tela</h3>
        <ScreenOptions />
      </section>

      <section class="settings-section">
        <h3>App para Windows</h3>
        <DesktopHelp />
      </section>

      <section class="settings-section">
        <h3>Conta</h3>
        <p>
          Conectado como <b>{me.value?.name}</b>
          {me.value?.admin ? ' (administrador)' : ''}.
        </p>
        <button class="btn danger" onClick={() => void logout()}>
          Sair deste navegador
        </button>
        <p class="muted small">Servidor Concord {serverVersion.value}</p>
      </section>
    </Modal>
  )
}
