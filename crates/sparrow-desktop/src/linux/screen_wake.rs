//! Linux desktop idle inhibition backed by Wayland `zwp_idle_inhibit_manager_v1`
//! or X11 `MIT-SCREEN-SAVER` `Suspend`.

use std::cell::RefCell;

use gpui::Window;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use sparrow_installed_playback::{ScreenWake, ScreenWakeError};
use tokio::sync::watch;
use wayland_backend::client::ObjectId;
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_registry, wl_surface::WlSurface},
};
use wayland_protocols::wp::idle_inhibit::zv1::client::{
    zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1, zwp_idle_inhibitor_v1::ZwpIdleInhibitorV1,
};
use x11rb::connection::Connection as _;

/// Playback-side screen-wake sink shared with `PlaybackManager`.
///
/// Updates are non-blocking, idempotent, and infallible so missing desktop
/// idle-inhibit services never fail live playback.
pub(super) struct DesktopScreenWake {
    active: watch::Sender<bool>,
}

impl Default for DesktopScreenWake {
    fn default() -> Self {
        let (active, _) = watch::channel(false);
        Self { active }
    }
}

impl DesktopScreenWake {
    pub(super) fn subscribe(&self) -> watch::Receiver<bool> {
        self.active.subscribe()
    }
}

impl ScreenWake for DesktopScreenWake {
    fn set_active(&self, active: bool) -> Result<(), ScreenWakeError> {
        self.active.send_if_modified(|current| {
            if *current == active {
                return false;
            }
            *current = active;
            true
        });
        Ok(())
    }
}

/// Main-thread owner of the window's idle inhibitor.
///
/// Call [`Self::teardown`] synchronously on window close and app quit before
/// GPUI drops its `Window` and display connection so borrowed Wayland handles
/// are never accessed after release.
pub(super) struct ScreenWakeController {
    surface_scoped: bool,
    state: RefCell<ControllerState>,
}

struct ControllerState {
    policy: ScreenWakePolicy,
    backend: Option<DesktopInhibitor>,
}

impl Drop for ControllerState {
    fn drop(&mut self) {
        self.teardown();
    }
}

impl ControllerState {
    fn reconcile(&mut self) {
        let Some(next) = self.policy.next_transition() else {
            return;
        };
        if let Some(backend) = &mut self.backend {
            let applied = backend.set_inhibited(next);
            self.policy.record_applied(applied);
        }
    }

    fn teardown(&mut self) {
        if let Some(mut backend) = self.backend.take() {
            backend.teardown(self.policy.inhibited());
        }
        self.policy.record_applied(false);
    }
}

impl ScreenWakeController {
    pub(super) fn for_window(window: &Window) -> Option<Self> {
        let backend = DesktopInhibitor::for_window(window)?;
        let surface_scoped = backend.surface_scoped();
        Some(Self {
            surface_scoped,
            state: RefCell::new(ControllerState {
                policy: ScreenWakePolicy::new(surface_scoped, window.is_visible()),
                backend: Some(backend),
            }),
        })
    }

    /// Whether the display server already scopes inhibition to surface visibility.
    pub(super) fn surface_scoped(&self) -> bool {
        self.surface_scoped
    }

    pub(super) fn set_playback_active(&self, active: bool) {
        let mut state = self.state.borrow_mut();
        state.policy.set_playback_active(active);
        state.reconcile();
    }

    pub(super) fn set_window_visible(&self, visible: bool) {
        let mut state = self.state.borrow_mut();
        state.policy.set_window_visible(visible);
        state.reconcile();
    }

    /// Idempotently releases any active inhibitor and drops borrowed display handles.
    pub(super) fn teardown(&self) {
        self.state.borrow_mut().teardown();
    }
}

/// Pure inhibition state machine shared by surface-scoped (Wayland) and
/// connection-scoped (X11) desktop backends.
struct ScreenWakePolicy {
    surface_scoped: bool,
    playback_active: bool,
    window_visible: bool,
    inhibited: bool,
}

impl ScreenWakePolicy {
    fn new(surface_scoped: bool, window_visible: bool) -> Self {
        Self {
            surface_scoped,
            playback_active: false,
            window_visible,
            inhibited: false,
        }
    }

