import { useEffect, useState } from 'react'
import { Monitor, Network } from 'lucide-react'
import { describe } from './api'
import { Dialog, Spin, type Shared } from './ui'
import './pairing.css'

type Device = {
  id: string
  name: string
  system: string
  local: boolean
  admin: boolean
  online: boolean
  via?: string
  stats?: {latency_ms: number; synced?: number; error?: string}
}
type Overview = {devices: Device[]; joined: boolean; mode: string}

export function Pairing({call, close, t}: Shared) {
  const [info, setInfo] = useState<Overview>()
  const [error, setError] = useState('')
  useEffect(() => {
    let stopped = false
    let timer: ReturnType<typeof setTimeout>
    async function load() {
      try {
        const result = await call<Overview>('device_status')
        if (!stopped) { setInfo(result); setError('') }
      } catch (cause) {
        if (!stopped) { setInfo(undefined); setError(describe(cause, t)) }
      }
      if (!stopped) timer = setTimeout(load, 4000)
    }
    void load()
    return () => { stopped = true; clearTimeout(timer) }
  }, [call, t])

  function route(d: Device) {
    if (!d.online) return t('离线', 'Offline')
    if (d.local) return info?.mode === 'paused' ? t('暂停同步', 'Sync paused') : t('当前设备', 'This device')
    if (d.via) {
      const name = info?.devices.find(peer => peer.id === d.via)?.name
      return t('经 ' + name + ' 中转', 'Via ' + name)
    }
    return t('直连', 'Direct')
  }
  return <Dialog title={t('设备', 'Devices')} close={close} t={t}>
    <div className="circle-overview">
      {error && <p role="alert">{error}</p>}
      {!info && !error && <Spin/>}
      {info?.devices.map(d => <section key={d.id}>
        {d.local ? <Monitor size={21}/> : <Network size={21}/>}
        <div>
          <strong>{d.name}</strong>
          <small>{d.system}{d.admin && t(' · 管理员', ' · Admin')}</small>
        </div>
        <div className="circle-path">
          <strong>{route(d)}</strong>
          {d.online && d.stats && <small>{d.stats.error ? t('同步异常', 'Sync error') : d.stats.latency_ms + ' ms'}</small>}
        </div>
      </section>)}
      <p>{t('在桌面端打开「设备」即可添加设备、核对安全码和管理权限。', 'Open Devices on the desktop to add a device, verify a safety code or manage permissions.')}</p>
    </div>
  </Dialog>
}
