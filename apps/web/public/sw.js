// Nyoru offline shell (roadmap Q18). Caches the app shell only — never API
// traffic under /v1/ — and tells open pages when a navigation fails offline.
const CACHE = 'nyoru-shell-v1'

self.addEventListener('install', e => {
  e.waitUntil(caches.open(CACHE).then(c => c.add('./')))
})

self.addEventListener('activate', e => {
  e.waitUntil(
    caches.keys()
      .then(keys => Promise.all(keys.filter(k => k !== CACHE).map(k => caches.delete(k))))
      .then(() => self.clients.claim())
  )
})

async function offline(request, navigate) {
  const cached = await caches.match(request, { ignoreSearch: true })
  if (cached) return cached
  if (navigate) {
    const shell = await caches.match('./')
    if (shell) {
      self.clients.matchAll().then(all => all.forEach(c => c.postMessage({ type: 'nyoru-offline' })))
      return shell
    }
  }
  throw new Error('offline')
}

self.addEventListener('fetch', e => {
  const request = e.request
  if (request.method !== 'GET' || new URL(request.url).origin !== self.location.origin) return
  const path = new URL(request.url).pathname
  if (path.startsWith('/v1/') || ['/status', '/status.js', '/status.json'].includes(path)) return
  const navigate = request.mode === 'navigate'
  e.respondWith(
    fetch(request).then(fresh => {
      if (fresh.ok && fresh.type === 'basic') {
        const copy = fresh.clone()
        caches.open(CACHE).then(c => c.put(request, copy))
      }
      return fresh
    }).catch(() => offline(request, navigate))
  )
})
