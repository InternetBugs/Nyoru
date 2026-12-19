import { useEffect, useRef, useState } from 'react'
import { Terminal } from '@xterm/xterm'
import { FitAddon } from '@xterm/addon-fit'
import { Pause, Play, Rewind } from 'lucide-react'
import { Dialog, IconButton, Spin } from './ui'
import { describe, type RecordingFrame, type RecordingMeta, type RecordingPage, type Rpc, type Text } from './api'
import '@xterm/xterm/css/xterm.css'

/** 会话录像回放（Q41/Q12）：只读 xterm 播放器。录像只含输出帧，输入
 * 从不落盘；分页拉流，播完当前批再取下一批，结束自动停。 */
const SPEEDS = [1, 2, 4] as const
const decode = (b64: string) => Uint8Array.from(atob(b64), c => c.charCodeAt(0))
const clock = (ms: number) => {
  const s = Math.floor(ms / 1000)
  return `${String(Math.floor(s / 60)).padStart(2, '0')}:${String(s % 60).padStart(2, '0')}`
}

type Props = { sessionId: string; call: Rpc; t: Text; close: () => void }

export function Recording({ sessionId, call, t, close }: Props) {
  const host = useRef<HTMLDivElement>(null)
  const term = useRef<Terminal | null>(null)
  const frames = useRef<RecordingFrame[]>([])
  const written = useRef(0)
  const complete = useRef(false)
  const fetching = useRef(false)
  const playbackMs = useRef(0)
  const playing = useRef(true)
  const speed = useRef(1)
  const [meta, setMeta] = useState<RecordingMeta | null>(null)
  const [isPlaying, setPlaying] = useState(true)
  const [rate, setRate] = useState(1)
  const [progress, setProgress] = useState(0)
  const [duration, setDuration] = useState(0)
  const [error, setError] = useState('')

  const fetchMore = async () => {
    if (fetching.current || complete.current) return
    fetching.current = true
    try {
      const after = frames.current.at(-1)?.seq ?? 0
      const page = await call<RecordingPage>('recording_read', { session_id: sessionId, after_seq: after })
      frames.current.push(...page.frames)
      setMeta(prev => prev ?? page.meta)
      if (frames.current.length >= page.meta.frames) complete.current = true
      setDuration(frames.current.at(-1)?.t_ms ?? 0)
    } catch (e) {
      setError(describe(e, t))
      playing.current = false
      setPlaying(false)
    } finally {
      fetching.current = false
    }
  }

  // 拉到 meta 后按录像尺寸建立只读终端。
  useEffect(() => {
    if (!meta || !term.current) return
    term.current.resize(meta.cols, meta.rows)
    const fit = new FitAddon()
    term.current.loadAddon(fit)
    fit.fit()
  }, [meta])

  useEffect(() => {
    const terminal = new Terminal({
      cols: 120, rows: 24,
      fontFamily: '"Cascadia Mono", Consolas, "Liberation Mono", monospace',
      fontSize: 14, lineHeight: 1.23, scrollback: 10_000, cursorBlink: false,
      disableStdin: true, allowProposedApi: true, logLevel: 'off',
      theme: {
        background: '#10121c', foreground: '#edf0ff', cursor: '#c1b2ff', cursorAccent: '#10121c',
        selectionBackground: '#7466af80', blue: '#91adff', green: '#85e5cb', cyan: '#8cdbe5',
        magenta: '#c1b2ff', red: '#ff91a2', yellow: '#f1cf87', brightBlack: '#9096b1',
      },
    })
    terminal.open(host.current!)
    term.current = terminal
    void fetchMore()
    // 播放时钟：rAF 按 speed 推进 t_ms，写入到达时间点的帧。
    let raf = 0
    let last = performance.now()
    let sync = 0
    const step = (now: number) => {
      const dt = now - last
      last = now
      if (playing.current) {
        playbackMs.current += dt * speed.current
        const all = frames.current
        while (written.current < all.length && all[written.current].t_ms <= playbackMs.current) {
          terminal.write(decode(all[written.current].data_b64))
          written.current++
        }
        const tail = all.at(-1)?.t_ms ?? 0
        if (written.current >= all.length) {
          if (complete.current) {
            if (playbackMs.current > tail + 400) {
              playing.current = false
              setPlaying(false)
              setProgress(1)
            }
          } else {
            void fetchMore()
          }
        }
        if (now - sync > 100) {
          sync = now
          setProgress(tail ? Math.min(1, playbackMs.current / tail) : 0)
        }
      }
      raf = requestAnimationFrame(step)
    }
    raf = requestAnimationFrame(step)
    return () => {
      cancelAnimationFrame(raf)
      terminal.dispose()
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  function toggle() {
    const next = !playing.current
    playing.current = next
    setPlaying(next)
    if (next && complete.current && written.current >= frames.current.length && frames.current.length) {
      // 播完后再按播放：从头开始。
      playbackMs.current = 0
      written.current = 0
      term.current?.reset()
    }
  }
  function restart() {
    playbackMs.current = 0
    written.current = 0
    term.current?.reset()
    playing.current = true
    setPlaying(true)
  }
  function cycleRate() {
    const next = SPEEDS[(SPEEDS.indexOf(rate as 1 | 2 | 4) + 1) % SPEEDS.length]
    speed.current = next
    setRate(next)
  }
  function seek(e: React.MouseEvent<HTMLDivElement>) {
    const track = e.currentTarget.getBoundingClientRect()
    const fraction = Math.min(1, Math.max(0, (e.clientX - track.left) / track.width))
    playbackMs.current = fraction * duration
    written.current = 0
    term.current?.reset()
    playing.current = true
    setPlaying(true)
    setProgress(fraction)
  }

  return <Dialog title={t('会话回放', 'Session replay')} close={close} t={t} wide>
    <div className="stack">
      <div className="replay-term" ref={host} />
      <div className="replay-bar">
        <IconButton label={isPlaying ? t('暂停', 'Pause') : t('播放', 'Play')} icon={isPlaying ? Pause : Play}
          onClick={toggle} />
        <IconButton label={t('重新开始', 'Restart')} icon={Rewind} onClick={restart} />
        <div className="replay-track" onClick={seek} role="slider" aria-label={t('进度', 'Progress')}
          aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.round(progress * 100)}>
          <span className="replay-fill" style={{ width: `${progress * 100}%` }} />
        </div>
        <button type="button" className="quiet" onClick={cycleRate}>{rate}x</button>
        <small>{clock(playbackMs.current)} / {clock(duration)}</small>
      </div>
      <p className="replay-meta">
        {meta ? <small>
          {meta.host_label} · {t('帧数', 'Frames')} {frames.current.length}/{meta.frames}
          {meta.truncated ? ' · ' + t('录像不完整', 'Recording truncated') : ''}
          {meta.ended_reason === 'private' ? ' · ' + t('因切为私密提前停录', 'Stopped early: made private') : ''}
        </small> : <Spin />}
      </p>
      {error && <p className="error" role="alert">{error}</p>}
    </div>
  </Dialog>
}