    fn desired(&self) -> bool {
        if self.surface_scoped {
            self.playback_active
        } else {
            self.playback_active && self.window_visible
        }
    }

    fn next_transition(&self) -> Option<bool> {
        let next = self.desired();
        (next != self.inhibited).then_some(next)
    }

    fn set_playback_active(&mut self, active: bool) {
        self.playback_active = active;
    }

    fn set_window_visible(&mut self, visible: bool) {
        self.window_visible = visible;
    }

    fn record_applied(&mut self, inhibited: bool) {
        self.inhibited = inhibited;
    }

    fn inhibited(&self) -> bool {
        self.inhibited
    }
}

enum DesktopInhibitor {
    Wayland(Box<WaylandIdleInhibitor>),
    X11(Box<X11ScreenSaverInhibitor>),
}

impl DesktopInhibitor {
    fn for_window(window: &Window) -> Option<Self> {
        let display = HasDisplayHandle::display_handle(window).ok()?;
        match display.as_raw() {
            RawDisplayHandle::Wayland(wayland) => {
                WaylandIdleInhibitor::for_window(wayland.display.as_ptr(), window)
                    .map(|inhibitor| Self::Wayland(Box::new(inhibitor)))
            }
            RawDisplayHandle::Xcb(_) | RawDisplayHandle::Xlib(_) => {
                X11ScreenSaverInhibitor::connect().map(|inhibitor| Self::X11(Box::new(inhibitor)))
            }
            _ => None,
        }
    }

    fn surface_scoped(&self) -> bool {
        matches!(self, Self::Wayland(_))
    }

    fn set_inhibited(&mut self, active: bool) -> bool {
        match self {
            Self::Wayland(inhibitor) => inhibitor.set_inhibited(active),
            Self::X11(inhibitor) => inhibitor.set_inhibited(active),
        }
    }

    fn teardown(&mut self, was_inhibited: bool) {
        match self {
            Self::Wayland(inhibitor) => inhibitor.teardown(),
            Self::X11(inhibitor) => inhibitor.teardown(was_inhibited),
        }
    }
}

struct WaylandState;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for WaylandState {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

wayland_client::delegate_noop!(WaylandState: ignore ZwpIdleInhibitManagerV1);
wayland_client::delegate_noop!(WaylandState: ignore ZwpIdleInhibitorV1);

struct WaylandIdleInhibitor {
    conn: Connection,
    queue: EventQueue<WaylandState>,
    manager: ZwpIdleInhibitManagerV1,
    surface: WlSurface,
    inhibitor: Option<ZwpIdleInhibitorV1>,
}

impl WaylandIdleInhibitor {
    fn for_window(display_ptr: *mut std::ffi::c_void, window: &Window) -> Option<Self> {
        let handle = HasWindowHandle::window_handle(window).ok()?;
        let RawWindowHandle::Wayland(wayland) = handle.as_raw() else {
            return None;
        };
        // SAFETY: `display_ptr` and `wayland.surface` come from GPUI's live
        // `WaylandWindow` (one surface for its entire lifetime). `from_foreign_display`
        // leaves display ownership with GPUI (`owns_display = false`) and creates an
        // isolated `wl_event_queue`. Dropping `WlSurface` does not send `destroy`.
        // `ScreenWakeController::teardown` drops this inhibitor synchronously on
        // window close and app quit before GPUI tears down the window and display.
        let backend = unsafe {
            wayland_backend::sys::client::Backend::from_foreign_display(display_ptr.cast())
        };
        let conn = Connection::from_backend(backend);
        let (globals, queue) = registry_queue_init::<WaylandState>(&conn).ok()?;
        let manager = globals.bind::<ZwpIdleInhibitManagerV1, _, _>(&queue.handle(), 1..=1, ());
        // Stop receiving global updates where the compositor supports `wl_fixes`.
        globals.destroy();
        let _ = conn.flush();
        let manager = manager.ok()?;
        let surface_id =
            unsafe { ObjectId::from_ptr(WlSurface::interface(), wayland.surface.as_ptr().cast()) }
                .ok()?;
        let surface = WlSurface::from_id(&conn, surface_id).ok()?;
        Some(Self {
            conn,
            queue,
            manager,
            surface,
            inhibitor: None,
        })
    }

