/*
 * Optimized GPU-composited wallpaper transition engine (ported from `desk`'s Unveil system).
 *
 * - Default is `none` ("Instant") to match CozyPixels' immediate wallpaper swap behavior.
 * - Supports ALL 4 directions (Right→Left, Left→Right, Top→Bottom, Bottom→Top) on directional styles.
 * - Zero `filter` re-rasterization, zero per-frame React re-renders, pre-paint hidden style to prevent
 *   1-frame flashes, and double-rAF warmup so video decoders never stutter at frame 0.
 * - Syncs enabled state + duration to Rust so normal (static) wallpaper switches also animate cleanly.
 */

import { broadcast, invoke, isTauri } from './tauri.js';

export const TRANSITION_STORAGE_KEY = 'cozy_wallpaper_transition';
export const TRANSITION_EVENT = 'wallpaper-transition-settings';

export const TRANSITION_STYLES = [
  { value: 'none', label: 'Instant', directional: false },
  { value: 'glide', label: 'Glide', directional: true },
  { value: 'radial', label: 'Radial', directional: false },
  { value: 'liquid', label: 'Liquid', directional: true },
  { value: 'fade', label: 'Fade', directional: false },
  { value: 'eclipse', label: 'Eclipse', directional: true },
];

export const TRANSITION_DIRECTIONS = [
  { value: 'rtl', label: '←', title: 'Right to left' },
  { value: 'ltr', label: '→', title: 'Left to right' },
  { value: 'ttb', label: '↓', title: 'Top to bottom' },
  { value: 'btt', label: '↑', title: 'Bottom to top' },
];

export const TRANSITION_DURATIONS = [
  { value: 400, label: 'Fast' },
  { value: 750, label: 'Normal' },
  { value: 1100, label: 'Cinematic' },
];

export const DEFAULT_TRANSITION = { style: 'none', duration: 750, direction: 'rtl' };

const VALID_STYLES = new Set(TRANSITION_STYLES.map((s) => s.value));
const VALID_DURATIONS = new Set(TRANSITION_DURATIONS.map((d) => d.value));
const VALID_DIRECTIONS = new Set(TRANSITION_DIRECTIONS.map((d) => d.value));

export const isDirectionalStyle = (style) =>
  TRANSITION_STYLES.some((s) => s.value === style && s.directional);

export function normalizeTransition(raw) {
  const style = raw && VALID_STYLES.has(raw.style) ? raw.style : DEFAULT_TRANSITION.style;
  const duration = raw && VALID_DURATIONS.has(Number(raw.duration)) ? Number(raw.duration) : DEFAULT_TRANSITION.duration;
  const direction = raw && VALID_DIRECTIONS.has(raw.direction) ? raw.direction : DEFAULT_TRANSITION.direction;
  return { style, duration, direction };
}

export function readTransitionSettings() {
  try {
    const raw = localStorage.getItem(TRANSITION_STORAGE_KEY);
    return raw ? normalizeTransition(JSON.parse(raw)) : { ...DEFAULT_TRANSITION };
  } catch {
    return { ...DEFAULT_TRANSITION };
  }
}

export function syncTransitionToBackend(settings) {
  if (!isTauri()) return;
  const clean = normalizeTransition(settings);
  invoke('set_wallpaper_transition_enabled', {
    enabled: clean.style !== 'none',
    durationMs: clean.duration,
    style: clean.style,
    direction: clean.direction,
  }).catch(() => {});
}

export function saveTransitionSettings(next) {
  const clean = normalizeTransition(next);
  try {
    localStorage.setItem(TRANSITION_STORAGE_KEY, JSON.stringify(clean));
  } catch {
    // Ignore storage quota errors cleanly.
  }
  syncTransitionToBackend(clean);
  broadcast(TRANSITION_EVENT, clean);
  return clean;
}

function easeCinematic(t) {
  const c = Math.max(0, Math.min(1, t));
  return c < 0.5 ? 4 * c * c * c : 1 - Math.pow(-2 * c + 2, 3) / 2;
}

function easeOutQuint(t) {
  const c = Math.max(0, Math.min(1, t));
  return 1 - Math.pow(1 - c, 5);
}

function insetClip(direction, hiddenPct) {
  const p = hiddenPct.toFixed(2);
  if (direction === 'ltr') return `inset(0 ${p}% 0 0)`;
  if (direction === 'ttb') return `inset(0 0 ${p}% 0)`;
  if (direction === 'btt') return `inset(${p}% 0 0 0)`;
  return `inset(0 0 0 ${p}%)`;
}

function shiftTransform(direction, remainingFrac, amountPct) {
  const d = (remainingFrac * amountPct).toFixed(2);
  if (direction === 'ltr') return `translate3d(-${d}%, 0, 0)`;
  if (direction === 'ttb') return `translate3d(0, -${d}%, 0)`;
  if (direction === 'btt') return `translate3d(0, ${d}%, 0)`;
  return `translate3d(${d}%, 0, 0)`;
}

