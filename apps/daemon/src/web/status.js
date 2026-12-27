const byId = id => document.getElementById(id)
const clone = id => byId(id).content.firstElementChild.cloneNode(true)
const time = seconds => new Date(seconds * 1000).toLocaleTimeString()
const rate = value => value == null ? '—' : value.toFixed(1) + ' KiB/s'

function metric(label, used, total, unit, digits) {
  const row = clone('metric')
  row.querySelector('span').textContent = label
  const percent = used == null || !total ? null : used / total * 100
  if (unit && percent != null) {
    row.querySelector('b').textContent = used.toFixed(digits) + ' / ' + total.toFixed(digits) + ' ' + unit
  }
  row.querySelector('small').textContent = percent == null ? '—' : percent.toFixed(1) + '%'
  const bar = row.querySelector('i')
  bar.style.width = Math.max(0, Math.min(100, percent ?? 0)) + '%'
  if (percent >= 85) bar.style.background = 'var(--alert)'
  else if (percent >= 70) bar.style.background = 'var(--busy)'
  return row
}

function card(host) {
  const node = clone('card')
  node.querySelector('h2').textContent = host.name
  const state = node.querySelector('.state')
  state.classList.add(host.status)
  state.textContent = { online: '在线', pending: '采样中', unavailable: '采样失败' }[host.status]
  if (host.status !== 'online') {
    node.querySelector('.network').remove()
    return node
  }
  node.querySelector('.metrics').append(
    metric('CPU', host.cpu_percent, 100),
    metric('内存', host.mem_used_mb, host.mem_total_mb, 'MiB', 0),
    metric('磁盘', host.disk_used_gb, host.disk_total_gb, 'GiB', 1)
  )
  const [rx, tx, at] = node.querySelector('.network').children
  rx.textContent = '↓ ' + rate(host.net_rx_kb)
  tx.textContent = '↑ ' + rate(host.net_tx_kb)
  at.textContent = time(host.sampled_at)
  at.dateTime = new Date(host.sampled_at * 1000).toISOString()
  return node
}

function clearStatus(message) {
  byId('grid').replaceChildren()
  byId('summary').textContent = message
  for (const id of ['updated', 'issue', 'interval']) byId(id).textContent = ''
}

async function load() {
  try {
    const response = await fetch('/status.json', { cache: 'no-store', signal: AbortSignal.timeout(10000) })
    if (response.status === 404) {
      clearStatus('状态页已关闭')
      return
    }
    if (!response.ok) throw new Error()
    const data = await response.json()
    const hosts = data.hosts
    const online = hosts.filter(host => host.status === 'online').length
    const failed = hosts.filter(host => host.status === 'unavailable').length
    byId('grid').replaceChildren(...hosts.map(card))
    byId('summary').textContent = hosts.length ? online + ' / ' + hosts.length + ' 台在线' : '暂无公开主机'
    byId('issue').textContent = failed ? failed + ' 台采样失败' : ''
    byId('interval').textContent = '每 ' + data.interval_seconds + ' 秒采样'
    byId('updated').textContent = '更新于 ' + time(data.generated_at)
  } catch {
    clearStatus('状态服务暂时不可用，正在等待重试')
  } finally {
    setTimeout(load, 15000)
  }
}

load()