    fn set_inhibited(&mut self, active: bool) -> bool {
        // Drain any pending registry events on compositors without `wl_fixes`.
        let _ = self.queue.dispatch_pending(&mut WaylandState);
        if active {
            if self.inhibitor.is_none() {
                let inhibitor =
                    self.manager
                        .create_inhibitor(&self.surface, &self.queue.handle(), ());
                let _ = self.conn.flush();
                self.inhibitor = Some(inhibitor);
            }
            true
        } else {
            if let Some(inhibitor) = self.inhibitor.take() {
                inhibitor.destroy();
                let _ = self.conn.flush();
            }
            false
        }
    }

    fn teardown(&mut self) {
        if let Some(inhibitor) = self.inhibitor.take() {
            inhibitor.destroy();
        }
        self.manager.destroy();
        let _ = self.conn.flush();
    }
}

struct X11ScreenSaverInhibitor {
    conn: x11rb::rust_connection::RustConnection,
}

impl X11ScreenSaverInhibitor {
    fn connect() -> Option<Self> {
        let (conn, _) = x11rb::connect(None).ok()?;
        let reply = x11rb::protocol::screensaver::query_version(&conn, 1, 1)
            .ok()?
            .reply()
            .ok()?;
        let supports_suspend = reply.server_major_version > 1
            || (reply.server_major_version == 1 && reply.server_minor_version >= 1);
        supports_suspend.then_some(Self { conn })
    }

    fn set_inhibited(&mut self, active: bool) -> bool {
        if x11rb::protocol::screensaver::suspend(&self.conn, u32::from(active)).is_ok()
            && self.conn.flush().is_ok()
        {
            active
        } else {
            !active
        }
    }

    fn teardown(&mut self, was_inhibited: bool) {
        if was_inhibited {
            let _ = self.set_inhibited(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_wake_coalesces_duplicate_active_updates() {
        let wake = DesktopScreenWake::default();
        let mut rx = wake.subscribe();
        assert!(!*rx.borrow_and_update());

        assert!(wake.set_active(false).is_ok());
        assert!(!rx.has_changed().unwrap());

        assert!(wake.set_active(true).is_ok());
        assert!(rx.has_changed().unwrap());
        assert!(*rx.borrow_and_update());

        assert!(wake.set_active(true).is_ok());
        assert!(!rx.has_changed().unwrap());

        assert!(wake.set_active(false).is_ok());
        assert!(rx.has_changed().unwrap());
        assert!(!*rx.borrow_and_update());
    }

    #[test]
    fn surface_scoped_policy_follows_playback_regardless_of_window_visibility() {
        let mut policy = ScreenWakePolicy::new(true, true);
        assert_eq!(policy.next_transition(), None);

        policy.set_playback_active(true);
        assert_eq!(policy.next_transition(), Some(true));
        policy.record_applied(true);
        assert_eq!(policy.next_transition(), None);

        policy.set_window_visible(false);
        assert_eq!(policy.next_transition(), None);

        policy.set_playback_active(false);
        assert_eq!(policy.next_transition(), Some(false));
        policy.record_applied(false);
        assert_eq!(policy.next_transition(), None);
    }

    #[test]
    fn global_policy_gates_inhibition_on_window_visibility() {
        let mut policy = ScreenWakePolicy::new(false, false);

        policy.set_playback_active(true);
        assert_eq!(policy.next_transition(), None);

        policy.set_window_visible(true);
        assert_eq!(policy.next_transition(), Some(true));
        policy.record_applied(true);

        policy.set_window_visible(false);
        assert_eq!(policy.next_transition(), Some(false));
        policy.record_applied(false);

        policy.set_window_visible(true);
        assert_eq!(policy.next_transition(), Some(true));
        policy.record_applied(true);

        policy.set_playback_active(false);
        assert_eq!(policy.next_transition(), Some(false));
        policy.record_applied(false);
        assert_eq!(policy.next_transition(), None);
    }

    #[test]
    fn failed_acquire_keeps_transition_pending_for_retry() {
        let mut policy = ScreenWakePolicy::new(true, true);
        policy.set_playback_active(true);
        assert_eq!(policy.next_transition(), Some(true));
        policy.record_applied(false);

        assert_eq!(policy.next_transition(), Some(true));
        policy.record_applied(true);
        assert_eq!(policy.next_transition(), None);
    }
}
