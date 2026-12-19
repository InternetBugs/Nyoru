import React from 'react'
import {createRoot} from 'react-dom/client'
import App from './App'
import './style.css'
createRoot(document.getElementById('root')!).render(<React.StrictMode><App/></React.StrictMode>)
// PWA offline shell (Q18): optional, skipped in the Tauri webview.
if ('serviceWorker' in navigator && location.protocol.startsWith('http'))
  navigator.serviceWorker.register('./sw.js').catch(() => {/* offline shell is best-effort */})
