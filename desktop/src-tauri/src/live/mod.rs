//! Live wallpapers. GIFs, videos and web pages play in a dedicated webview that is
//! pinned to the desktop, so they share one hardware-accelerated renderer.

#[cfg(target_os = "windows")]
mod windows;

use crate::{lively, media};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use tokio::sync::oneshot;

pub const WINDOW: &str = "live-wallpaper";
const LOAD_TIMEOUT: Duration = Duration::from_secs(20);
static TRANSITION_ENABLED: AtomicBool = AtomicBool::new(false);
static TRANSITION_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(750);
static TRANSITION_STYLE: Mutex<crate::static_transition::TransitionStyle> =
    Mutex::new(crate::static_transition::TransitionStyle::None);
static TRANSITION_DIRECTION: Mutex<crate::static_transition::TransitionDirection> =
    Mutex::new(crate::static_transition::TransitionDirection::Rtl);
/// How often to try again to bring back the wallpaper after login, about ten minutes in all.
const RESTORE_ATTEMPTS: u32 = 24;

/// A monitor's area as fractions of the live wallpaper window.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Screen {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Image,
    Video,
    Web,
}

#[derive(Clone, Debug, Serialize)]
pub struct Playing {
    id: u64,
    /// What the user picked: a catalog URL, a local path or `lively:<id>`.
    source: String,
    /// The file on disk that is playing, or the folder of a web wallpaper.
    path: String,
    /// Address of the page, for web wallpapers.
    page: Option<String>,
    kind: Kind,
    screens: Vec<Screen>,
}

#[derive(Default)]
pub struct LiveState {
    playing: Mutex<Option<Playing>>,
    loading: Mutex<Option<(u64, oneshot::Sender<Result<(), String>>)>>,
    next_id: AtomicU64,
    watching: AtomicBool,
    #[cfg(target_os = "windows")]
    following: Mutex<bool>,
    pub paused: AtomicBool,
    /// Set while `transition_to_static` animates a still image over the old wallpaper.
    transition_done: Mutex<Option<(u64, oneshot::Sender<()>)>>,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    source: String,
}

fn screens() -> Vec<Screen> {
    #[cfg(target_os = "windows")]
    let found = windows::screens();
    #[cfg(not(target_os = "windows"))]
    let found = Vec::new();
    if found.is_empty() {
        return vec![Screen { x: 0.0, y: 0.0, width: 1.0, height: 1.0 }];
    }
    found
}

#[cfg(not(target_os = "linux"))]
async fn on_main<T: Send + 'static>(
    app: &AppHandle,
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    let (tx, rx) = oneshot::channel();
    app.run_on_main_thread(move || {
        let _ = tx.send(f());
    })
    .map_err(|e| e.to_string())?;
    rx.await.map_err(|_| "The app is shutting down".to_string())
}

#[cfg(target_os = "windows")]
fn handle(window: &WebviewWindow) -> Result<isize, String> {
    window.hwnd().map(|h| h.0 as isize).map_err(|e| e.to_string())
}

async fn attach(app: &AppHandle, window: &WebviewWindow) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        let hwnd = handle(window)?;
        on_main(app, move || windows::attach(hwnd)).await?
    }
    #[cfg(target_os = "macos")]
    {
        let window = window.clone();
        on_main(app, move || {
            use cocoa::base::id;
            use objc::{msg_send, sel, sel_impl};
            let ns_window = window.ns_window().map_err(|e| e.to_string())? as id;
            // kCGDesktopWindowLevel: above the wallpaper, below the icons.
            let level: i64 = -2_147_483_623;
            // CanJoinAllSpaces | Stationary | IgnoresCycle
            let behavior: u64 = 1 | 1 << 4 | 1 << 6;
            unsafe {
                let _: () = msg_send![ns_window, setLevel: level];
                let _: () = msg_send![ns_window, setCollectionBehavior: behavior];
            }
            window.show().map_err(|e| e.to_string())
        })
        .await?
    }
    #[cfg(target_os = "linux")]
    {
        let _ = app;
        window.show().map_err(|e| e.to_string())
    }
}

