//! Host-independent install-session state transitions for the Android updater worker.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InstallCallbackOutcome {
    PendingUserAction { has_confirm_intent: bool },
    Success,
    Aborted,
    Failed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InstallCallbackAction {
    Ignore,
    LaunchConfirmation { host_id: u64, session_id: i32 },
    WaitReadyToInstall,
    Completed,
    AbortedReadyToInstall,
    Failed,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum InstallSession {
    #[default]
    Idle,
    Staging,
    Committed(i32),
    PendingConfirmation(i32),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct InstallSessionTracker {
    session: InstallSession,
    /// `(host_id, prompt_eligible)` for the currently resumed Activity.
    /// Newly resumed Activities start ineligible until they explicitly report eligibility.
    resumed_host: Option<(u64, bool)>,
    /// Activities between onStart and onStop. A replacement starts before the old one stops.
    started: u32,
}

impl InstallSessionTracker {
    pub fn on_activity_started(&mut self) {
        self.started += 1;
    }

    pub fn on_activity_stopped(&mut self) {
        self.started = self.started.saturating_sub(1);
    }

    /// No Activity is on screen, not even paused or in picture-in-picture.
    pub fn in_background(&self) -> bool {
        self.started == 0
    }

    pub fn on_activity_resumed(&mut self, host_id: u64) {
        self.resumed_host = Some((host_id, false));
    }

    pub fn on_activity_paused(&mut self, host_id: u64) {
        if self.resumed_host.is_some_and(|(id, _)| id == host_id) {
            self.resumed_host = None;
        }
    }

    /// Updates foreground prompt eligibility for `host_id` when it is the resumed host.
    /// Returns the pending confirmation session ID if the host just became eligible while
    /// a confirmation intent is waiting.
    pub fn set_prompt_eligible(&mut self, host_id: u64, eligible: bool) -> Option<i32> {
        let Some((current_id, current_eligible)) = &mut self.resumed_host else {
            return None;
        };
        if *current_id != host_id {
            return None;
        }
        let became_eligible = !*current_eligible && eligible;
        *current_eligible = eligible;
        if became_eligible && let InstallSession::PendingConfirmation(session_id) = self.session {
            return Some(session_id);
        }
        None
    }

    pub fn eligible_resumed_host(&self) -> Option<u64> {
        self.resumed_host
            .and_then(|(host_id, eligible)| eligible.then_some(host_id))
    }

    pub fn resumed_host(&self) -> Option<u64> {
        self.resumed_host.map(|(host_id, _)| host_id)
    }

    pub fn pending_confirmation(&self) -> Option<i32> {
        match self.session {
            InstallSession::PendingConfirmation(session_id) => Some(session_id),
            _ => None,
        }
    }

    pub fn is_committed(&self, session_id: i32) -> bool {
        self.session == InstallSession::Committed(session_id)
    }

    /// Atomically claims a pending confirmation once for `host_id` immediately before
    /// launching Android's PackageInstaller prompt, re-checking live foreground eligibility.
    /// Leaves the session pending if eligibility was revoked (e.g. Watch or fullscreen).
    pub fn claim_pending_confirmation(&mut self, host_id: u64, session_id: i32) -> bool {
        if self.session == InstallSession::PendingConfirmation(session_id)
            && self.eligible_resumed_host() == Some(host_id)
        {
            self.session = InstallSession::Committed(session_id);
            true
        } else {
            false
        }
    }

    /// Guards against concurrent double-taps while a session is being staged or confirmed.
    pub fn begin_staging(&mut self, has_staged_apk: bool) -> bool {
        if !has_staged_apk || self.session != InstallSession::Idle {
            return false;
        }
        self.session = InstallSession::Staging;
        true
    }

    /// Registers `session_id` synchronously before `PackageInstaller.Session.commit()` fires.
    pub fn register_session(&mut self, session_id: i32) -> bool {
        if session_id <= 0 || self.session != InstallSession::Staging {
            return false;
        }
        self.session = InstallSession::Committed(session_id);
        true
    }

    pub fn fail_staging(&mut self) {
        self.session = InstallSession::Idle;
    }

    /// Abandons a still-pending confirmation whose pre-dispatch check failed (e.g. intent
    /// missing before any runnable claimed it). Never touches an already-claimed session.
    pub fn abandon_unlaunched_pending(&mut self, session_id: i32) -> Option<i32> {
        if self.session == InstallSession::PendingConfirmation(session_id) {
            self.session = InstallSession::Idle;
            Some(session_id)
        } else {
            None
        }
    }

    /// Abandons a claimed session whose main-thread `startActivity` call failed,
    /// returning the session ID to abandon so the user can retry immediately.
    pub fn fail_claimed_confirmation(&mut self, session_id: i32) -> Option<i32> {
        if self.session == InstallSession::Committed(session_id) {
            self.session = InstallSession::Idle;
            Some(session_id)
        } else {
            None
        }
    }

    pub fn cancel(&mut self) -> Option<i32> {
        let abandoned = match self.session {
            InstallSession::Committed(id) | InstallSession::PendingConfirmation(id) => Some(id),
            InstallSession::Idle | InstallSession::Staging => None,
        };
        self.session = InstallSession::Idle;
        abandoned
    }

    pub fn handle_callback(
        &mut self,
        session_id: i32,
        outcome: InstallCallbackOutcome,
    ) -> InstallCallbackAction {
        let active_id = match self.session {
            InstallSession::Committed(id) | InstallSession::PendingConfirmation(id) => Some(id),
            InstallSession::Idle | InstallSession::Staging => None,
        };
        if active_id != Some(session_id) {
            return InstallCallbackAction::Ignore;
        }
        match outcome {
            InstallCallbackOutcome::PendingUserAction {
                has_confirm_intent: true,
            } => {
                self.session = InstallSession::PendingConfirmation(session_id);
                if let Some(host_id) = self.eligible_resumed_host() {
                    InstallCallbackAction::LaunchConfirmation {
                        host_id,
                        session_id,
                    }
                } else {
                    InstallCallbackAction::WaitReadyToInstall
                }
            }
            InstallCallbackOutcome::Success => {
                self.session = InstallSession::Idle;
                InstallCallbackAction::Completed
            }
            InstallCallbackOutcome::Aborted => {
                self.session = InstallSession::Idle;
                InstallCallbackAction::AbortedReadyToInstall
            }
            InstallCallbackOutcome::Failed
            | InstallCallbackOutcome::PendingUserAction {
                has_confirm_intent: false,
            } => {
                self.session = InstallSession::Idle;
                InstallCallbackAction::Failed
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_double_tap_and_stale_session_callbacks() {
        let mut tracker = InstallSessionTracker::default();
        tracker.on_activity_resumed(1);
        assert_eq!(tracker.set_prompt_eligible(1, true), None);

        assert!(tracker.begin_staging(true));
        assert!(!tracker.begin_staging(true));
        assert!(tracker.register_session(77));
        assert!(!tracker.begin_staging(true));

        // Stale session callback is ignored.
        assert_eq!(
            tracker.handle_callback(
                12,
                InstallCallbackOutcome::PendingUserAction {
                    has_confirm_intent: true,
                }
            ),
            InstallCallbackAction::Ignore
        );

        // Matching early callback launches confirmation immediately while eligible.
        assert_eq!(
            tracker.handle_callback(
                77,
                InstallCallbackOutcome::PendingUserAction {
                    has_confirm_intent: true,
                }
            ),
            InstallCallbackAction::LaunchConfirmation {
                host_id: 1,
                session_id: 77,
            }
        );
    }

    #[test]
    fn a_replacement_activity_keeps_the_app_out_of_the_background() {
        let mut tracker = InstallSessionTracker::default();
        assert!(tracker.in_background());
        tracker.on_activity_started();
        tracker.on_activity_paused(1);
        assert!(!tracker.in_background(), "picture-in-picture only pauses");
        tracker.on_activity_started();
        tracker.on_activity_stopped();
        assert!(!tracker.in_background());
        tracker.on_activity_stopped();
        assert!(tracker.in_background());
    }

    #[test]
    fn newly_resumed_activity_must_report_eligibility_before_confirmation_launches() {
        let mut tracker = InstallSessionTracker::default();
        tracker.on_activity_resumed(1);
        tracker.set_prompt_eligible(1, true);
        assert!(tracker.begin_staging(true));
        assert!(tracker.register_session(91));

        // Activity 1 pauses and Activity 2 resumes (e.g. configuration change into Watch view).
        tracker.on_activity_paused(1);
        tracker.on_activity_resumed(2);

        // Stale eligibility from Activity 1 must not leak to Activity 2 before first render.
        assert_eq!(tracker.eligible_resumed_host(), None);
        assert_eq!(tracker.set_prompt_eligible(1, true), None);
        assert_eq!(
            tracker.handle_callback(
                91,
                InstallCallbackOutcome::PendingUserAction {
                    has_confirm_intent: true,
                }
            ),
            InstallCallbackAction::WaitReadyToInstall
        );
        assert_eq!(tracker.pending_confirmation(), Some(91));

        // Activity 2 renders in Watch mode (ineligible): stays deferred.
        assert_eq!(tracker.set_prompt_eligible(2, false), None);
        assert_eq!(tracker.pending_confirmation(), Some(91));

        // Activity 2 returns to Guide (eligible): replays pending confirmation.
        assert_eq!(tracker.set_prompt_eligible(2, true), Some(91));

        // User cancelling the OS dialog allows immediate restaging.
        assert_eq!(
            tracker.handle_callback(91, InstallCallbackOutcome::Aborted),
            InstallCallbackAction::AbortedReadyToInstall
        );
        assert_eq!(tracker.pending_confirmation(), None);
        assert!(tracker.begin_staging(true));
    }

    #[test]
    fn failed_confirmation_launch_and_cancel_clear_session_ownership() {
        let mut tracker = InstallSessionTracker::default();
        tracker.on_activity_resumed(1);
        tracker.set_prompt_eligible(1, true);

        assert!(tracker.begin_staging(true));
        assert!(tracker.register_session(44));
        assert_eq!(
            tracker.handle_callback(
                44,
                InstallCallbackOutcome::PendingUserAction {
                    has_confirm_intent: true,
                }
            ),
            InstallCallbackAction::LaunchConfirmation {
                host_id: 1,
                session_id: 44,
            }
        );

        // Pre-dispatch failure on a still-pending session resets to Idle and returns ID to abandon.
        assert_eq!(tracker.abandon_unlaunched_pending(44), Some(44));
        assert_eq!(tracker.pending_confirmation(), None);
        assert!(tracker.begin_staging(true));
        assert!(tracker.register_session(45));
        assert_eq!(
            tracker.handle_callback(
                45,
                InstallCallbackOutcome::PendingUserAction {
                    has_confirm_intent: true,
                }
            ),
            InstallCallbackAction::LaunchConfirmation {
                host_id: 1,
                session_id: 45,
            }
        );

        // Claimed session whose startActivity fails resets to Idle via fail_claimed_confirmation.
        assert!(tracker.claim_pending_confirmation(1, 45));
        assert_eq!(tracker.fail_claimed_confirmation(45), Some(45));
        assert!(tracker.begin_staging(true));
        assert!(tracker.register_session(46));
        assert_eq!(
            tracker.handle_callback(
                46,
                InstallCallbackOutcome::PendingUserAction {
                    has_confirm_intent: true,
                }
            ),
            InstallCallbackAction::LaunchConfirmation {
                host_id: 1,
                session_id: 46,
            }
        );

        // Cancel clears both active and pending confirmation cleanly.
        assert_eq!(tracker.cancel(), Some(46));
        assert_eq!(tracker.pending_confirmation(), None);
        assert!(tracker.begin_staging(true));
    }

    #[test]
    fn claim_pending_confirmation_rechecks_eligibility_and_blocks_stale_pre_dispatch_abandon() {
        let mut tracker = InstallSessionTracker::default();
        tracker.on_activity_resumed(1);
        tracker.set_prompt_eligible(1, true);
        assert!(tracker.begin_staging(true));
        assert!(tracker.register_session(88));
        assert_eq!(
            tracker.handle_callback(
                88,
                InstallCallbackOutcome::PendingUserAction {
                    has_confirm_intent: true,
                }
            ),
            InstallCallbackAction::LaunchConfirmation {
                host_id: 1,
                session_id: 88,
            }
        );

        // Entering Watch/fullscreen before main-thread execution blocks the claim and keeps it pending.
        tracker.set_prompt_eligible(1, false);
        assert!(!tracker.claim_pending_confirmation(1, 88));
        assert_eq!(tracker.pending_confirmation(), Some(88));

        // Returning to Guide replays and claims exactly once.
        assert_eq!(tracker.set_prompt_eligible(1, true), Some(88));
        assert!(tracker.claim_pending_confirmation(1, 88));
        assert!(!tracker.claim_pending_confirmation(1, 88));
        assert_eq!(tracker.pending_confirmation(), None);

        // A concurrent Finish tap whose pre-dispatch check failed after the claim must NOT abandon it.
        assert_eq!(tracker.abandon_unlaunched_pending(88), None);
        assert!(tracker.is_committed(88));
    }
}
