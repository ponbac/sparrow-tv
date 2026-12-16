use super::{Deadline, Guide, Message, due};
use rune::Tx;
use sparrow_guide_session::UpdateSnapshot;

#[derive(Default)]
pub(super) struct Desktop {
    update: Option<Box<dyn Fn(UpdateCommand)>>,
    startup: Deadline<()>,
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
    Wake(bool),
    Quit,
}

impl std::fmt::Debug for Event {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Intent(_) => "Intent",
            Self::Update(_) => "Update",
            Self::Wake(_) => "Wake",
            Self::Quit => "Quit",
        })
    }
}

impl Guide {
    pub fn attach_desktop(
        &mut self,
        snapshot: UpdateSnapshot,
        update: impl Fn(UpdateCommand) + 'static,
    ) -> impl Fn(Event) + Send + 'static {
        self.set_update_snapshot(snapshot);
        self.desktop.update = Some(Box::new(update));
        let sender = self.sender.clone();
        move |event| sender.send(Message::Desktop(event))
    }

    pub(super) fn schedule_update(&mut self, clock: f64) {
        self.desktop.startup = self
            .activation
            .filter(|_| self.update.enabled())
            .map(|_| ((), clock + 2.5));
    }

    pub(super) fn update_command(&self, command: UpdateCommand) -> bool {
        let Some(send) = &self.desktop.update else {
            return false;
        };
        send(command);
        true
    }

    pub(super) fn poll_desktop(&mut self, clock: f64, was_fullscreen: bool, tx: &mut Tx) {
        if due(&mut self.desktop.startup, clock, tx).is_some() && self.update.enabled() {
            self.update_command(UpdateCommand::Check { manual: false });
        }
        if self.fullscreen() != was_fullscreen {
            tx.set_full_screen(self.fullscreen());
        }
        if self.fullscreen() || was_fullscreen {
            let hidden = self.fullscreen()
                && self.desktop.focused
                && tx.is_hovered("player-fullscreen")
                && self.player_cursor_idle();
            tx.set_cursor(hidden.then_some(rune::Cursor::Hidden));
        }
    }

    pub(super) fn desktop_event(&mut self, event: Event, tx: &mut Tx) -> bool {
        match event {
            Event::Quit => tx.quit(),
            Event::Wake(active) => tx.set_keep_awake(active),
            Event::Update(update) => return self.set_update_snapshot(update),
            Event::Intent(apply) => apply(self),
        }
        false
    }
}