fn usable_window(app: &AppHandle) -> Option<WebviewWindow> {
    let window = app.get_webview_window(WINDOW)?;
    #[cfg(target_os = "windows")]
    if !handle(&window).is_ok_and(windows::is_alive) {
        return None;
    }
    Some(window)
}

async fn close_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(WINDOW) {
        let _ = window.destroy();
        // The label can only be reused once the old window is gone.
        for _ in 0..100 {
            if app.get_webview_window(WINDOW).is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    #[cfg(target_os = "windows")]
    windows::repaint_desktop();
}

async fn open_window(app: &AppHandle) -> Result<(), String> {
    close_window(app).await;
    let builder = WebviewWindowBuilder::new(app, WINDOW, WebviewUrl::App("index.html".into()))
        .title("CozyPixels Live Wallpaper")
        .decorations(false)
        .shadow(false)
        .skip_taskbar(true)
        .focused(false)
        .visible(false);
    #[cfg(not(target_os = "windows"))]
    let builder = builder.always_on_bottom(true).fullscreen(true);

    let window = builder.build().map_err(|e| e.to_string())?;
    attach(app, &window).await
}

/// Plays `source` on the desktop and resolves once its first frame is ready.
/// The caller must hold the wallpaper lock.
pub async fn play(app: &AppHandle, source: &str) -> Result<(), String> {
    let (path, page, kind) = if lively::is_lively(source) {
        lively::install(app, source).await?;
        (lively::root_of(app, source)?, Some(lively::page_url(app, source)?), Kind::Web)
    } else {
        let path = media::ensure_local(app, source).await?;
        app.asset_protocol_scope().allow_file(&path).map_err(|e| e.to_string())?;
        let kind = if media::extension(source) == "gif" { Kind::Image } else { Kind::Video };
        (path, None, kind)
    };

    let state = app.state::<LiveState>();
    let playing = Playing {
        id: state.next_id.fetch_add(1, Ordering::SeqCst) + 1,
        source: source.to_string(),
        path: path.to_string_lossy().into_owned(),
        page,
        kind,
        screens: screens(),
    };
    let (tx, rx) = oneshot::channel();
    let previous = {
        let mut playing_guard = state.playing.lock().unwrap();
        let prev = playing_guard.replace(playing.clone());
        *state.loading.lock().unwrap() = Some((playing.id, tx));
        prev
    };

    let shown = if usable_window(app).is_some() {
        app.emit_to(WINDOW, "live-wallpaper", &playing).map_err(|e| e.to_string())
    } else {
        open_window(app).await
    };
    let result = match shown {
        Ok(()) => match tokio::time::timeout(LOAD_TIMEOUT, rx).await {
            Ok(Ok(loaded)) => loaded,
            _ => Err("The live wallpaper took too long to load".into()),
        },
        Err(e) => Err(e),
    };
    if let Err(e) = result {
        match previous {
            // Keep what was already on the desktop.
            Some(previous) if usable_window(app).is_some() => {
                let _ = app.emit_to(WINDOW, "live-wallpaper", &previous);
                *state.playing.lock().unwrap() = Some(previous);
            }
            // Still remembered, so a wallpaper that isn't ready at login gets another chance.
            _ => clear(app).await,
        }
        return Err(e);
    }

    // A new wallpaper starts out playing; `watch` pauses it again if it is covered.
    state.paused.store(false, Ordering::SeqCst);
    save(app, Some(source));
    let _ = app.emit("live-wallpaper-status", Some(source));
    watch(app);
    Ok(())
}

/// Returns whether animated wallpaper transitions are currently enabled in Settings.
pub fn transition_enabled() -> bool {
    TRANSITION_ENABLED.load(Ordering::Relaxed)
}

/// Returns the active transition configuration synced from Settings.
pub fn transition_config() -> crate::static_transition::TransitionConfig {
    let enabled = TRANSITION_ENABLED.load(Ordering::Relaxed);
    let style = *TRANSITION_STYLE.lock().unwrap();
    let direction = *TRANSITION_DIRECTION.lock().unwrap();
    crate::static_transition::TransitionConfig {
        style: if enabled { style } else { crate::static_transition::TransitionStyle::None },
        direction,
        duration_ms: TRANSITION_MS.load(Ordering::Relaxed),
    }
}

/// Returns whether a live wallpaper window is currently active and usable.
pub fn is_active(app: &AppHandle) -> bool {
    app.state::<LiveState>().playing.lock().unwrap().is_some() && usable_window(app).is_some()
}

/// Syncs transition settings from the UI so both live and native static transitions match.
#[tauri::command]
pub fn set_wallpaper_transition_enabled(
    enabled: bool,
    duration_ms: u64,
    style: Option<String>,
    direction: Option<String>,
) {
    let parsed_style = crate::static_transition::TransitionStyle::parse(style.as_deref());
    let parsed_dir = crate::static_transition::TransitionDirection::parse(direction.as_deref());
    *TRANSITION_STYLE.lock().unwrap() = if enabled {
        parsed_style
    } else {
        crate::static_transition::TransitionStyle::None
    };
    *TRANSITION_DIRECTION.lock().unwrap() = parsed_dir;
    TRANSITION_ENABLED.store(enabled, Ordering::Relaxed);
    TRANSITION_MS.store(duration_ms.clamp(200, 2000), Ordering::Relaxed);
}

#[tauri::command]
pub fn live_transition_done(app: AppHandle, id: u64) {
    let state = app.state::<LiveState>();
    let mut slot = state.transition_done.lock().unwrap();
    if slot.as_ref().map(|(expected, _)| *expected) == Some(id) {
        if let Some((_, tx)) = slot.take() {
            let _ = tx.send(());
        }
    }
}

/// Animates a switch from an active live wallpaper to a static image (`new_path`), committing
/// `set_desktop` behind the opaque overlay so Explorer finishes painting before closing.
/// Returns `Ok(false)` immediately when no live window is open so static-to-static switches use
/// Windows's clean, flicker-free instant swap without spawning a temporary WebView2 window.
pub async fn transition_and_set_static(
    app: &AppHandle,
    new_path: &std::path::Path,
    cache_dir: &std::path::Path,
) -> Result<bool, String> {
    if !transition_enabled() {
        return Ok(false);
    }
    let state = app.state::<LiveState>();
    let Some(previous_live) = ({
        let playing = state.playing.lock().unwrap().clone();
        if playing.is_some() && usable_window(app).is_some() {
            playing
        } else {
            None
        }
    }) else {
        return Ok(false);
    };

    app.asset_protocol_scope().allow_file(new_path).map_err(|e| e.to_string())?;

    let incoming = Playing {
        id: state.next_id.fetch_add(1, Ordering::SeqCst) + 1,
        source: String::new(),
        path: new_path.to_string_lossy().into_owned(),
        page: None,
        kind: Kind::Image,
        screens: screens(),
    };
    let (load_tx, load_rx) = oneshot::channel();
    let (done_tx, done_rx) = oneshot::channel();
    {
        *state.playing.lock().unwrap() = Some(incoming.clone());
        *state.loading.lock().unwrap() = Some((incoming.id, load_tx));
        *state.transition_done.lock().unwrap() = Some((incoming.id, done_tx));
    }
    if app.emit_to(WINDOW, "live-wallpaper", &incoming).is_err() {
        let _ = app.emit_to(WINDOW, "live-wallpaper", &previous_live);
        *state.playing.lock().unwrap() = Some(previous_live);
        return Ok(false);
    }
    let _ = tokio::time::timeout(LOAD_TIMEOUT, load_rx).await;

    // Commit the native desktop wallpaper NOW while the overlay hides Explorer's async 4K decode/paint.
    let target_path = new_path.to_path_buf();
    let target_cache = cache_dir.to_path_buf();
    let set_task = tokio::task::spawn_blocking(move || crate::still::set_desktop(&target_path, &target_cache));
    let wait_ms = TRANSITION_MS.load(Ordering::Relaxed) + 400;
    let (_, set_res) = tokio::join!(
        tokio::time::timeout(Duration::from_millis(wait_ms), done_rx),
        set_task,
    );
    match set_res.map_err(|e| e.to_string())? {
        Ok(()) => {
            // Give DWM/Explorer a short settle window only if `set_desktop` finished right at the end.
            tokio::time::sleep(Duration::from_millis(200)).await;
            Ok(true)
        }
        Err(e) => {
            let _ = app.emit_to(WINDOW, "live-wallpaper", &previous_live);
            *state.playing.lock().unwrap() = Some(previous_live);
            Err(e)
        }
    }
}

/// Stops for good. The caller must hold the wallpaper lock.
pub async fn stop(app: &AppHandle) {
    clear(app).await;
    save(app, None);
}

async fn clear(app: &AppHandle) {
    let state = app.state::<LiveState>();
    state.loading.lock().unwrap().take();
    let was_playing = state.playing.lock().unwrap().take().is_some();
    if was_playing || app.get_webview_window(WINDOW).is_some() {
        close_window(app).await;
        let _ = app.emit("live-wallpaper-status", None::<&str>);
    }
}

#[cfg(target_os = "windows")]
#[derive(Clone, Serialize)]
struct Press {
    x: f64,
    y: f64,
    /// As in the browser: 0 is left, 2 is right.
    button: u8,
    down: bool,
}

/// Tells web wallpapers what the mouse does; the desktop icons sit on top and get the real events.
#[cfg(target_os = "windows")]
fn follow_cursor(app: &AppHandle) {
    {
        let state = app.state::<LiveState>();
        let mut following = state.following.lock().unwrap();
        if *following {
            return;
        }
        *following = true;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let mut last = None;
        let mut held = [false; 2];
        loop {
            tokio::time::sleep(Duration::from_millis(16)).await;
            let state = app.state::<LiveState>();
            {
                let mut following = state.following.lock().unwrap();
                let web = state.playing.lock().unwrap().as_ref().is_some_and(|p| p.kind == Kind::Web);
                if !web {
                    *following = false;
                    return;
                }
            }
            if state.paused.load(Ordering::SeqCst) {
                held = [false; 2];
                continue;
            }
            let now = windows::cursor();
            if now != last {
                last = now;
                let _ = app.emit_to(WINDOW, "live-cursor", now);
            }
            // Clicks count only on the empty desktop, never the ones meant for a program.
            let buttons = windows::buttons();
            for (i, button) in [0, 2].into_iter().enumerate() {
                let down = buttons[i] && (held[i] || windows::cursor_on_desktop());
                if down != held[i] {
                    held[i] = down;
                    if let Some((x, y)) = now {
                        let _ = app.emit_to(WINDOW, "live-press", Press { x, y, button, down });
                    }
                }
            }
        }
    });
}

