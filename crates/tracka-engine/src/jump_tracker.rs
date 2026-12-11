use tracka_platform::{foreground_matches_session, ForegroundInfo};
use tracka_protocol::{ApprovalConfidence, SessionRecord, SessionStatus};

const PING_PONG_EXPIRY_MS: i64 = 10 * 60 * 1000;

/// Decision returned by `PingPongJumpTracker` on `Alt+Shift+J` (PRD v0.2 M3.1).
#[derive(Debug, Clone)]
pub enum InstantJumpDecision {
    JumpToSession(SessionRecord),
    ReturnToOrigin(ForegroundInfo),
    NothingToJump,
}

/// Stateful batch-approval + return-to-origin window coordinator for `Alt+Shift+J`:
/// - Saves the developer's starting non-TrackA foreground window (`origin_fg`);
/// - Steps through all urgent sessions (`WaitingApproval` with High risk first, `WaitingInput`, `Error`, or unread `Completed`);
/// - Once all urgent sessions are handled (or cycled through), one more press snaps right back to `origin_fg`.
#[derive(Debug, Default)]
pub struct PingPongJumpTracker {
    origin_fg: Option<ForegroundInfo>,
    visited_session_ids: Vec<String>,
    last_jump_at_ms: i64,
}

impl PingPongJumpTracker {
    pub fn reset(&mut self) {
        self.origin_fg = None;
        self.visited_session_ids.clear();
        self.last_jump_at_ms = 0;
    }

    pub fn decide_next(
        &mut self,
        ordered_sessions: &[SessionRecord],
        current_fg: Option<&ForegroundInfo>,
        fallback_external_fg: Option<&ForegroundInfo>,
        own_pid: u32,
        now_ms: i64,
    ) -> InstantJumpDecision {
        if self.origin_fg.is_some()
            && self.last_jump_at_ms > 0
            && now_ms.saturating_sub(self.last_jump_at_ms) > PING_PONG_EXPIRY_MS
        {
            self.reset();
        }

        // Resolve effective non-TrackA foreground window (falls back to last external window if TrackA drawer had focus)
        let effective_fg = match current_fg {
            Some(fg) if fg.process_id != own_pid && fg.hwnd != 0 => Some(fg),
            _ => fallback_external_fg.filter(|fg| fg.process_id != own_pid && fg.hwnd != 0),
        };

        // If user manually Alt+Tabbed back to `origin_fg`, reset the old cycle cleanly
        if let (Some(orig), Some(cur)) = (self.origin_fg.as_ref(), effective_fg) {
            if orig.hwnd == cur.hwnd {
                self.reset();
            }
        }

        // Priority Group A: actionable blockers (Confirmed approval, WaitingInput, Error — including
        // blocked child subagents so instant jump never ignores a hung subagent approval!)
        let mut candidates: Vec<&SessionRecord> = ordered_sessions
            .iter()
            .filter(|s| {
                !s.flags.archived
                    && ((s.status == SessionStatus::WaitingApproval
                        && s.approval_confidence == Some(ApprovalConfidence::Confirmed))
                        || s.status == SessionStatus::WaitingInput
                        || s.status == SessionStatus::Error)
            })
            .collect();

        // Priority Group B: unread Completed sessions (only when no blockers exist)
        if candidates.is_empty() {
            candidates = ordered_sessions
                .iter()
                .filter(|s| {
                    !s.flags.archived
                        && s.parent_session_id.is_none()
                        && s.status == SessionStatus::Completed
                        && s.flags.unread
                })
                .collect();
        }

        if self.origin_fg.is_none() {
            let Some(target) = candidates
                .iter()
                .copied()
                .find(|s| {
                    !effective_fg
                        .map(|fg| {
                            foreground_matches_session(
                                fg,
                                s.host_window.host_app.as_deref(),
                                &s.project_name,
                            )
                        })
                        .unwrap_or(false)
                })
                .or_else(|| candidates.first().copied())
            else {
                return InstantJumpDecision::NothingToJump;
            };

            if let Some(fg) = effective_fg {
                if !foreground_matches_session(
                    fg,
                    target.host_window.host_app.as_deref(),
                    &target.project_name,
                ) {
                    self.origin_fg = Some(fg.clone());
                }
            }
            self.visited_session_ids.clear();
            self.visited_session_ids.push(target.session_id.clone());
            self.last_jump_at_ms = now_ms;
            return InstantJumpDecision::JumpToSession(target.clone());
        }

        // Active Ping-Pong cycle: jump to next unvisited urgent session, or return to `origin_fg`!
        let next_unvisited = candidates.into_iter().find(|s| {
            !self.visited_session_ids.contains(&s.session_id)
                && !effective_fg
                    .map(|fg| {
                        foreground_matches_session(
                            fg,
                            s.host_window.host_app.as_deref(),
                            &s.project_name,
                        )
                    })
                    .unwrap_or(false)
        });

        if let Some(next_s) = next_unvisited {
            self.visited_session_ids.push(next_s.session_id.clone());
            self.last_jump_at_ms = now_ms;
            InstantJumpDecision::JumpToSession(next_s.clone())
        } else if let Some(origin) = self.origin_fg.take() {
            self.visited_session_ids.clear();
            self.last_jump_at_ms = 0;
            InstantJumpDecision::ReturnToOrigin(origin)
        } else {
            self.reset();
            InstantJumpDecision::NothingToJump
        }
    }
}

