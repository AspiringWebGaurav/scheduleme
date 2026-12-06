import React from 'react';
import ReactDOM from 'react-dom/client';
import App from './App';
import './styles/index.css';

function triggerDevHardRefresh() {
  if (!import.meta.env.DEV) return;
  const win = window as unknown as { __schedulemeRefreshing?: boolean };
  if (win.__schedulemeRefreshing) return;
  win.__schedulemeRefreshing = true;

  try {
    const next = new URL(window.location.href);
    next.searchParams.set('_r', String(Date.now()));
    if ('caches' in window) {
      void caches.keys().then((keys) => Promise.all(keys.map((k) => caches.delete(k))));
    }
    window.location.replace(next.toString());
  } catch {
    window.location.reload();
  }
}

function installUiModeGuards() {
  if (import.meta.env.DEV) {
    (
      window as unknown as { __schedulemeHardRefresh?: () => void }
    ).__schedulemeHardRefresh = triggerDevHardRefresh;
  }

  const handleKey = (e: KeyboardEvent) => {
    const key = (e.key || '').toLowerCase();
    const code = e.code || '';
    const ctrlOrMeta = (e.ctrlKey || e.metaKey) && !e.altKey;

    const isReload =
      (ctrlOrMeta && (key === 'r' || code === 'KeyR' || e.keyCode === 82)) ||
      key === 'f5' ||
      code === 'F5' ||
      e.keyCode === 116 ||
      key === 'browserrefresh' ||
      key === 'refresh';

    if (import.meta.env.DEV) {
      if (isReload) {
        e.preventDefault();
        e.stopPropagation();
        triggerDevHardRefresh();
      }
      return;
    }

    // Lock production UI against browser reload, devtools, find, print, save & navigation shortcuts
    const blocked =
      isReload ||
      key === 'f12' ||
      code === 'F12' ||
      key === 'f3' ||
      key === 'f7' ||
      (ctrlOrMeta && ['p', 's', 'u', 'f', 'g', 'h', 'j'].includes(key)) ||
      (ctrlOrMeta && e.shiftKey && ['i', 'j', 'c', 'k', 'r', 'm'].includes(key)) ||
      (e.altKey && (key === 'arrowleft' || key === 'arrowright' || code === 'ArrowLeft' || code === 'ArrowRight'));

    if (blocked) {
      e.preventDefault();
      e.stopPropagation();
      e.stopImmediatePropagation();
    }
  };

  window.addEventListener('keydown', handleKey, { capture: true, passive: false });
  window.addEventListener('keyup', handleKey, { capture: true, passive: false });
  document.addEventListener('keydown', handleKey, { capture: true, passive: false });
  document.addEventListener('keyup', handleKey, { capture: true, passive: false });

  if (!import.meta.env.DEV) {
    const handleContextMenu = (e: MouseEvent) => {
      const target = e.target as HTMLElement | null;
      const editable =
        target?.tagName === 'INPUT' ||
        target?.tagName === 'TEXTAREA' ||
        target?.isContentEditable ||
        (typeof target?.closest === 'function' && Boolean(target.closest('[contenteditable="true"], .ProseMirror')));
      if (!editable) {
        e.preventDefault();
        e.stopPropagation();
        e.stopImmediatePropagation();
      }
    };

    window.addEventListener('contextmenu', handleContextMenu, { capture: true, passive: false });
    document.addEventListener('contextmenu', handleContextMenu, { capture: true, passive: false });
  }
}

installUiModeGuards();

ReactDOM.createRoot(document.getElementById('root')!).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>
);