/// Follows monitor changes, survives Explorer restarts and rests while nobody can see it.
fn watch(app: &AppHandle) {
    #[cfg(target_os = "windows")]
    follow_cursor(app);
    if app.state::<LiveState>().watching.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            // Short, so the desktop is never blank for long when you come back to it.
            tokio::time::sleep(Duration::from_millis(250)).await;
            let _guard = crate::WALLPAPER_LOCK.lock().await;
            let state = app.state::<LiveState>();
            let Some(mut playing) = state.playing.lock().unwrap().clone() else {
                state.watching.store(false, Ordering::SeqCst);
                return;
            };

            let Some(_window) = usable_window(&app) else {
                if let Err(e) = open_window(&app).await {
                    eprintln!("[CozyPixels] could not reopen the live wallpaper: {e}");
                }
                continue;
            };
            #[cfg(target_os = "windows")]
            if !handle(&_window).is_ok_and(windows::is_in_place) {
                if let Err(e) = attach(&app, &_window).await {
                    eprintln!("[CozyPixels] could not refit the live wallpaper: {e}");
                }
            }
            #[cfg(target_os = "windows")]
            {
                let covered = windows::desktop_covered();
                let should_pause = crate::power_manager::should_pause_now(covered);
                if state.paused.swap(should_pause, Ordering::SeqCst) != should_pause {
                    let _ = app.emit_to(WINDOW, "live-paused", should_pause);
                }
            }
            let now = screens();
            if now != playing.screens {
                playing.screens = now;
                *state.playing.lock().unwrap() = Some(playing.clone());
                let _ = app.emit_to(WINDOW, "live-wallpaper", &playing);
            }
        }
    });
}

