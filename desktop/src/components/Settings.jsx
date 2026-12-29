import { useEffect, useRef, useState } from 'react';
import { motion } from 'motion/react';
import { disable, enable, isEnabled } from '@tauri-apps/plugin-autostart';
import { getVersion } from '@tauri-apps/api/app';
import { LuX } from 'react-icons/lu';
import { errorText, invoke, isTauri } from '../lib/tauri.js';
import {
  isDirectionalStyle,
  readTransitionSettings,
  runLayerTransition,
  saveTransitionSettings,
  TRANSITION_DIRECTIONS,
  TRANSITION_DURATIONS,
  TRANSITION_STYLES,
} from '../lib/wallpaperTransition.js';
import { viewTitle } from '../lib/catalog.js';
import { forgetCachedImages } from '../hooks/useCachedImage.js';
import { forgetThumbnails } from '../hooks/useThumbnail.js';
import { useFocusTrap } from '../hooks/useFocusTrap.js';
import { ROTATE_INTERVALS } from '../hooks/useAutoRotate.js';
import { warmUpScenes } from '../scenes/ThemeScene.jsx';

const THEMES = [
  { label: 'System', value: 'system' },
  { label: 'Light', value: 'light' },
  { label: 'Dark', value: 'dark' },
  { label: 'Doomsday', value: 'doomsday' },
  { label: 'Spider-Man', value: 'spiderman' },
  { label: 'Iron Man', value: 'ironman' },
  { label: 'Venom', value: 'venom' },
];

function Row({ title, hint, children }) {
  return (
    <div className="setting">
      <div className="setting__text">
        <span>{title}</span>
        {hint && <small>{hint}</small>}
      </div>
      {children}
    </div>
  );
}

function Switch({ label, checked, onChange, disabled }) {
  return (
    <button className="switch" role="switch" aria-checked={checked} aria-label={label} onClick={onChange} disabled={disabled} />
  );
}

function Segments({ label, options, value, onChange }) {
  return (
    <div className="segments" role="radiogroup" aria-label={label}>
      {options.map((o) => (
        <button key={o.value} role="radio" aria-checked={o.value === value} onClick={() => onChange(o.value)}>
          {o.label}
        </button>
      ))}
    </div>
  );
}

function ThemePicker({ value, onChange }) {
  return (
    <div className="themes" role="radiogroup" aria-label="Theme">
      {THEMES.map((t) => (
        <button key={t.value} className="theme" data-theme-id={t.value} role="radio" aria-checked={t.value === value} onClick={() => onChange(t.value)}>
          <i />
          {t.label}
        </button>
      ))}
    </div>
  );
}

const POWER_PROFILES = [
  { label: 'High', value: 'high_performance' },
  { label: 'Balanced', value: 'balanced' },
  { label: 'Saver', value: 'power_saver' },
];

const POWER_HINTS = {
  high_performance: 'Pauses only when every screen is covered',
  balanced: 'Pauses when covered or on low battery (≤ 20%)',
  power_saver: 'Pauses when covered or running on battery',
};

const megabytes = (bytes) => `${Math.round(bytes / 1e6).toLocaleString()} MB`;