function liquidPolygon(direction, progress) {
  const eased = easeCinematic(progress);
  const amp = Math.sin(progress * Math.PI) * 8.5;
  const steps = 8;
  const pts = [];
  const waveAt = (i) => Math.sin((i / steps) * Math.PI * 2.2 + progress * 6.5) * amp;

  if (direction === 'ltr') {
    const base = eased * 100;
    for (let i = 0; i <= steps; i++) {
      const y = (i / steps) * 100;
      const x = Math.max(-4, Math.min(104, base + waveAt(i)));
      pts.push(`${x.toFixed(1)}% ${y.toFixed(0)}%`);
    }
    pts.push('-4% 100%', '-4% 0%');
  } else if (direction === 'ttb') {
    const base = eased * 100;
    for (let i = 0; i <= steps; i++) {
      const x = (i / steps) * 100;
      const y = Math.max(-4, Math.min(104, base + waveAt(i)));
      pts.push(`${x.toFixed(0)}% ${y.toFixed(1)}%`);
    }
    pts.push('100% -4%', '0% -4%');
  } else if (direction === 'btt') {
    const base = (1 - eased) * 100;
    for (let i = 0; i <= steps; i++) {
      const x = (i / steps) * 100;
      const y = Math.max(-4, Math.min(104, base + waveAt(i)));
      pts.push(`${x.toFixed(0)}% ${y.toFixed(1)}%`);
    }
    pts.push('100% 104%', '0% 104%');
  } else {
    const base = (1 - eased) * 100;
    for (let i = 0; i <= steps; i++) {
      const y = (i / steps) * 100;
      const x = Math.max(-4, Math.min(104, base + waveAt(i)));
      pts.push(`${x.toFixed(1)}% ${y.toFixed(0)}%`);
    }
    pts.push('104% 100%', '104% 0%');
  }
  return `polygon(${pts.join(', ')})`;
}

/** Computes pure GPU-composited inline style properties (NO expensive CSS `filter` during video playback). */
export function computeTransitionStyle(styleId, rawProgress, direction = 'rtl') {
  const p = Math.max(0, Math.min(1, rawProgress));
  const eased = easeCinematic(p);
  const rem = 1 - eased;

  switch (styleId) {
    case 'fade':
      return { opacity: String(eased), clipPath: 'none', transform: 'translate3d(0, 0, 0)' };
    case 'radial': {
      const r = easeOutQuint(p) * 76;
      return { opacity: '1', clipPath: `circle(${r.toFixed(2)}% at 50% 50%)`, transform: 'translate3d(0, 0, 0)' };
    }
    case 'liquid':
      return { opacity: '1', clipPath: liquidPolygon(direction, p), transform: 'translate3d(0, 0, 0)' };
    case 'eclipse': {
      // Smooth curved arc reveal with compositor-only clip-path & gentle scale drift (zero stutter).
      const pct = rem * 100;
      const scale = (1.035 - eased * 0.035).toFixed(4);
      const shift = shiftTransform(direction, rem, 1.8);
      return {
        opacity: String(Math.min(1, 0.35 + eased * 0.65)),
        clipPath: insetClip(direction, pct),
        transform: `${shift} scale(${scale})`,
      };
    }
    case 'glide':
    default: {
      return {
        opacity: '1',
        clipPath: insetClip(direction, rem * 100),
        transform: shiftTransform(direction, rem, 2.2),
      };
    }
  }
}

/** Pre-paint hidden style applied on incoming layer mount so frame 0 NEVER flashes before animating. */
export function getInitialHiddenStyle(styleId, direction = 'rtl') {
  if (!styleId || styleId === 'none') return undefined;
  return computeTransitionStyle(styleId, 0, direction);
}

export function clearTransitionStyle(el) {
  if (!el) return;
  el.style.opacity = '';
  el.style.clipPath = '';
  el.style.transform = '';
  el.style.willChange = '';
}

function prefersReducedMotion() {
  return typeof window !== 'undefined' && window.matchMedia?.('(prefers-reduced-motion: reduce)').matches;
}

/**
 * Animates an incoming wallpaper layer directly via DOM styles on the GPU compositor.
 * Uses a double-rAF warmup so video/image textures settle at progress=0 before tick 1 starts.
 */
export function runLayerTransition(el, settings, onDone) {
  const { style, duration, direction } = normalizeTransition(settings);
  if (!el || style === 'none' || prefersReducedMotion()) {
    clearTransitionStyle(el);
    onDone?.();
    return () => {};
  }

  let rafId = 0;
  let cancelled = false;
  let start = 0;
  el.style.willChange = 'clip-path, opacity, transform';

  const apply = (frame) => {
    el.style.opacity = frame.opacity;
    el.style.clipPath = frame.clipPath;
    el.style.transform = frame.transform;
  };

  apply(computeTransitionStyle(style, 0, direction));

  const tick = (now) => {
    if (cancelled) return;
    if (!start) start = now;
    const p = Math.min(1, Math.max(0, (now - start) / duration));
    apply(computeTransitionStyle(style, p, direction));
    if (p < 1) {
      rafId = requestAnimationFrame(tick);
    } else {
      clearTransitionStyle(el);
      onDone?.();
    }
  };

  // Double-rAF guarantees the compositor has committed the first frame at p=0 before advancing.
  rafId = requestAnimationFrame(() => {
    if (!cancelled) rafId = requestAnimationFrame(tick);
  });

  return () => {
    cancelled = true;
    if (rafId) cancelAnimationFrame(rafId);
    clearTransitionStyle(el);
  };
}
