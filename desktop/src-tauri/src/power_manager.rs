//! Lightweight power-aware pause policy ported from the `desk` branch.
//!
//! Runs inside `live::watch()` without extra polling threads or crate features:
//! - `HighPerformance`: pauses only when every screen is covered.
//! - `Balanced` (default): pauses when covered or on low battery (<= 20% unplugged).
//! - `PowerSaver`: pauses when covered or whenever running on battery.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, Ordering};
use tauri::{AppHandle, Manager};

const LOW_BATTERY_PERCENT: u8 = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerProfile {
    HighPerformance,
    Balanced,
    PowerSaver,
}

impl PowerProfile {
    fn from_u8(value: u8) -> Self {
        match value {
            0 => Self::HighPerformance,
            2 => Self::PowerSaver,
            _ => Self::Balanced,
        }
    }

    fn as_u8(self) -> u8 {
        match self {
            Self::HighPerformance => 0,
            Self::Balanced => 1,
            Self::PowerSaver => 2,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct PowerStatus {
    pub profile: PowerProfile,
    pub on_battery: bool,
    pub battery_percent: Option<u8>,
}

static PROFILE: AtomicU8 = AtomicU8::new(1); // Balanced

#[cfg(target_os = "windows")]
#[repr(C)]
struct SystemPowerStatus {
    ac_line_status: u8,
    battery_flag: u8,
    battery_life_percent: u8,
    system_status_flag: u8,
    battery_life_time: u32,
    battery_full_life_time: u32,
}

#[cfg(target_os = "windows")]
extern "system" {
    fn GetSystemPowerStatus(lp_system_power_status: *mut SystemPowerStatus) -> i32;
}

/// Returns `(on_battery, battery_percent)` from the OS.
pub fn battery_state() -> (bool, Option<u8>) {
    #[cfg(target_os = "windows")]
    unsafe {
        let mut s = SystemPowerStatus {
            ac_line_status: 255,
            battery_flag: 255,
            battery_life_percent: 255,
            system_status_flag: 0,
            battery_life_time: u32::MAX,
            battery_full_life_time: u32::MAX,
        };
        if GetSystemPowerStatus(&mut s) != 0 {
            // ACLineStatus: 0 = offline (battery), 1 = online (AC), 255 = unknown.
            // BatteryFlag 128 = no system battery (desktop PC).
            let has_battery = s.battery_flag != 128 && s.battery_flag != 255;
            let on_battery = has_battery && s.ac_line_status == 0;
            let percent = (has_battery && s.battery_life_percent <= 100).then_some(s.battery_life_percent);
            return (on_battery, percent);
        }
    }
    (false, None)
}

/// Pure policy check deciding whether live playback should pause right now.
pub fn should_pause(profile: PowerProfile, covered: bool, on_battery: bool, battery_percent: Option<u8>) -> bool {
    if covered {
        return true;
    }
    match profile {
        PowerProfile::HighPerformance => false,
        PowerProfile::Balanced => on_battery && battery_percent.is_some_and(|p| p <= LOW_BATTERY_PERCENT),
        PowerProfile::PowerSaver => on_battery,
    }
}

pub fn should_pause_now(covered: bool) -> bool {
    let profile = PowerProfile::from_u8(PROFILE.load(Ordering::Relaxed));
    if covered || profile == PowerProfile::HighPerformance {
        return covered;
    }
    let (on_battery, percent) = battery_state();
    should_pause(profile, covered, on_battery, percent)
}

fn config_path(app: &AppHandle) -> Option<PathBuf> {
    Some(app.path().app_data_dir().ok()?.join("power-profile.json"))
}

pub fn load(app: &AppHandle) {
    let Some(path) = config_path(app) else { return };
    let Ok(text) = std::fs::read_to_string(path) else { return };
    if let Ok(profile) = serde_json::from_str::<PowerProfile>(&text) {
        PROFILE.store(profile.as_u8(), Ordering::Relaxed);
    }
}

fn save(app: &AppHandle, profile: PowerProfile) {
    let Some(path) = config_path(app) else { return };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string(&profile) {
        let _ = std::fs::write(path, json);
    }
}

#[tauri::command]
pub fn get_power_profile() -> PowerStatus {
    let (on_battery, battery_percent) = battery_state();
    PowerStatus {
        profile: PowerProfile::from_u8(PROFILE.load(Ordering::Relaxed)),
        on_battery,
        battery_percent,
    }
}

#[tauri::command]
pub fn set_power_profile(app: AppHandle, profile: PowerProfile) -> PowerStatus {
    PROFILE.store(profile.as_u8(), Ordering::Relaxed);
    save(&app, profile);
    get_power_profile()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn high_performance_pauses_only_when_covered() {
        assert!(!should_pause(PowerProfile::HighPerformance, false, true, Some(5)));
        assert!(should_pause(PowerProfile::HighPerformance, true, false, Some(100)));
    }

    #[test]
    fn balanced_pauses_on_low_battery_or_covered() {
        assert!(!should_pause(PowerProfile::Balanced, false, true, Some(50)));
        assert!(should_pause(PowerProfile::Balanced, false, true, Some(20)));
        assert!(should_pause(PowerProfile::Balanced, false, true, Some(10)));
        assert!(!should_pause(PowerProfile::Balanced, false, false, Some(10)));
    }

    #[test]
    fn power_saver_pauses_whenever_unplugged() {
        assert!(should_pause(PowerProfile::PowerSaver, false, true, Some(95)));
        assert!(!should_pause(PowerProfile::PowerSaver, false, false, Some(95)));
    }
}
