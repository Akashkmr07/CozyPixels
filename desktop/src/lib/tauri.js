import { invoke as tauriInvoke, convertFileSrc } from '@tauri-apps/api/core';
import { listen as tauriListen } from '@tauri-apps/api/event';

export const isTauri = () => Boolean(window.__TAURI_INTERNALS__);
export const isWindows = navigator.userAgent.includes('Windows');

export const windowLabel = () => window.__TAURI_INTERNALS__?.metadata?.currentWindow?.label;

export const invoke = (command, args) =>
  isTauri()
    ? tauriInvoke(command, args)
    : Promise.reject(new Error('This only works in the CozyPixels desktop app'));

/** Subscribes to a backend event and returns a synchronous unsubscribe function. */
export function subscribe(event, handler) {
  if (!isTauri()) return () => {};
  let active = true;
  const pending = tauriListen(event, (e) => {
    if (active) handler(e.payload);
  });
  return () => {
    active = false;
    pending.then((unlisten) => unlisten()).catch(() => {});
  };
}

/** Sends an event to all app windows (safe no-op outside Tauri or in mocked tests). */
export function broadcast(event, payload) {
  if (!isTauri()) return;
  import('@tauri-apps/api/event')
    .then((mod) => mod.emit?.(event, payload))
    .catch(() => {});
}

export const fileUrl = (path) => convertFileSrc(path);
export const errorText = (err) => String(err?.message ?? err);
