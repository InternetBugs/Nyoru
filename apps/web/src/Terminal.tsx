
import { useLayoutEffect, useRef, useState } from 'react'
import { Terminal } from '@xterm/xterm'
import { FitAddon } from '@xterm/addon-fit'
import { SearchAddon } from '@xterm/addon-search'
import { ArrowDown, ArrowUp, ClipboardPaste, History, Search, TriangleAlert, WifiOff, X } from 'lucide-react'
import type { Session, Frame, Rpc } from './api'
import '@xterm/xterm/css/xterm.css'
import './terminal.css'

type Props = {
  session: Session
  call: Rpc
  onFrame: (f: Frame) => void
  onError: (e: unknown) => void
  onRetake?: () => void
  en: boolean
  search: boolean
  onHideSearch: () => void
  focusId: number
  enabled: boolean
  /** true: pane owns the remote grid and may propose resizes; false: view-only local zoom. */
  sync: boolean
}

type Action = { op: 'input', data: string } | { op: 'resize', cols: number, rows: number }
type Preview = { text: string, generation: number }
type Notice = 'offline' | 'unknown' | 'denied' | null
const MAX_INPUT = 64 * 1024
const bytes = new TextEncoder()
const decorations = {
  matchBackground: '#534477', matchOverviewRuler: '#c1b2ff',
  activeMatchBackground: '#246756', activeMatchBorder: '#85e5cb', activeMatchColorOverviewRuler: '#85e5cb',
}

function errorCode(error: unknown) {
  return error && typeof error === 'object' && 'code' in error ? String(error.code) : ''
}

function controller(s: Session) {
  return s.status === 'live' && s.can_write && !!s.controller
}

