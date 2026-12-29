//! Zero-flicker native Win32 transition renderer for `Static → Static` wallpaper changes.
//!
//! Unlike spawning a temporary WebView2 window (which boots asynchronously and can flash
//! white/black on `ShowWindow`), this module:
//! 1. Pre-decodes and center-crops both the current and incoming wallpapers into 32-bit BGRA
//!    buffers (`0xFFRRGGBB`) on a background thread.
//! 2. Creates a lightweight `WS_EX_LAYERED` child window attached right below `SHELLDLL_DefView`
//!    and commits frame 0 (`old`) atomically to DWM via `UpdateLayeredWindow` — impossible to
//!    flash white or black.
//! 3. Commits `still::set_desktop` in parallel behind the opaque overlay while animating at ~60 FPS.
//! 4. Holds the final frame briefly so Explorer finishes painting, then destroys the window and
//!    frees all buffers (0 MB idle RAM).

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TransitionStyle {
    None,
    Glide,
    Radial,
    Liquid,
    Fade,
    Eclipse,
}

impl TransitionStyle {
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.unwrap_or("none") {
            "glide" => Self::Glide,
            "radial" => Self::Radial,
            "liquid" => Self::Liquid,
            "fade" => Self::Fade,
            "eclipse" => Self::Eclipse,
            _ => Self::None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TransitionDirection {
    Rtl,
    Ltr,
    Ttb,
    Btt,
}

impl TransitionDirection {
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.unwrap_or("rtl") {
            "ltr" => Self::Ltr,
            "ttb" => Self::Ttb,
            "btt" => Self::Btt,
            _ => Self::Rtl,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct TransitionConfig {
    pub style: TransitionStyle,
    pub direction: TransitionDirection,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Copy)]
struct MonitorRect {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

#[inline]
fn ease_cinematic(t: f32) -> f32 {
    let c = t.clamp(0.0, 1.0);
    if c < 0.5 {
        4.0 * c * c * c
    } else {
        1.0 - (-2.0 * c + 2.0).powi(3) / 2.0
    }
}

#[inline]
fn ease_out_quint(t: f32) -> f32 {
    let c = t.clamp(0.0, 1.0);
    1.0 - (1.0 - c).powi(5)
}

#[inline]
fn lerp_pixel(old: u32, new: u32, alpha_256: u32) -> u32 {
    let inv = 256 - alpha_256;
    let b = (((old & 0xFF) * inv + (new & 0xFF) * alpha_256) >> 8) & 0xFF;
    let g = ((((old >> 8) & 0xFF) * inv + ((new >> 8) & 0xFF) * alpha_256) >> 8) & 0xFF;
    let r = ((((old >> 16) & 0xFF) * inv + ((new >> 16) & 0xFF) * alpha_256) >> 8) & 0xFF;
    0xFF00_0000 | (r << 16) | (g << 8) | b
}

#[inline]
fn darken_pixel(px: u32, keep_256: u32) -> u32 {
    let b = (((px & 0xFF) * keep_256) >> 8) & 0xFF;
    let g = ((((px >> 8) & 0xFF) * keep_256) >> 8) & 0xFF;
    let r = ((((px >> 16) & 0xFF) * keep_256) >> 8) & 0xFF;
    0xFF00_0000 | (r << 16) | (g << 8) | b
}

/// Composes one animation frame (`p` in `0.0..=1.0`) into `out` from `old` and `new` BGRA buffers.
fn compose_frame(
    out: &mut [u32],
    old: &[u32],
    new: &[u32],
    w: usize,
    h: usize,
    monitors: &[MonitorRect],
    cfg: TransitionConfig,
    raw_p: f32,
) {
    let p = raw_p.clamp(0.0, 1.0);
    if p <= 0.0 || cfg.style == TransitionStyle::None {
        out.copy_from_slice(old);
        return;
    }
    if p >= 1.0 {
        out.copy_from_slice(new);
        return;
    }

    let eased = ease_cinematic(p);
    match cfg.style {
        TransitionStyle::None => out.copy_from_slice(new),
        TransitionStyle::Fade => {
            let a = (eased * 256.0).round() as u32;
            for ((dst, &o), &n) in out.iter_mut().zip(old.iter()).zip(new.iter()) {
                *dst = lerp_pixel(o, n, a);
            }
        }
        TransitionStyle::Glide => {
            compose_glide(out, old, new, w, h, eased, cfg.direction);
        }
        TransitionStyle::Eclipse => {
            compose_eclipse(out, old, new, w, h, eased, cfg.direction);
        }
        TransitionStyle::Liquid => {
            compose_liquid(out, old, new, w, h, p, eased, cfg.direction);
        }
        TransitionStyle::Radial => {
            compose_radial(out, old, new, w, h, monitors, ease_out_quint(p));
        }
    }
}

fn compose_glide(
    out: &mut [u32],
    old: &[u32],
    new: &[u32],
    w: usize,
    h: usize,
    eased: f32,
    dir: TransitionDirection,
) {
    let rem = 1.0 - eased;
    match dir {
        TransitionDirection::Rtl => {
            let split = (rem * w as f32).round() as usize;
            let shift = (rem * w as f32 * 0.022).round() as usize;
            let split = split.min(w);
            for y in 0..h {
                let row = y * w;
                out[row..row + split].copy_from_slice(&old[row..row + split]);
                let copy_len = w - split;
                if copy_len > 0 {
                    let src_start = shift.min(w - copy_len);
                    out[row + split..row + w].copy_from_slice(&new[row + src_start..row + src_start + copy_len]);
                }
            }
        }
        TransitionDirection::Ltr => {
            let split = (eased * w as f32).round() as usize;
            let shift = (rem * w as f32 * 0.022).round() as usize;
            let split = split.min(w);
            for y in 0..h {
                let row = y * w;
                if split > 0 {
                    let src_end = (w - shift).max(split);
                    let src_start = src_end - split;
                    out[row..row + split].copy_from_slice(&new[row + src_start..row + src_end]);
                }
                out[row + split..row + w].copy_from_slice(&old[row + split..row + w]);
            }
        }
        TransitionDirection::Ttb => {
            let split = (eased * h as f32).round() as usize;
            let shift = (rem * h as f32 * 0.022).round() as usize;
            let split = split.min(h);
            for y in 0..split {
                let src_y = (y + shift).min(h - 1);
                let dst = y * w;
                let src = src_y * w;
                out[dst..dst + w].copy_from_slice(&new[src..src + w]);
            }
            if split < h {
                out[split * w..].copy_from_slice(&old[split * w..]);
            }
        }
        TransitionDirection::Btt => {
            let split = (rem * h as f32).round() as usize;
            let shift = (rem * h as f32 * 0.022).round() as usize;
            let split = split.min(h);
            if split > 0 {
                out[..split * w].copy_from_slice(&old[..split * w]);
            }
            for y in split..h {
                let src_y = y.saturating_sub(shift);
                let dst = y * w;
                let src = src_y * w;
                out[dst..dst + w].copy_from_slice(&new[src..src + w]);
            }
        }
    }
}

fn compose_eclipse(
    out: &mut [u32],
    old: &[u32],
    new: &[u32],
    w: usize,
    h: usize,
    eased: f32,
    dir: TransitionDirection,
) {
    let band = 48.0_f32;
    let new_alpha = ((0.35 + eased * 0.65).clamp(0.0, 1.0) * 256.0).round() as u32;
    let dim_span = 72.0_f32;

    match dir {
        TransitionDirection::Rtl | TransitionDirection::Ltr => {
            let edge = if dir == TransitionDirection::Rtl {
                (1.0 - eased) * w as f32
            } else {
                eased * w as f32
            };
            let mut row_a = vec![0u32; w];
            let mut row_dim = vec![256u32; w];
            for x in 0..w {
                let signed = if dir == TransitionDirection::Rtl {
                    x as f32 - edge
                } else {
                    edge - x as f32
                };
                if signed >= band {
                    row_a[x] = new_alpha;
                } else if signed > -band {
                    let frac = ((signed + band) / (2.0 * band)).clamp(0.0, 1.0);
                    row_a[x] = (frac * new_alpha as f32).round() as u32;
                } else if signed > -(band + dim_span) {
                    let d = (-(signed + band) / dim_span).clamp(0.0, 1.0);
                    row_dim[x] = (180.0 + d * 76.0).round() as u32;
                }
            }
            for y in 0..h {
                let row = y * w;
                for x in 0..w {
                    let a = row_a[x];
                    if a == 0 {
                        let k = row_dim[x];
                        out[row + x] = if k == 256 { old[row + x] } else { darken_pixel(old[row + x], k) };
                    } else if a == 256 {
                        out[row + x] = new[row + x];
                    } else {
                        out[row + x] = lerp_pixel(old[row + x], new[row + x], a);
                    }
                }
            }
        }
        TransitionDirection::Ttb | TransitionDirection::Btt => {
            let edge = if dir == TransitionDirection::Ttb {
                eased * h as f32
            } else {
                (1.0 - eased) * h as f32
            };
            for y in 0..h {
                let signed = if dir == TransitionDirection::Ttb {
                    edge - y as f32
                } else {
                    y as f32 - edge
                };
                let row = y * w;
                if signed >= band {
                    if new_alpha == 256 {
                        out[row..row + w].copy_from_slice(&new[row..row + w]);
                    } else {
                        for x in 0..w {
                            out[row + x] = lerp_pixel(old[row + x], new[row + x], new_alpha);
                        }
                    }
                } else if signed > -band {
                    let frac = ((signed + band) / (2.0 * band)).clamp(0.0, 1.0);
                    let a = (frac * new_alpha as f32).round() as u32;
                    for x in 0..w {
                        out[row + x] = lerp_pixel(old[row + x], new[row + x], a);
                    }
                } else if signed > -(band + dim_span) {
                    let d = (-(signed + band) / dim_span).clamp(0.0, 1.0);
                    let k = (180.0 + d * 76.0).round() as u32;
                    for x in 0..w {
                        out[row + x] = darken_pixel(old[row + x], k);
                    }
                } else {
                    out[row..row + w].copy_from_slice(&old[row..row + w]);
                }
            }
        }
    }
}

fn compose_liquid(
    out: &mut [u32],
    old: &[u32],
    new: &[u32],
    w: usize,
    h: usize,
    p: f32,
    eased: f32,
    dir: TransitionDirection,
) {
    let amp = (p * std::f32::consts::PI).sin() * 0.085;
    let phase = p * 6.5;
    let feather = 3.0_f32;

    match dir {
        TransitionDirection::Rtl | TransitionDirection::Ltr => {
            let base = if dir == TransitionDirection::Rtl {
                (1.0 - eased) * w as f32
            } else {
                eased * w as f32
            };
            let amp_px = amp * w as f32;
            let inv_h = 1.0 / (h.max(1) as f32);
            for y in 0..h {
                let wave = (y as f32 * inv_h * std::f32::consts::PI * 2.2 + phase).sin() * amp_px;
                let edge = base + wave;
                let row = y * w;
                if dir == TransitionDirection::Rtl {
                    let solid = (edge + feather).clamp(0.0, w as f32) as usize;
                    let start = (edge - feather).clamp(0.0, w as f32) as usize;
                    if start > 0 {
                        out[row..row + start].copy_from_slice(&old[row..row + start]);
                    }
                    for x in start..solid {
                        let a = (((x as f32 - (edge - feather)) / (2.0 * feather)).clamp(0.0, 1.0) * 256.0) as u32;
                        out[row + x] = lerp_pixel(old[row + x], new[row + x], a);
                    }
                    if solid < w {
                        out[row + solid..row + w].copy_from_slice(&new[row + solid..row + w]);
                    }
                } else {
                    let start = (edge - feather).clamp(0.0, w as f32) as usize;
                    let solid = (edge + feather).clamp(0.0, w as f32) as usize;
                    if start > 0 {
                        out[row..row + start].copy_from_slice(&new[row..row + start]);
                    }
                    for x in start..solid {
                        let a = (((edge + feather - x as f32) / (2.0 * feather)).clamp(0.0, 1.0) * 256.0) as u32;
                        out[row + x] = lerp_pixel(old[row + x], new[row + x], a);
                    }
                    if solid < w {
                        out[row + solid..row + w].copy_from_slice(&old[row + solid..row + w]);
                    }
                }
            }
        }
        TransitionDirection::Ttb | TransitionDirection::Btt => {
            let base = if dir == TransitionDirection::Ttb {
                eased * h as f32
            } else {
                (1.0 - eased) * h as f32
            };
            let amp_px = amp * h as f32;
            let inv_w = 1.0 / (w.max(1) as f32);
            let edges: Vec<f32> = (0..w)
                .map(|x| base + (x as f32 * inv_w * std::f32::consts::PI * 2.2 + phase).sin() * amp_px)
                .collect();
            for y in 0..h {
                let yf = y as f32;
                let row = y * w;
                for x in 0..w {
                    let edge = edges[x];
                    let signed = if dir == TransitionDirection::Ttb {
                        edge - yf
                    } else {
                        yf - edge
                    };
                    if signed >= feather {
                        out[row + x] = new[row + x];
                    } else if signed <= -feather {
                        out[row + x] = old[row + x];
                    } else {
                        let a = (((signed + feather) / (2.0 * feather)).clamp(0.0, 1.0) * 256.0) as u32;
                        out[row + x] = lerp_pixel(old[row + x], new[row + x], a);
                    }
                }
            }
        }
    }
}

fn compose_radial(
    out: &mut [u32],
    old: &[u32],
    new: &[u32],
    w: usize,
    h: usize,
    monitors: &[MonitorRect],
    eased: f32,
) {
    out.copy_from_slice(old);
    let feather = 3.0_f32;
    for m in monitors {
        let mw = m.w.max(0) as usize;
        let mh = m.h.max(0) as usize;
        if mw == 0 || mh == 0 {
            continue;
        }
        let mx = m.x.max(0) as usize;
        let my = m.y.max(0) as usize;
        let x_end = (mx + mw).min(w);
        let y_end = (my + mh).min(h);
        let cx = mx as f32 + mw as f32 * 0.5;
        let cy = my as f32 + mh as f32 * 0.5;
        let max_r = ((mw as f32 * 0.5).powi(2) + (mh as f32 * 0.5).powi(2)).sqrt() + feather;
        let r = eased * max_r;
        let r_inner = (r - feather).max(0.0);
        let r_outer = r + feather;
        let r_outer_sq = r_outer * r_outer;
        let r_inner_sq = r_inner * r_inner;

        for y in my..y_end {
            let dy = y as f32 - cy;
            let dy_sq = dy * dy;
            if dy_sq >= r_outer_sq {
                continue;
            }
            let row = y * w;
            let outer_dx = (r_outer_sq - dy_sq).sqrt();
            let outer_left = (cx - outer_dx).floor().max(mx as f32) as usize;
            let outer_right = (cx + outer_dx).ceil().min(x_end as f32) as usize;

            if dy_sq < r_inner_sq {
                let inner_dx = (r_inner_sq - dy_sq).sqrt();
                let inner_left = (cx - inner_dx).ceil().max(mx as f32) as usize;
                let inner_right = (cx + inner_dx).floor().min(x_end as f32) as usize;
                for x in outer_left..inner_left.min(outer_right) {
                    let dist = ((x as f32 - cx).powi(2) + dy_sq).sqrt();
                    let a = (((r_outer - dist) / (2.0 * feather)).clamp(0.0, 1.0) * 256.0) as u32;
                    out[row + x] = lerp_pixel(old[row + x], new[row + x], a);
                }
                if inner_left < inner_right {
                    out[row + inner_left..row + inner_right].copy_from_slice(&new[row + inner_left..row + inner_right]);
                }
                for x in inner_right.max(outer_left)..outer_right {
                    let dist = ((x as f32 - cx).powi(2) + dy_sq).sqrt();
                    let a = (((r_outer - dist) / (2.0 * feather)).clamp(0.0, 1.0) * 256.0) as u32;
                    out[row + x] = lerp_pixel(old[row + x], new[row + x], a);
                }
            } else {
                for x in outer_left..outer_right {
                    let dist = ((x as f32 - cx).powi(2) + dy_sq).sqrt();
                    let a = (((r_outer - dist) / (2.0 * feather)).clamp(0.0, 1.0) * 256.0) as u32;
                    out[row + x] = lerp_pixel(old[row + x], new[row + x], a);
                }
            }
        }
    }
}

#[cfg(target_os = "windows")]
fn load_monitor_canvas(path: &Path, total_w: usize, total_h: usize, monitors: &[MonitorRect]) -> Option<Vec<u32>> {
    use image::imageops::FilterType;
    let img = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?
        .to_rgb8();
    let (sw, sh) = (img.width() as f64, img.height() as f64);
    if sw <= 0.0 || sh <= 0.0 {
        return None;
    }
    let mut canvas = vec![0xFF00_0000u32; total_w * total_h];
    for m in monitors {
        let mw = m.w.max(0) as u32;
        let mh = m.h.max(0) as u32;
        if mw == 0 || mh == 0 {
            continue;
        }
        // Center-crop ("Fill" / WallpaperStyle 10) matching Windows's native desktop scaling.
        let scale = (mw as f64 / sw).max(mh as f64 / sh);
        let rw = ((sw * scale).round() as u32).max(mw);
        let rh = ((sh * scale).round() as u32).max(mh);
        let resized = image::imageops::resize(&img, rw, rh, FilterType::Triangle);
        let crop_x = (rw - mw) / 2;
        let crop_y = (rh - mh) / 2;
        let ox = m.x.max(0) as usize;
        let oy = m.y.max(0) as usize;
        let src_raw = resized.as_raw();
        let stride = rw as usize * 3;
        for y in 0..mh as usize {
            if oy + y >= total_h {
                break;
            }
            let dst_row = (oy + y) * total_w + ox;
            let src_row = (crop_y as usize + y) * stride + crop_x as usize * 3;
            let cols = (mw as usize).min(total_w.saturating_sub(ox));
            for x in 0..cols {
                let i = src_row + x * 3;
                let r = src_raw[i] as u32;
                let g = src_raw[i + 1] as u32;
                let b = src_raw[i + 2] as u32;
                canvas[dst_row + x] = 0xFF00_0000 | (r << 16) | (g << 8) | b;
            }
        }
    }
    Some(canvas)
}

#[cfg(target_os = "windows")]
mod win {
    use super::*;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null_mut;
    use std::sync::Once;
    use std::time::{Duration, Instant};
    use tokio::sync::oneshot;
    use winapi::shared::minwindef::{BOOL, LPARAM, LRESULT, TRUE, UINT, WPARAM};
    use winapi::shared::windef::{HDC, HMONITOR, HWND, POINT, RECT};
    use winapi::um::wingdi::*;
    use winapi::um::winuser::*;

    const WM_SPAWN_WORKER: u32 = 0x052C;

    static REGISTER: Once = Once::new();

    thread_local! {
        static PAINT_STATE: std::cell::Cell<(HDC, i32, i32)> = const { std::cell::Cell::new((std::ptr::null_mut(), 0, 0)) };
    }

    unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: UINT, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_ERASEBKGND => 1,
            WM_NCHITTEST => HTTRANSPARENT,
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                let hdc = BeginPaint(hwnd, &mut ps);
                let (mem_dc, w, h) = PAINT_STATE.with(|s| s.get());
                if !hdc.is_null() && !mem_dc.is_null() && w > 0 && h > 0 {
                    BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
                }
                EndPaint(hwnd, &ps);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }

    fn class_name() -> Vec<u16> {
        OsStr::new("CozyPixelsStaticTransition").encode_wide().chain(Some(0)).collect()
    }

    struct Desktop {
        parent: HWND,
        icons: HWND,
        wallpaper: HWND,
        raised: bool,
    }

    unsafe fn child(parent: HWND, class: &std::ffi::CStr) -> HWND {
        FindWindowExA(parent, null_mut(), class.as_ptr(), null_mut())
    }

    unsafe extern "system" fn find_legacy_worker(top: HWND, out: LPARAM) -> BOOL {
        if !child(top, c"SHELLDLL_DefView").is_null() {
            *(out as *mut HWND) = FindWindowExA(null_mut(), top, c"WorkerW".as_ptr(), null_mut());
        }
        TRUE
    }

    unsafe fn find_desktop() -> Option<Desktop> {
        let progman = FindWindowA(c"Progman".as_ptr(), null_mut());
        if progman.is_null() {
            return None;
        }
        SendMessageTimeoutA(progman, WM_SPAWN_WORKER, 0xD, 1, SMTO_NORMAL, 1000, null_mut());
        if GetWindowLongW(progman, GWL_EXSTYLE) as u32 & WS_EX_NOREDIRECTIONBITMAP != 0 {
            return Some(Desktop {
                parent: progman,
                icons: child(progman, c"SHELLDLL_DefView"),
                wallpaper: child(progman, c"WorkerW"),
                raised: true,
            });
        }
        let mut worker: HWND = null_mut();
        EnumWindows(Some(find_legacy_worker), &mut worker as *mut HWND as LPARAM);
        let parent = if worker.is_null() { progman } else { worker };
        Some(Desktop { parent, icons: null_mut(), wallpaper: null_mut(), raised: false })
    }

    fn virtual_and_monitors() -> (RECT, Vec<MonitorRect>) {
        unsafe extern "system" fn collect(_: HMONITOR, _: HDC, rect: *mut RECT, out: LPARAM) -> BOOL {
            (*(out as *mut Vec<RECT>)).push(*rect);
            TRUE
        }
        let mut raw = Vec::<RECT>::new();
        let area = unsafe {
            let left = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let top = GetSystemMetrics(SM_YVIRTUALSCREEN);
            let right = left + GetSystemMetrics(SM_CXVIRTUALSCREEN);
            let bottom = top + GetSystemMetrics(SM_CYVIRTUALSCREEN);
            EnumDisplayMonitors(null_mut(), null_mut(), Some(collect), &mut raw as *mut _ as LPARAM);
            RECT { left, top, right, bottom }
        };
        let monitors: Vec<MonitorRect> = raw
            .into_iter()
            .map(|r| MonitorRect {
                x: r.left - area.left,
                y: r.top - area.top,
                w: r.right - r.left,
                h: r.bottom - r.top,
            })
            .collect();
        let monitors = if monitors.is_empty() {
            vec![MonitorRect { x: 0, y: 0, w: area.right - area.left, h: area.bottom - area.top }]
        } else {
            monitors
        };
        (area, monitors)
    }

    unsafe fn pump_messages() {
        let mut msg: MSG = std::mem::zeroed();
        while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    unsafe fn push_frame(hwnd: HWND, mem_dc: HDC, w: i32, h: i32) {
        let hdc = GetDC(hwnd);
        if !hdc.is_null() {
            BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
            ReleaseDC(hwnd, hdc);
        }
    }

    pub async fn run(old_path: PathBuf, new_path: PathBuf, cache_dir: PathBuf, cfg: TransitionConfig) -> Result<bool, String> {
        let (area, monitors) = virtual_and_monitors();
        let w = (area.right - area.left).max(0) as usize;
        let h = (area.bottom - area.top).max(0) as usize;
        if w == 0 || h == 0 {
            return Ok(false);
        }

        // Pre-decode & crop both images BEFORE touching any desktop window.
        let old_p = old_path.clone();
        let new_p = new_path.clone();
        let mons = monitors.clone();
        let prepared = tokio::task::spawn_blocking(move || {
            let old = load_monitor_canvas(&old_p, w, h, &mons)?;
            let new = load_monitor_canvas(&new_p, w, h, &mons)?;
            Some((old, new))
        })
        .await
        .ok()
        .flatten();
        let Some((old_buf, new_buf)) = prepared else {
            return Ok(false);
        };

        let (shown_tx, shown_rx) = oneshot::channel::<()>();
        let (set_done_tx, set_done_rx) = oneshot::channel::<Result<(), String>>();
        let (anim_done_tx, anim_done_rx) = oneshot::channel::<()>();

        std::thread::spawn(move || unsafe {
            let Some(desktop) = find_desktop() else {
                let _ = shown_tx.send(());
                let _ = anim_done_tx.send(());
                return;
            };
            let cls = class_name();
            REGISTER.call_once(|| {
                let wc = WNDCLASSW {
                    style: 0,
                    lpfnWndProc: Some(wnd_proc),
                    cbClsExtra: 0,
                    cbWndExtra: 0,
                    hInstance: null_mut(),
                    hIcon: null_mut(),
                    hCursor: null_mut(),
                    hbrBackground: null_mut(),
                    lpszMenuName: null_mut(),
                    lpszClassName: cls.as_ptr(),
                };
                RegisterClassW(&wc);
            });

            let mut origin = POINT { x: area.left, y: area.top };
            MapWindowPoints(null_mut(), desktop.parent, &mut origin, 1);

            let ex_style = WS_EX_TOOLWINDOW
                | WS_EX_NOACTIVATE
                | if desktop.raised { WS_EX_LAYERED } else { 0 };
            let hwnd = CreateWindowExW(
                ex_style,
                cls.as_ptr(),
                cls.as_ptr(),
                WS_CHILD | WS_CLIPSIBLINGS | WS_CLIPCHILDREN,
                origin.x,
                origin.y,
                w as i32,
                h as i32,
                desktop.parent,
                null_mut(),
                null_mut(),
                null_mut(),
            );
            if hwnd.is_null() {
                let _ = shown_tx.send(());
                let _ = anim_done_tx.send(());
                return;
            }
            if desktop.raised {
                // Match live/windows.rs exactly: WS_EX_LAYERED + LWA_ALPHA=255 is required for child
                // windows inside Win11 24H2+/26H2 NOREDIRECTIONBITMAP Progman to composite visibly.
                SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA);
            }

            let after = if desktop.raised && !desktop.icons.is_null() { desktop.icons } else { HWND_TOP };
            SetWindowPos(hwnd, after, origin.x, origin.y, w as i32, h as i32, SWP_NOACTIVATE | SWP_FRAMECHANGED);
            if desktop.raised && !desktop.wallpaper.is_null() {
                SetWindowPos(desktop.wallpaper, hwnd, 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE);
            }

            let screen_dc = GetDC(null_mut());
            let mem_dc = CreateCompatibleDC(screen_dc);
            let mut bits: *mut winapi::ctypes::c_void = null_mut();
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w as i32,
                    biHeight: -(h as i32), // top-down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    biSizeImage: 0,
                    biXPelsPerMeter: 0,
                    biYPelsPerMeter: 0,
                    biClrUsed: 0,
                    biClrImportant: 0,
                },
                bmiColors: [std::mem::zeroed(); 1],
            };
            let dib = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            ReleaseDC(null_mut(), screen_dc);
            if dib.is_null() || bits.is_null() {
                if !dib.is_null() {
                    DeleteObject(dib as _);
                }
                DeleteDC(mem_dc);
                DestroyWindow(hwnd);
                let _ = shown_tx.send(());
                let _ = anim_done_tx.send(());
                return;
            }
            let prev_obj = SelectObject(mem_dc, dib as _);
            let frame = std::slice::from_raw_parts_mut(bits as *mut u32, w * h);

            // Pre-fill frame 0 (`old`) BEFORE ShowWindow so the synchronous WM_PAINT never flashes!
            frame.copy_from_slice(&old_buf);
            PAINT_STATE.with(|s| s.set((mem_dc, w as i32, h as i32)));
            ShowWindow(hwnd, SW_SHOWNA);
            UpdateWindow(hwnd);
            push_frame(hwnd, mem_dc, w as i32, h as i32);
            let _ = shown_tx.send(());

            let start = Instant::now();
            let duration = Duration::from_millis(cfg.duration_ms.clamp(200, 2000));
            let frame_budget = Duration::from_millis(16);
            loop {
                pump_messages();
                let elapsed = start.elapsed();
                let p = (elapsed.as_secs_f32() / duration.as_secs_f32()).clamp(0.0, 1.0);
                compose_frame(frame, &old_buf, &new_buf, w, h, &monitors, cfg, p);
                push_frame(hwnd, mem_dc, w as i32, h as i32);
                if p >= 1.0 {
                    break;
                }
                let spent = start.elapsed().saturating_sub(elapsed);
                if spent < frame_budget {
                    std::thread::sleep(frame_budget - spent);
                }
            }

            // Hold the final `new` frame until `set_desktop` returns (+ short settle for Explorer).
            let mut set_ok = false;
            let wait_deadline = Instant::now() + Duration::from_secs(10);
            let mut rx = set_done_rx;
            loop {
                pump_messages();
                match rx.try_recv() {
                    Ok(Ok(())) => {
                        set_ok = true;
                        break;
                    }
                    Ok(Err(_)) | Err(oneshot::error::TryRecvError::Closed) => break,
                    Err(oneshot::error::TryRecvError::Empty) => {
                        if Instant::now() >= wait_deadline {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                }
            }
            if set_ok {
                let settle_end = Instant::now() + Duration::from_millis(250);
                while Instant::now() < settle_end {
                    pump_messages();
                    std::thread::sleep(Duration::from_millis(15));
                }
            }

            PAINT_STATE.with(|s| s.set((null_mut(), 0, 0)));
            SelectObject(mem_dc, prev_obj);
            DeleteObject(dib as _);
            DeleteDC(mem_dc);
            DestroyWindow(hwnd);
            let _ = anim_done_tx.send(());
        });

        let _ = shown_rx.await;
        // Commit the real Windows desktop wallpaper behind the opaque native overlay.
        let set_res = tokio::task::spawn_blocking(move || crate::still::set_desktop(&new_path, &cache_dir))
            .await
            .map_err(|e| e.to_string())?;
        let _ = set_done_tx.send(set_res.clone());
        let _ = anim_done_rx.await;
        set_res.map(|()| true)
    }
}

/// Runs a native zero-flicker `Static → Static` transition while committing `set_desktop`.
/// Returns `Ok(false)` when transitions cannot run (e.g. non-Windows or missing/unreadable old file).
pub async fn transition_and_set(
    old_path: Option<PathBuf>,
    new_path: &Path,
    cache_dir: &Path,
    cfg: TransitionConfig,
) -> Result<bool, String> {
    if cfg.style == TransitionStyle::None {
        return Ok(false);
    }
    let Some(old) = old_path.filter(|p| p != new_path && p.is_file()) else {
        return Ok(false);
    };
    #[cfg(target_os = "windows")]
    {
        win::run(old, new_path.to_path_buf(), cache_dir.to_path_buf(), cfg).await
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (old, new_path, cache_dir);
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compose_endpoints_match_old_and_new_for_all_styles_and_directions() {
        let (w, h) = (32, 24);
        let old = vec![0xFF10_2030u32; w * h];
        let new = vec![0xFFD0_E0F0u32; w * h];
        let mut out = vec![0u32; w * h];
        let monitors = [MonitorRect { x: 0, y: 0, w: w as i32, h: h as i32 }];

        for style in [
            TransitionStyle::Glide,
            TransitionStyle::Radial,
            TransitionStyle::Liquid,
            TransitionStyle::Fade,
            TransitionStyle::Eclipse,
        ] {
            for direction in [
                TransitionDirection::Rtl,
                TransitionDirection::Ltr,
                TransitionDirection::Ttb,
                TransitionDirection::Btt,
            ] {
                let cfg = TransitionConfig { style, direction, duration_ms: 400 };
                compose_frame(&mut out, &old, &new, w, h, &monitors, cfg, 0.0);
                assert_eq!(out, old, "{style:?}/{direction:?} p=0 must match old");
                compose_frame(&mut out, &old, &new, w, h, &monitors, cfg, 1.0);
                assert_eq!(out, new, "{style:?}/{direction:?} p=1 must match new");
                compose_frame(&mut out, &old, &new, w, h, &monitors, cfg, 0.5);
                assert!(out.iter().any(|&px| px != old[0]), "{style:?}/{direction:?} p=0.5 must reveal new pixels");
            }
        }
    }
}
