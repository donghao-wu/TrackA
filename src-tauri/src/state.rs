use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;
use tauri::menu::MenuItem;
use tauri_plugin_global_shortcut::Shortcut;
use tracka_engine::{MobileBridgeManager, PingPongJumpTracker, TrackaEngine};
use tracka_platform::{
    DockSide, ForegroundInfo, IslandAnchorX, IslandAnchorY, PlatformBridge,
};
use tracka_protocol::{SessionRecord, SessionStatus, SessionSummaryCounts};

pub(crate) const DWELL_AUTO_ACK_SECS: u64 = 3;
pub(crate) const MANUAL_QUIT_COOLDOWN_MS: i64 = 60_000;
pub(crate) const PILL_CANONICAL_LOGICAL_W: f64 = 96.0;
pub(crate) const PILL_CALM_LOGICAL_H: f64 = 38.0;
pub(crate) const PILL_ALERT_LOGICAL_W: f64 = 296.0;
pub(crate) const PILL_ALERT_LOGICAL_H: f64 = 44.0;
pub(crate) const DEFAULT_DRAWER_LOGICAL_W: u32 = 488;
pub(crate) const DEFAULT_DRAWER_LOGICAL_H: u32 = 628;
pub(crate) const WIDE_DRAWER_LOGICAL_W: u32 = 900;
pub(crate) const WIDE_DRAWER_LOGICAL_H: u32 = 700;
pub(crate) const MIN_DRAWER_LOGICAL_W: u32 = 380;
pub(crate) const MIN_DRAWER_LOGICAL_H: u32 = 440;


#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HotkeyAction {
    ToggleDrawer,
    InstantJump,
    TogglePill,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct InstantJumpResult {
    pub(crate) action: String,
    pub(crate) session_id: Option<String>,
    pub(crate) project_name: Option<String>,
}

pub(crate) struct TrayHotkeyItems {
    pub(crate) status_summary: MenuItem<tauri::Wry>,
    pub(crate) toggle_drawer: MenuItem<tauri::Wry>,
    pub(crate) instant_jump: MenuItem<tauri::Wry>,
    pub(crate) toggle_pill: MenuItem<tauri::Wry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum IslandStageMode {
    Resting,
    Alert,
    Peek,
    EdgeExpanded,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct PillDockInfo {
    pub(crate) dock_edge: Option<&'static str>,
    pub(crate) notch_width: u32,
    pub(crate) notch_height: u32,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct IslandStageResponse {
    pub(crate) anchor_x: &'static str,
    pub(crate) anchor_y: &'static str,
    pub(crate) resting_w: u32,
    pub(crate) resting_h: u32,
    pub(crate) stage_w: u32,
    pub(crate) stage_h: u32,
    pub(crate) dock_edge: Option<&'static str>,
    pub(crate) notch_width: u32,
    pub(crate) notch_height: u32,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct IslandTransitionPayload {
    pub(crate) event_id: String,
    pub(crate) session: SessionRecord,
    pub(crate) previous_status: Option<SessionStatus>,
    pub(crate) timestamp_ms: i64,
    pub(crate) suppressed_by_focus: bool,
    pub(crate) is_nag: bool,
    pub(crate) waited_ms: Option<i64>,
    pub(crate) is_simulation: bool,
}

pub(crate) struct PillIslandState {
    pub(crate) mode: IslandStageMode,
    pub(crate) resting_rect: Option<(i32, i32, u32, u32)>,
    pub(crate) active_anchor: Option<(IslandAnchorX, IslandAnchorY)>,
    pub(crate) is_dragging: bool,
    pub(crate) suppress_move_save_until: Option<Instant>,
    pub(crate) docked_side: Option<DockSide>,
}

impl Default for PillIslandState {
    fn default() -> Self {
        Self {
            mode: IslandStageMode::Resting,
            resting_rect: None,
            active_anchor: None,
            is_dragging: false,
            suppress_move_save_until: None,
            docked_side: None,
        }
    }
}

pub(crate) struct AppState {
    pub(crate) engine: Arc<TrackaEngine>,
    pub(crate) platform: Arc<dyn PlatformBridge>,
    pub(crate) mobile_bridge: Arc<MobileBridgeManager>,
    pub(crate) drawer_pinned: Arc<AtomicBool>,
    pub(crate) drawer_fullscreen: Arc<AtomicBool>,
    pub(crate) drawer_restore_bounds: Arc<Mutex<Option<(i32, i32, u32, u32)>>>,
    pub(crate) user_hid_pill: Arc<AtomicBool>,
    pub(crate) idle_stealth_until_active: Arc<AtomicBool>,
    /// True when the pill was automatically hidden due to a fullscreen app or fullscreen game.
    pub(crate) auto_hidden_fullscreen: Arc<AtomicBool>,
    /// True while a fullscreen (exclusive D3D or borderless) game is foregrounded and
    /// `settings.fullscreen_game_guard` is active.
    pub(crate) in_fullscreen_game: Arc<AtomicBool>,
    /// True while global shortcuts are temporarily unregistered during a protected fullscreen game
    /// so key combos like `Alt+Shift+A` pass straight through to the game without being swallowed.
    pub(crate) hotkeys_suspended_for_game: Arc<AtomicBool>,
    /// True when a hidden/fullscreen-hidden pill was temporarily popped out to display a Dynamic Island
    /// alert card; cleared and auto-rehidden once the alert dismisses (Decision #2).
    pub(crate) temp_island_reveal: Arc<AtomicBool>,
    pub(crate) hotkey_bindings: Arc<RwLock<Vec<(Shortcut, HotkeyAction)>>>,
    pub(crate) hotkey_recording: Arc<AtomicBool>,
    pub(crate) tray_hotkey_items: Mutex<Option<TrayHotkeyItems>>,
    pub(crate) jump_tracker: Arc<Mutex<PingPongJumpTracker>>,
    pub(crate) last_external_fg: Arc<Mutex<Option<ForegroundInfo>>>,
    pub(crate) island_state: Arc<Mutex<PillIslandState>>,
    pub(crate) island_event_seq: Arc<AtomicU64>,
}


#[derive(Clone, Serialize)]
pub(crate) struct SessionsPayload {
    pub(crate) sessions: Vec<SessionRecord>,
    pub(crate) counts: SessionSummaryCounts,
}

#[derive(Clone, Serialize)]
pub(crate) struct MacosPermissionStatus {
    pub(crate) is_macos: bool,
    pub(crate) accessibility_trusted: bool,
}

