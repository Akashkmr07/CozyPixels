import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { livelyFor, loadImported, mergeCommunity, onSettingsChange, settingsFor } from '../lib/lively.js';
import { fileUrl, invoke, subscribe } from '../lib/tauri.js';
import { getInitialHiddenStyle, readTransitionSettings, runLayerTransition, TRANSITION_EVENT } from '../lib/wallpaperTransition.js';
import { WebWallpaper } from './WebWallpaper.jsx';

const percent = (n) => `${n * 100}%`;

/** Turns positions on the whole desktop into positions on one screen. */
const cursorOn = (screen) => (move) =>
  subscribe('live-cursor', (at) => {
    if (!at) return;
    const x = (at[0] - screen.x) / screen.width;
    const y = (at[1] - screen.y) / screen.height;
    if (x >= 0 && x <= 1 && y >= 0 && y <= 1) move({ x, y });
  });

/** The same for the mouse buttons. A release is passed on wherever it happens. */
const pressOn = (screen) => (press) =>
  subscribe('live-press', ({ x, y, button, down }) => {
    const at = { x: (x - screen.x) / screen.width, y: (y - screen.y) / screen.height };
    if (!down || (at.x >= 0 && at.x <= 1 && at.y >= 0 && at.y <= 1)) press({ ...at, button, down });
  });

function WebLayer({ playing, screen, style, paused, onReady }) {
  const [settings, setSettings] = useState(() => settingsFor(playing.source));
  useEffect(() => {
    const read = () => setSettings(settingsFor(playing.source));
    // This window doesn't know about imported and newly added wallpapers until it asks.
    if (!livelyFor(playing.source)) {
      loadImported().then(read).catch(console.error);
      invoke('community_updates', { refresh: false }).then((extra) => extra && mergeCommunity(extra)).then(read).catch(console.error);
    }
    return onSettingsChange(read);
  }, [playing.source]);
  const { x, y, width, height } = screen;
  const cursor = useMemo(() => cursorOn({ x, y, width, height }), [x, y, width, height]);
  const press = useMemo(() => pressOn({ x, y, width, height }), [x, y, width, height]);
  return <WebWallpaper page={playing.page} settings={settings} paused={paused} cursor={cursor} press={press} style={style} onReady={onReady} />;
}

function VideoLayer({ paused, ...props }) {
  const video = useRef(null);
  useEffect(() => {
    if (paused) video.current.pause();
    else video.current.play().catch(() => {});
  }, [paused]);
  return <video ref={video} loop muted playsInline {...props} />;
}

/**
 * Decodes static images off the main thread (`decoding="async"` + `decode()`) and waits for two
 * compositor frames before signalling ready so WebView2 never flashes black on ShowWindow or
 * stutters on frame 0 of a transition.
 */
