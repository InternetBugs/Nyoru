import React from 'react'
// Tauri webview 全局注入标识（桌面模式下存在；浏览器模式不存在）。
declare global {
  interface Window {
    __TAURI__?: unknown
  }
}
import {createRoot} from 'react-dom/client'
import App from './App'
import './style.css'
createRoot(document.getElementById('root')!).render(<React.StrictMode><App/></React.StrictMode>)
// PWA offline shell (Q18): optional, skipped in the Tauri webview.
if ('serviceWorker' in navigator && !window.__TAURI__)
  navigator.serviceWorker.register('./sw.js').catch(() => {/* offline shell is best-effort */})