export function Settings({ theme, setTheme, animations, setAnimations, rotate, rotateViews, downloadFolder, onPickDownloadFolder, onClearDownloadFolder, offline, onCheckUpdates, notify, onClose }) {
  const ref = useFocusTrap(onClose);
  const [autostart, setAutostart] = useState(null);
  const [version, setVersion] = useState('');
  const [cacheBytes, setCacheBytes] = useState(null);
  const [power, setPower] = useState({ profile: 'balanced', on_battery: false, battery_percent: null });
  const [transition, setTransition] = useState(() => readTransitionSettings());
  const previewLayer = useRef(null);
  const cancelPreview = useRef(() => {});

  const replayPreview = (settings) => {
    if (settings.style === 'none' || !previewLayer.current) return;
    cancelPreview.current();
    cancelPreview.current = runLayerTransition(previewLayer.current, settings);
  };

  useEffect(() => {
    if (transition.style !== 'none') replayPreview(transition);
    return () => cancelPreview.current();
  }, [transition]);

  const updateTransition = (patch) => {
    const saved = saveTransitionSettings({ ...transition, ...patch });
    if (
      saved.style === transition.style &&
      saved.duration === transition.duration &&
      saved.direction === transition.direction
    ) {
      replayPreview(saved);
    } else {
      setTransition(saved);
    }
  };

  useEffect(() => {
    if (!isTauri()) return;
    isEnabled().then(setAutostart).catch(console.error);
    getVersion().then(setVersion).catch(console.error);
    invoke('get_power_profile').then((status) => status && setPower(status)).catch(() => {});
  }, []);

  const changePower = async (profile) => {
    try {
      const next = await invoke('set_power_profile', { profile });
      if (next) setPower(next);
    } catch (err) {
      notify(errorText(err), 'error');
    }
  };

  useEffect(() => (animations ? warmUpScenes() : undefined), [animations]);

  const synced = offline.progress?.done;
  useEffect(() => {
    invoke('cache_size').then(setCacheBytes).catch(() => {});
  }, [synced]);

  const toggleAutostart = async () => {
    try {
      await (autostart ? disable() : enable());
      setAutostart(await isEnabled());
    } catch (err) {
      notify(errorText(err), 'error');
    }
  };

  const clearCache = async () => {
    try {
      offline.setEnabled(false);
      await invoke('clear_cache');
      forgetCachedImages();
      forgetThumbnails();
      setCacheBytes(await invoke('cache_size'));
      notify('Saved files removed');
    } catch (err) {
      notify(errorText(err), 'error');
    }
  };

  const { progress } = offline;
  const syncing = offline.enabled && progress && progress.done < progress.total;
  let offlineHint = 'Downloads the whole collection, about 700 MB';
  if (syncing) offlineHint = `Downloading ${progress.done.toLocaleString()} of ${progress.total.toLocaleString()}`;
  else if (offline.enabled && progress?.failed) offlineHint = `${progress.failed} wallpapers couldn't be downloaded`;
  else if (offline.enabled && progress) offlineHint = 'Everything is available offline';

  return (
    <motion.div
      className="scrim"
      initial={{ opacity: 0 }}
      animate={{ opacity: 1 }}
      exit={{ opacity: 0 }}
      transition={{ duration: 0.2 }}
      onClick={onClose}
    >
      <motion.div
        ref={ref}
        className="sheet"
        role="dialog"
        aria-modal="true"
        aria-label="Settings"
        initial={{ x: 40 }}
        animate={{ x: 0 }}
        exit={{ x: 40 }}
        transition={{ duration: 0.25, ease: [0.2, 0, 0, 1] }}
        onClick={(e) => e.stopPropagation()}
      >
        <header className="sheet__header">
          <h2>Settings</h2>
          <button className="icon-btn" onClick={onClose} aria-label="Close settings">
            <LuX size={18} />
          </button>
        </header>

        <section>
          <h3>Auto-rotate</h3>
          <Row title="Change wallpaper automatically">
            <Switch label="Change wallpaper automatically" checked={rotate.enabled} onChange={rotate.toggle} />
          </Row>
          <Row title="Every">
            <Segments label="Rotation interval" options={ROTATE_INTERVALS} value={rotate.interval} onChange={rotate.setInterval} />
          </Row>
          <Row title="From">
            <select className="select" aria-label="Rotate from" value={rotate.view} onChange={(e) => rotate.setView(e.target.value)}>
              {rotateViews.map((view) => (
                <option key={view} value={view}>
                  {viewTitle(view)}
                </option>
              ))}
            </select>
          </Row>
        </section>

        <section>
          <h3>Theme</h3>
          <ThemePicker value={theme} onChange={setTheme} />
          <Row title="Animations" hint="Theme scenes, click effects and motion">
            <Switch label="Animations" checked={animations} onChange={() => setAnimations(!animations)} />
          </Row>
        </section>

        <section>
          <h3>Performance</h3>
          <Row
            title="Live wallpaper mode"
            hint={
              power.on_battery && power.battery_percent !== null
                ? `${POWER_HINTS[power.profile]} · Battery ${power.battery_percent}%`
                : POWER_HINTS[power.profile]
            }
          >
            <Segments label="Performance profile" options={POWER_PROFILES} value={power.profile} onChange={changePower} />
          </Row>
        </section>

        <section>
          <h3>Wallpaper transitions</h3>
          <Row title="Style" hint="Applies to live and static wallpaper changes">
            <select
              className="select"
              aria-label="Wallpaper transition"
              value={transition.style}
              onChange={(e) => updateTransition({ style: e.target.value })}
            >
              {TRANSITION_STYLES.map((s) => (
                <option key={s.value} value={s.value}>
                  {s.label}
                </option>
              ))}
            </select>
          </Row>
          {isDirectionalStyle(transition.style) && (
            <Row title="Direction">
              <div className="segments segments--dir" role="radiogroup" aria-label="Transition direction">
                {TRANSITION_DIRECTIONS.map((d) => (
                  <button
                    key={d.value}
                    role="radio"
                    aria-checked={d.value === transition.direction}
                    aria-label={d.title}
                    title={d.title}
                    onClick={() => updateTransition({ direction: d.value })}
                  >
                    {d.label}
                  </button>
                ))}
              </div>
            </Row>
          )}
          {transition.style !== 'none' && (
            <>
              <Row title="Speed">
                <Segments
                  label="Transition speed"
                  options={TRANSITION_DURATIONS}
                  value={transition.duration}
                  onChange={(duration) => updateTransition({ duration })}
                />
              </Row>
              <button
                className="transition-preview"
                type="button"
                aria-label="Preview wallpaper transition"
                onClick={() => updateTransition({})}
              >
                <span className="transition-preview__old" />
                <span ref={previewLayer} className="transition-preview__new" />
                <small>Click to preview</small>
              </button>
            </>
          )}
        </section>

        <section>
          <h3>App</h3>
          <Row title="Open at login" hint="Starts in the tray and restores your live wallpaper">
            <Switch label="Open at login" checked={autostart === true} onChange={toggleAutostart} disabled={autostart === null} />
          </Row>
          <Row title="Download folder" hint={downloadFolder || 'Asks every time'}>
            {downloadFolder && (
              <button className="btn btn--small" onClick={onClearDownloadFolder}>
                Reset
              </button>
            )}
            <button className="btn btn--small" onClick={onPickDownloadFolder}>
              Choose
            </button>
          </Row>
        </section>

        <section>
          <h3>Storage</h3>
          <Row title="Keep the library offline" hint={offlineHint}>
            <Switch label="Keep the library offline" checked={offline.enabled} onChange={() => offline.setEnabled(!offline.enabled)} />
          </Row>
          {syncing && <progress className="progress" value={progress.done / progress.total} aria-label="Offline download progress" />}
          <Row title="Saved files" hint={cacheBytes === null ? 'Calculating' : megabytes(cacheBytes)}>
            <button className="btn btn--small" onClick={clearCache} disabled={!cacheBytes}>
              Clear
            </button>
          </Row>
        </section>

        <footer className="sheet__footer">
          <span>Version {version}</span>
          <button className="btn btn--small" onClick={onCheckUpdates}>
            Check for updates
          </button>
        </footer>
      </motion.div>
    </motion.div>
  );
}
