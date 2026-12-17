use super::{Deadline, Guide, Message, due};
use rune::Tx;
use sparrow_guide_session::UpdateSnapshot;

#[derive(Default)]
pub(super) struct Host {
    update: Option<Box<dyn Fn(UpdateCommand)>>,
    startup: Deadline<()>,
    last_eligible: Option<bool>,
    install_prompt: Option<Box<dyn Fn(bool)>>,
    pub(super) focused: bool,
}

#[derive(Debug)]
pub enum UpdateCommand {
    Check { manual: bool },
    Start,
    Cancel,
    Finish,
}

pub enum Event {
    Intent(Box<dyn FnOnce(&mut Guide) + Send>),
    Update(UpdateSnapshot),
    RefreshInstallPrompt,
    Wake(bool),
    /// Android's Rune view has shown its first frame.
    FirstFrame,
    /// Another window has the keys. Rune says so only once the app is paused,
    /// which a system window over it may never do.
    KeysLeft,
    Quit,
}

impl std::fmt::Debug for Event {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Intent(_) => "Intent",
            Self::Update(_) => "Update",
            Self::RefreshInstallPrompt => "RefreshInstallPrompt",
            Self::Wake(_) => "Wake",
            Self::FirstFrame => "FirstFrame",
            Self::KeysLeft => "KeysLeft",
            Self::Quit => "Quit",
        })
    }
}

impl Guide {
    pub fn attach_host(
        &mut self,
        snapshot: UpdateSnapshot,
        update: impl Fn(UpdateCommand) + 'static,
    ) -> impl Fn(Event) + Send + 'static {
        self.set_update_snapshot(snapshot);
        self.host.update = Some(Box::new(update));
        let sender = self.sender.clone();
        move |event| sender.send(Message::Host(event))
    }

    /// Android resets permission to show a pending install confirmation on each resume.
    pub fn on_install_prompt(&mut self, notify: impl Fn(bool) + 'static) {
        self.host.install_prompt = Some(Box::new(notify));
    }

    pub(super) fn schedule_update(&mut self, clock: f64) {
        self.host.startup = self
            .activation
            .filter(|_| self.update.enabled())
            .map(|_| ((), clock + 2.5));
    }

    pub(super) fn update_command(&self, command: UpdateCommand) -> bool {
        let Some(send) = &self.host.update else {
            return false;
        };
        send(command);
        true
    }

    pub(super) fn poll_host(&mut self, clock: f64, was_fullscreen: bool, tx: &mut Tx) {
        if due(&mut self.host.startup, clock, tx).is_some() && self.update.enabled() {
            self.update_command(UpdateCommand::Check { manual: false });
        }
        if let Some(notify) = &self.host.install_prompt {
            let watch = self.pocket_mode(self.layout.profile)
                == crate::guide_view::layout::PocketMode::Watch;
            let eligible =
                self.activation.is_some() && self.setup.is_none() && !self.fullscreen() && !watch;
            if self.host.last_eligible != Some(eligible) {
                self.host.last_eligible = Some(eligible);
                notify(eligible);
            }
        }
        // A new Activity can open on a player that is already fullscreen.
        if self.fullscreen() != self.pocket.immersed
            && let Some(apply) = &self.pocket.immersive
        {
            apply(self.fullscreen());
            self.pocket.immersed = self.fullscreen();
        }
        if self.form != sparrow_guide_session::FormFactor::Desktop {
            return;
        }
        if self.fullscreen() || was_fullscreen {
            let hidden = self.fullscreen()
                && self.host.focused
                && tx.is_hovered("player-fullscreen")
                && self.player_cursor_idle();
            tx.set_cursor(hidden.then_some(rune::Cursor::Hidden));
        }
    }

    pub(super) fn host_event(&mut self, event: Event, tx: &mut Tx) -> bool {
        match event {
            Event::RefreshInstallPrompt => self.host.last_eligible = None,
            Event::Quit => tx.quit(),
            Event::Wake(active) => tx.set_keep_awake(active),
            Event::FirstFrame => self.first_frame_shown(tx),
            Event::KeysLeft => self.keys_left(),
            Event::Update(update) => return self.set_update_snapshot(update),
            Event::Intent(apply) => apply(self),
        }
        false
    }
}
