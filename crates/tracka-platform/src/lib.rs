use serde::{Deserialize, Serialize};
use thiserror::Error;
use tracka_protocol::HostWindowRef;

#[derive(Debug, Error)]
pub enum PlatformError {
    #[error("OS window operation failed: {0}")]
    WindowOp(String),
    #[error("Target window not found")]
    NotFound,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForegroundInfo {
    pub hwnd: usize,
    pub process_id: u32,
    pub app_name: String,
    pub window_title: String,
    pub is_fullscreen: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FocusOutcome {
    FocusedExactWindow,
    OpenedViaDeepLink,
    FocusedFallbackProcessWindow,
    NotFound,
}

/// OS native windowing, foreground hook, and multi-monitor safety abstraction (implemented in Phase 2).
pub trait PlatformBridge: Send + Sync {
    fn configure_non_activating_pill(&self, raw_window_handle: usize) -> Result<(), PlatformError>;
    fn get_foreground_window_info(&self) -> Option<ForegroundInfo>;
    fn focus_session_window(&self, target: &HostWindowRef) -> Result<FocusOutcome, PlatformError>;
    fn clamp_to_visible_monitors(&self, x: i32, y: i32, w: u32, h: u32) -> (i32, i32);
}

#[derive(Debug, Default)]
pub struct NoopPlatformBridge;

impl PlatformBridge for NoopPlatformBridge {
    fn configure_non_activating_pill(
        &self,
        _raw_window_handle: usize,
    ) -> Result<(), PlatformError> {
        Ok(())
    }

    fn get_foreground_window_info(&self) -> Option<ForegroundInfo> {
        None
    }

    fn focus_session_window(&self, _target: &HostWindowRef) -> Result<FocusOutcome, PlatformError> {
        Ok(FocusOutcome::NotFound)
    }

    fn clamp_to_visible_monitors(&self, x: i32, y: i32, _w: u32, _h: u32) -> (i32, i32) {
        (x.max(16), y.max(16))
    }
}