// A single lifetime owns xterm, its read cursor, and the queue for this viewing instance.
function mountTerminal(
  host: HTMLDivElement, props: () => Props, setNotice: (n: Notice) => void,
  setPreview: (p: Preview | null) => void, setMatches: (label: string) => void,
  setMissingHistory: (missing: boolean) => void, setFollowOutput: (follow: boolean) => void,
) {
  const { session_id } = props().session
  const term = new Terminal({
    cols: 120, rows: 40,
    fontFamily: '"Cascadia Mono", Consolas, "Liberation Mono", monospace',
    fontSize: 14, lineHeight: 1.23, scrollback: 10_000, cursorBlink: true,
    cursorStyle: 'bar', cursorInactiveStyle: 'outline',
    disableStdin: true, allowProposedApi: true, logLevel: 'off',
    theme: {
      background: '#10121c', foreground: '#edf0ff', cursor: '#c1b2ff', cursorAccent: '#10121c',
      selectionBackground: '#7466af80', selectionInactiveBackground: '#7466af52',
      blue: '#91adff', green: '#85e5cb', cyan: '#8cdbe5', magenta: '#c1b2ff',
      red: '#ff91a2', yellow: '#f1cf87', brightBlack: '#9096b1',
      scrollbarSliderBackground: '#a597e533', scrollbarSliderHoverBackground: '#c1b2ff66',
    },
  })
  const fit = new FitAddon()
  const find = new SearchAddon({ highlightLimit: 500 })
  term.loadAddon(fit)
  term.loadAddon(find)
  term.open(host)
  // Defense in depth for the same OSCs discarded by nyoru-screen.
  for (const id of [8, 52]) term.parser.registerOscHandler(id, () => true)
  find.onDidChangeResults(({ resultIndex, resultCount }) => {
    setMatches(resultIndex < 0 ? String(resultCount) : (resultIndex + 1) + ' / ' + resultCount)
  })

  let disposed = false
  let after: number | undefined
  let lease: Pick<Session, 'epoch' | 'controller'> | undefined
  let frozen: number | undefined
  let generation = 0
  let browserOffline = false
  let preview: Preview | null = null
  let writing = false
  let heartbeatBusy = false
  let reading = false
  let failures = 0
  let lastReadError: string | undefined
  let readTimer: number | undefined
  let resizeTimer: number | undefined
  let proposed = ''
  let zoomHold = 0
  let queue: Action[] = []
  let highestEpoch = props().session.epoch
  let followOutput = true

  function writable() {
    return !disposed && !!lease && !browserOffline && props().enabled && !preview
  }

  function syncInput() {
    const canInput = writable()
    term.options.disableStdin = !canInput
    term.options.cursorBlink = canInput
    term.options.cursorStyle = canInput ? 'bar' : 'underline'
  }

  // Invalidate queued actions and clipboard promises together, including on a
  // same-epoch disconnect. Only a fresh observation may grant another lease.
  function invalidate() {
    generation++
    queue = []
    window.clearTimeout(resizeTimer)
    if (preview) {
      preview = null
      setPreview(null)
    }
    syncInput()
  }

  function revoke() {
    lease = undefined
    invalidate()
  }

  function offline() {
    revoke()
    if (frozen === undefined) setNotice('offline')
  }

  function disconnected() {
    browserOffline = true
    offline()
  }

  function reconnected() {
    browserOffline = false
    schedule(0)
  }

  function schedule(delay: number) {
    if (disposed || reading) return
    window.clearTimeout(readTimer)
    readTimer = window.setTimeout(observe, delay)
  }

  function failedWrite(error: unknown, epoch: number) {
    const code = errorCode(error)
    if (epoch === highestEpoch) {
      // Unclassified transport failures have no reliable receipt either.
      if (!code || ['RESULT_UNKNOWN', 'RECORDED', 'OFFLINE'].includes(code)) {
        frozen = epoch
        setNotice('unknown')
      }
      revoke()
      schedule(0)
    }
    props().onError(error)
  }

  async function drain() {
    if (writing) return
    writing = true
    try {
      // Opening a preview blocks new keystrokes, not already accepted input.
      while (!disposed && queue.length && lease && props().enabled) {
        const { epoch } = lease
        const { op, ...args } = queue.shift()!
        try {
          const result = await props().call<Session>(op, { session_id, epoch, ...args })
          if (disposed) return
          if (lease?.epoch === epoch && (result.epoch !== epoch || !controller(result) ||
            result.controller !== lease.controller)) revoke()
          schedule(0)
        } catch (error) {
          if (!disposed) failedWrite(error, epoch)
        }
      }
    } finally {
      writing = false
    }
  }

  function input(data: string) {
    if (!data || !writable()) return
    if (bytes.encode(data).length > MAX_INPUT) {
      props().onError(new Error(props().en ? 'Input exceeds 64 KiB.' : '单次输入超过 64 KiB。'))
      return
    }
    const last = queue.at(-1)
    if (last?.op === 'input' && last.data.length + data.length <= 4096) last.data += data
    else queue.push({ op: 'input', data })
    void drain()
  }
  term.onData(input)

  function layout() {
    window.clearTimeout(resizeTimer)
    if (!host.clientHeight || !host.clientWidth) return
    if (!props().sync) return
    if (!writable()) return
    resizeTimer = window.setTimeout(() => {
      if (!writable() || !lease || !host.clientHeight || !host.clientWidth) return
      if (Date.now() < zoomHold) return
      const dims = fit.proposeDimensions()
      if (!dims || !Number.isFinite(dims.cols + dims.rows)) return
      let cols = Math.min(400, Math.max(2, dims.cols))
      let rows = Math.min(200, Math.max(2, dims.rows))
      // vt100 crops existing cells when its grid shrinks. Keep occupied rows
      // and columns scrollable when taking over on a smaller display.
      const buffer = term.buffer.normal
      if (cols < term.cols || rows < term.rows) {
        if (buffer.cursorX >= cols) cols = term.cols
        if (buffer.cursorY >= rows) rows = term.rows
        for (let y = 0; y < term.rows && (cols < term.cols || rows < term.rows); y++) {
          const line = buffer.getLine(buffer.baseY + y)
          if (!line) continue
          if (y >= rows && line.translateToString(true)) rows = term.rows
          if (cols < term.cols && (line.translateToString(true, cols) || line.getCell(cols - 1)?.getWidth() === 2)) cols = term.cols
        }
      }
      const key = [lease.epoch, cols, rows].join('/')
      if (proposed === key) return
      const initial = !proposed
      proposed = key
      if (initial && term.cols === cols && term.rows === rows) return
      if (queue.at(-1)?.op === 'resize') queue.pop()
      queue.push({ op: 'resize', cols, rows })
      void drain()
    }, 120)
  }

  async function heartbeat() {
    if (!lease || heartbeatBusy || disposed) return
    const current = lease
    heartbeatBusy = true
    try {
      const result = await props().call<Session>('heartbeat', { session_id, epoch: current.epoch })
      if (!disposed && lease === current && (result.epoch !== current.epoch ||
          result.controller !== current.controller || !controller(result))) revoke()
    } catch (error) {
      if (disposed || lease !== current) return
      if (errorCode(error) === 'OFFLINE' || !errorCode(error)) offline()
      else {
        revoke()
        props().onError(error)
      }
      schedule(0)
    } finally {
      heartbeatBusy = false
    }
  }

  async function observe() {
    if (reading || disposed) return
    reading = true
    const stamp = generation
    let delay = 250
    try {
      const frame = await props().call<Frame>('observe', after === undefined ? { session_id } : { session_id, after })
      if (disposed || generation !== stamp || frame.session_id !== session_id || frame.epoch < highestEpoch) return
      if (browserOffline) {
        delay = 1200
        return
      }
      highestEpoch = frame.epoch
      if (lease && (frame.epoch !== lease.epoch || frame.controller !== lease.controller || !controller(frame))) revoke()
      const rendering = generation
      if (term.cols !== frame.cols || term.rows !== frame.rows) term.resize(frame.cols, frame.rows)
      if (frame.reset) term.reset()
      if (frame.ansi) await new Promise<void>(resolve => term.write(frame.ansi, resolve))
      if (followOutput) term.scrollToBottom()
      if (disposed) return
      after = frame.seq
      if (generation !== rendering || frame.epoch < highestEpoch) return
      failures = 0
      lastReadError = undefined
      if (frame.reset || frame.gap) setMissingHistory(frame.gap)
      if (frozen !== undefined && frame.epoch > frozen) frozen = undefined
      setNotice(frozen === undefined ? null : 'unknown')
      const current = props().session
      if (!lease && frozen === undefined && controller(frame) &&
          (frame.epoch > current.epoch || (controller(current) && current.controller === frame.controller))) {
        lease = { epoch: frame.epoch, controller: frame.controller }
        syncInput()
        layout()
      }
      props().onFrame(frame)
      delay = document.hidden ? 1200 : frame.ansi ? 85 : 250
    } catch (error) {
      if (disposed || generation !== stamp) return
      offline()
      const code = errorCode(error)
      if (['FORBIDDEN', 'UNAUTHORIZED', 'NOT_FOUND'].includes(code)) {
        after = undefined
        find.clearDecorations()
        term.reset()
        setNotice('denied')
      }
      if (code !== lastReadError) {
        lastReadError = code
        props().onError(error)
      }
      delay = Math.min(4000, 400 * 2 ** Math.min(failures++, 4))
    } finally {
      reading = false
      schedule(delay)
    }
  }

  function paste(text: string) {
    if (!writable() || !text) return
    if (text.length > MAX_INPUT || bytes.encode(text).length > MAX_INPUT) {
      props().onError(new Error(props().en ? 'Paste exceeds 64 KiB.' : '粘贴内容超过 64 KiB。'))
      return
    }
    if (/[\r\n]/.test(text)) {
      preview = { text, generation }
      syncInput()
      setPreview(preview)
    } else {
      term.paste(text)
    }
  }

  // Catch the native path before xterm's textarea handles Ctrl+V or context-menu paste.
  function nativePaste(event: ClipboardEvent) {
    event.stopPropagation()
    event.preventDefault()
    if (writable()) paste(event.clipboardData?.getData('text/plain') ?? '')
  }
  host.addEventListener('paste', nativePaste, true)
  const scroll = term.onScroll(position => {
    const bottom = term.buffer.active.baseY
    const following = position >= Math.max(0, bottom - 1)
    if (following === followOutput) return
    followOutput = following
    setFollowOutput(!following)
  })
  // Ctrl+wheel zooms this pane locally; the remote grid size never changes (Q69).
  const zoomed = (event: WheelEvent) => {
    if (!event.ctrlKey) return
    event.preventDefault()
    const size = (term.options.fontSize ?? 14) + (event.deltaY < 0 ? 1 : -1)
    if (size < 10 || size > 26) return
    term.options.fontSize = size
    zoomHold = Date.now() + 900
  }
  host.addEventListener('wheel', zoomed, { passive: false })
  term.attachCustomKeyEventHandler(event => {
    if (event.ctrlKey && event.shiftKey && event.key.toLowerCase() === 'c') {
      if (event.type !== 'keydown') return false
      event.preventDefault()
      event.stopPropagation()
      if (!event.repeat) {
        const selected = term.getSelection()
        if (selected && navigator.clipboard?.writeText) {
          navigator.clipboard.writeText(selected).catch(error => {
            if (!disposed) props().onError(error)
          })
        }
      }
      return false
    }
    if (!event.ctrlKey || !event.shiftKey || event.key.toLowerCase() !== 'v') return true
    if (event.type !== 'keydown') return false
    if (!navigator.clipboard?.readText) return false // allow the native paste event
    event.preventDefault()
    event.stopPropagation()
    if (!event.repeat && writable()) {
      const stamp = generation
      navigator.clipboard.readText().then(text => {
        if (!disposed && generation === stamp) paste(text)
      }).catch(error => {
        if (!disposed && generation === stamp) props().onError(error)
      })
    }
    return false
  })

  const observer = new ResizeObserver(layout)
  observer.observe(host)
  const heartbeatTimer = window.setInterval(heartbeat, 10_000)
  const refresh = () => schedule(0)
  window.addEventListener('offline', disconnected)
  window.addEventListener('online', reconnected)
  document.addEventListener('visibilitychange', refresh)
  schedule(0)
  return {
    term, find,
    scrollToBottom() {
      followOutput = true
      setFollowOutput(false)
      term.scrollToBottom()
    },
    update() {
      const { session, enabled } = props()
      highestEpoch = Math.max(highestEpoch, session.epoch)
      if (lease && (lease.epoch < session.epoch || (lease.epoch === session.epoch &&
        (!controller(session) || lease.controller !== session.controller)))) revoke()
      if (!enabled) invalidate()
      else {
        syncInput()
        layout()
      }
      if (!lease) schedule(0)
    },
    closePreview(item: Preview, confirm: boolean) {
      if (preview !== item || item.generation !== generation) return
      preview = null
      setPreview(null)
      syncInput()
      if (confirm && writable()) term.paste(item.text)
      layout()
    },
    dispose() {
      disposed = true
      queue = []
      observer.disconnect()
      window.clearTimeout(readTimer)
      window.clearTimeout(resizeTimer)
      window.clearInterval(heartbeatTimer)
      window.removeEventListener('offline', disconnected)
      window.removeEventListener('online', reconnected)
      document.removeEventListener('visibilitychange', refresh)
      host.removeEventListener('paste', nativePaste, true)
      host.removeEventListener('wheel', zoomed)
      scroll.dispose()
      term.dispose()
    },
  }
}