function ImageLayer({ src, style, hidden, onReady, onError }) {
  const readyRef = useRef(onReady);
  readyRef.current = onReady;
  const imgRef = useRef(null);
  const doneRef = useRef(false);
  const cancelledRef = useRef(false);
  const rafRef = useRef(0);

  const scheduleReady = () => {
    if (cancelledRef.current || doneRef.current) return;
    rafRef.current = requestAnimationFrame(() => {
      if (cancelledRef.current || doneRef.current) return;
      rafRef.current = requestAnimationFrame(() => {
        if (cancelledRef.current || doneRef.current) return;
        doneRef.current = true;
        readyRef.current?.();
      });
    });
  };

  const handleLoad = () => {
    const el = imgRef.current;
    if (!el || cancelledRef.current || doneRef.current) return;
    if (typeof el.decode === 'function') {
      el.decode()
        .catch(() => {})
        .finally(() => {
          scheduleReady();
        });
    } else {
      scheduleReady();
    }
  };

  useEffect(() => {
    doneRef.current = false;
    cancelledRef.current = false;
    const el = imgRef.current;
    if (el?.complete && el.naturalWidth > 0) handleLoad();
    return () => {
      cancelledRef.current = true;
      if (rafRef.current) cancelAnimationFrame(rafRef.current);
      rafRef.current = 0;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [src]);

  return (
    <img
      ref={imgRef}
      src={src}
      style={{ ...style, backfaceVisibility: 'hidden' }}
      alt=""
      decoding="async"
      hidden={hidden}
      onLoad={handleLoad}
      onError={onError}
    />
  );
}

/**
 * Owns the DOM styles for a wallpaper layer imperatively in `useLayoutEffect` so React re-renders
 * during an active transition never overwrite `clipPath`, `opacity`, or `transform`.
 */
function TransitionLayer({ entering, isPrevious, transitionSettings, registerNode, children }) {
  const nodeRef = useRef(null);

  useLayoutEffect(() => {
    const el = nodeRef.current;
    if (!el || !entering) return;
    el.style.willChange = 'clip-path, opacity, transform';
    const hidden = getInitialHiddenStyle(transitionSettings.style, transitionSettings.direction);
    if (hidden) {
      el.style.opacity = hidden.opacity;
      el.style.clipPath = hidden.clipPath;
      el.style.transform = hidden.transform;
    }
    // Only apply the initial hidden state on mount; `runLayerTransition` owns updates afterwards.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  return (
    <div
      ref={(node) => {
        nodeRef.current = node;
        registerNode(node);
      }}
      className="player__layer"
      style={isPrevious ? { transform: 'translate3d(0, 0, 0)' } : undefined}
    >
      {children}
    </div>
  );
}

function Layer({ playing, paused, onReady, onError }) {
  const src = playing.kind === 'web' ? undefined : fileUrl(playing.path);
  return playing.screens.map((screen, i) => {
    const style = {
      left: percent(screen.x),
      top: percent(screen.y),
      width: percent(screen.width),
      height: percent(screen.height),
    };
    // Every monitor shows the same file, so the first one speaks for all of them.
    const events = i === 0 ? { onError } : {};
    if (playing.kind === 'web') {
      return <WebLayer key={i} playing={playing} screen={screen} style={style} paused={paused} onReady={i === 0 ? onReady : undefined} />;
    }
    return playing.kind === 'video' ? (
      <VideoLayer key={i} src={src} style={style} paused={paused} {...events} onPlaying={i === 0 ? onReady : undefined} />
    ) : (
      <ImageLayer key={i} src={src} style={style} hidden={paused} {...events} onReady={i === 0 ? onReady : undefined} />
    );
  });
}

/** Fills the desktop window, drawing the wallpaper once per monitor. */
export function LivePlayer() {
  const [{ current, previous }, setLayers] = useState({ current: null, previous: null });
  const [paused, setPaused] = useState(false);
  const transitionRef = useRef(readTransitionSettings());
  const layerEls = useRef(new Map());
  const cancelTransition = useRef(() => {});
  const transitionedId = useRef(null);

  useEffect(() => subscribe('live-paused', setPaused), []);

  useEffect(() => {
    const off = subscribe(TRANSITION_EVENT, (next) => {
      if (next) transitionRef.current = next;
    });
    return off;
  }, []);

  const currentIdRef = useRef(null);
  currentIdRef.current = current?.id ?? null;

  useEffect(() => {
    document.documentElement.classList.add('is-player');
    const show = (next) => {
      // A new layout for the same wallpaper must not restart or cancel an active transition.
      if (currentIdRef.current !== next.id) {
        cancelTransition.current();
        cancelTransition.current = () => {};
      }
      setLayers((state) => {
        // Going back to an older id means the newer file failed to load.
        if (state.current?.id !== next.id) setPaused(false);
        if (state.current?.id === next.id) {
          return { current: next, previous: state.previous };
        }
        const nextPrev = state.current && next.id > state.current.id ? state.current : null;
        return { current: next, previous: nextPrev };
      });
    };
    const unsubscribe = subscribe('live-wallpaper', show);
    invoke('live_playing')
      .then((playing) => playing && setLayers((state) => (state.current ? state : { current: playing, previous: null })))
      .catch(console.error);
    return () => {
      cancelTransition.current();
      unsubscribe();
    };
  }, []);

  if (!current) return null;
  const layers = previous && previous.id !== current.id ? [previous, current] : [current];
  const activeTransition = transitionRef.current;
  return layers.map((playing) => {
    const isPrevious = Boolean(previous && playing.id === previous.id);
    const isEntering =
      Boolean(previous) &&
      playing.id === current.id &&
      !paused &&
      activeTransition.style !== 'none' &&
      transitionedId.current !== playing.id;
    return (
      <TransitionLayer
        key={playing.id}
        entering={isEntering}
        isPrevious={isPrevious}
        transitionSettings={activeTransition}
        registerNode={(node) => {
          if (node) layerEls.current.set(playing.id, node);
          else layerEls.current.delete(playing.id);
        }}
      >
        <Layer
          playing={playing}
          paused={paused}
          onReady={() => {
            if (playing.id !== current.id) return;
            invoke('live_loaded', { id: playing.id }).catch(console.error);
            if (!previous || paused || transitionedId.current === playing.id) {
              if (!previous || paused) {
                setLayers((s) => (s.current?.id === playing.id ? { current: s.current, previous: null } : s));
                invoke('live_transition_done', { id: playing.id }).catch(() => {});
              }
              return;
            }
            transitionedId.current = playing.id;
            cancelTransition.current();
            cancelTransition.current = runLayerTransition(
              layerEls.current.get(playing.id),
              transitionRef.current,
              () => {
                setLayers((s) => (s.current?.id === playing.id ? { current: s.current, previous: null } : s));
                invoke('live_transition_done', { id: playing.id }).catch(() => {});
              },
            );
          }}
          onError={() => {
            const message = playing.kind === 'video'
              ? "This video's format isn't supported. Try an H.264 MP4 or a WebM file."
              : 'This GIF could not be read';
            invoke('live_failed', { id: playing.id, message }).catch(console.error);
          }}
        />
      </TransitionLayer>
    );
  });
}