fn saved_path(app: &AppHandle) -> Option<PathBuf> {
    Some(app.path().app_data_dir().ok()?.join("live-wallpaper.json"))
}

fn save(app: &AppHandle, source: Option<&str>) {
    let Some(path) = saved_path(app) else { return };
    match source {
        Some(source) => {
            let saved = Saved { source: source.to_string() };
            if let (Some(dir), Ok(json)) = (path.parent(), serde_json::to_vec(&saved)) {
                let _ = std::fs::create_dir_all(dir);
                let _ = std::fs::write(&path, json);
            }
        }
        None => {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn saved_source(app: &AppHandle) -> Option<String> {
    let json = std::fs::read(saved_path(app)?).ok()?;
    Some(serde_json::from_slice::<Saved>(&json).ok()?.source)
}

/// Brings back the live wallpaper from the previous session. Right after login the desktop,
/// the network or the drive it is on may not be ready, so this keeps trying for a while.
pub async fn restore(app: AppHandle) {
    let Some(source) = saved_source(&app) else { return };
    for attempt in 0..RESTORE_ATTEMPTS {
        // Fetched before taking the lock, so a slow download doesn't hold up other changes.
        let mut result = crate::fetch(&app, &source).await.map(|_| ());
        {
            let _guard = crate::WALLPAPER_LOCK.lock().await;
            // Something else was chosen in the meantime.
            if saved_source(&app).as_ref() != Some(&source)
                || app.state::<LiveState>().playing.lock().unwrap().is_some()
            {
                return;
            }
            if result.is_ok() {
                result = play(&app, &source).await;
            }
        }
        let Err(e) = result else { return };
        eprintln!("[CozyPixels] could not restore the live wallpaper: {e}");
        tokio::time::sleep(Duration::from_secs((2 << attempt.min(4)).min(30))).await;
    }
}

fn finish_loading(app: &AppHandle, id: u64, result: Result<(), String>) {
    let state = app.state::<LiveState>();
    let mut loading = state.loading.lock().unwrap();
    if loading.as_ref().map(|(expected, _)| *expected) == Some(id) {
        if let Some((_, tx)) = loading.take() {
            let _ = tx.send(result);
        }
    }
}

#[tauri::command]
pub fn live_playing(state: tauri::State<LiveState>) -> Option<Playing> {
    state.playing.lock().unwrap().clone()
}

#[tauri::command]
pub fn live_loaded(app: AppHandle, id: u64) {
    // The window stays hidden until now: before its first frame it is only a black rectangle.
    #[cfg(target_os = "windows")]
    if app.state::<LiveState>().playing.lock().unwrap().as_ref().is_some_and(|p| p.id == id) {
        if let Some(hwnd) = app.get_webview_window(WINDOW).and_then(|w| handle(&w).ok()) {
            windows::show(hwnd);
        }
    }
    finish_loading(&app, id, Ok(()));
}

#[tauri::command]
pub fn live_failed(app: AppHandle, id: u64, message: String) {
    finish_loading(&app, id, Err(message));
}

#[tauri::command]
pub async fn stop_live_wallpaper(app: AppHandle) {
    let _guard = crate::WALLPAPER_LOCK.lock().await;
    stop(&app).await;
}

pub fn playing_path(app: &AppHandle) -> Option<PathBuf> {
    let state = app.state::<LiveState>();
    let playing = state.playing.lock().unwrap();
    playing.as_ref().map(|p| PathBuf::from(&p.path))
}