export function TerminalPane(props: Props) {
  const { session, en, search, focusId, enabled, onHideSearch } = props
  const latest = useRef(props)
  const host = useRef<HTMLDivElement>(null)
  const runtime = useRef<ReturnType<typeof mountTerminal> | null>(null)
  const searchBox = useRef<HTMLInputElement>(null)
  const dialog = useRef<HTMLDialogElement>(null)
  const [notice, setNotice] = useState<Notice>(null)
  const [missingHistory, setMissingHistory] = useState(false)
  const [preview, setPreview] = useState<Preview | null>(null)
  const [showFollow, setShowFollow] = useState(false)
  const [matches, setMatches] = useState('')
  const [query, setQuery] = useState('')
  const t = (zh: string, english: string) => en ? english : zh

  useLayoutEffect(() => { latest.current = props })
  useLayoutEffect(() => {
    const view = mountTerminal(host.current!, () => latest.current, setNotice, setPreview, setMatches, setMissingHistory, setShowFollow)
    runtime.current = view
    return () => {
      runtime.current = null
      view.dispose()
    }
  }, [session.session_id])
  useLayoutEffect(() => {
    runtime.current?.update()
  }, [session.epoch, session.controller, session.can_write, session.status, enabled])

  function findText(previous = false, incremental = false) {
    const view = runtime.current
    if (!view) return
    if (!query) {
      view.find.clearDecorations()
      view.term.clearSelection()
      setMatches('')
    } else if (previous) view.find.findPrevious(query, { decorations })
    else view.find.findNext(query, { decorations, incremental })
  }

  useLayoutEffect(() => {
    if (search) findText(false, true)
    else {
      runtime.current?.find.clearDecorations()
      if (query) runtime.current?.term.clearSelection()
    }
  }, [query, search])
  useLayoutEffect(() => {
    if (!enabled || preview) return
    if (search) {
      searchBox.current?.focus()
      searchBox.current?.select()
    } else runtime.current?.term.focus()
  }, [focusId, enabled, preview, search])
  useLayoutEffect(() => {
    const popup = dialog.current
    if (!popup || !preview) return
    popup.showModal()
    return () => popup.close()
  }, [preview])

  return <div className="term-pane" onKeyDownCapture={event => {
    if (event.key !== 'Escape' || !search || preview || event.nativeEvent.isComposing) return
    event.preventDefault()
    event.stopPropagation()
    onHideSearch()
  }}>
    <div className="term-host" ref={host} />
    {showFollow && <button type="button" className="term-follow" onClick={() => runtime.current?.scrollToBottom()}>
      <ArrowDown size={15}/>{t('回到底部','Follow output')}
    </button>}
    {search && <div className="term-find" role="search" aria-label={t('查找终端内容', 'Find in terminal')}>
      <Search size={16} aria-hidden />
      <input ref={searchBox} aria-label={t('查找', 'Find')} placeholder={t('在终端中查找', 'Find in terminal')}
        spellCheck={false} value={query} onChange={event => setQuery(event.target.value)}
        onKeyDown={event => {
          if (event.key !== 'Enter' || event.nativeEvent.isComposing) return
          event.preventDefault()
          findText(event.shiftKey)
        }} />
      <span aria-live="polite">{query && matches}</span>
      <button type="button" aria-label={t('上一处', 'Previous match')} disabled={!query} onClick={() => findText(true)}><ArrowUp size={16}/></button>
      <button type="button" aria-label={t('下一处', 'Next match')} disabled={!query} onClick={() => findText()}><ArrowDown size={16}/></button>
      <button type="button" aria-label={t('关闭查找', 'Close search')} onClick={onHideSearch}><X size={16}/></button>
    </div>}
    {notice && <div className="term-notice" role="alert">
      {notice === 'denied' ? <><TriangleAlert size={17}/>{t('无法查看此终端，请检查会话和授权。',
        'Terminal unavailable. Check the session and your access.')}</> :
        notice === 'unknown' ? <><TriangleAlert size={17}/>{t('写入结果未知，已暂停输入。请核对画面后重新接管。',
        'Write outcome unknown. Input paused. Check the terminal and retake control.')}
        {props.onRetake&&<button type="button" onClick={props.onRetake}>{t('重新接管','Retake')}</button>}</> :
        <><WifiOff size={17}/>{t('连接中断，正在恢复读取。未发送的按键已清除。',
          'Connection lost. Retrying reads. Unsent keys were discarded.')}</>}
    </div>}
    {!notice && missingHistory && <div className="term-notice term-history" role="status">
      <History size={16}/>{t('较早的终端输出已缺失。', 'Earlier terminal output is unavailable.')}
      <button type="button" aria-label={t('关闭提示', 'Dismiss')} onClick={() => setMissingHistory(false)}><X size={14}/></button>
    </div>}
    {preview && <dialog ref={dialog} className="term-preview" aria-label={t('粘贴预览', 'Paste preview')}
      onCancel={event => { event.preventDefault(); runtime.current?.closePreview(preview, false) }}>
      <div className="term-heading"><ClipboardPaste size={18}/>{t('粘贴多行文本', 'Paste multiple lines')}
        <span>{preview.text.split(/\r\n?|\n/).length}{t(' 行', ' lines')}</span>
      </div>
      <p>{t('换行可能立即执行命令。请先检查内容。', 'Line breaks can run commands immediately. Review the text first.')}</p>
      <pre tabIndex={0}>{preview.text}</pre>
      <div className="term-actions">
        <button type="button" autoFocus onClick={() => runtime.current?.closePreview(preview, false)}>{t('取消', 'Cancel')}</button>
        <button type="button" className="term-confirm" onClick={() => runtime.current?.closePreview(preview, true)}>{t('确认粘贴', 'Paste')}</button>
      </div>
    </dialog>}
  </div>
}
