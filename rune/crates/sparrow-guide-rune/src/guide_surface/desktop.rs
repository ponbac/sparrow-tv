use super::{AbortOnDrop, Deadline, Guide, Message, due};
use rune::Tx;
use sparrow_desktop_host::{agent_control::Intent, updater::DesktopUpdater};
use sparrow_guide_session::UpdateSnapshot;
use sparrow_installed_playback::tv::TvPlaybackCommand;
use tokio::sync::{mpsc, watch};

#[derive(Default)]
pub(super) struct Desktop {
    updater: Option<DesktopUpdater>,
    update: UpdateSnapshot,
    startup: Deadline<()>,
    pub(super) fullscreen: bool,
}

pub(crate) enum Event {
    Intent(Intent),
    Update(UpdateSnapshot),
    Wake(bool),
    Quit,
}

impl Desktop {
    pub(super) fn activation(&mut self, activation: Option<u64>, clock: f64) {
        self.startup = activation
            .filter(|_| self.update.enabled())
            .map(|_| ((), clock + 2.5));
    }
}

impl Guide {
    pub fn attach_desktop(
        &mut self,
        updater: DesktopUpdater,
        mut updates: mpsc::UnboundedReceiver<UpdateSnapshot>,
        mut intents: mpsc::Receiver<Intent>,
        mut wake: watch::Receiver<bool>,
        mut quit: mpsc::UnboundedReceiver<()>,
    ) {
        let Some(rt) = self.catalog.runtime() else {
            return;
        };
        self.desktop.update = updater.snapshot();
        self.desktop.updater = Some(updater);
        let sender = self.sender.clone();
        self.observers.push(AbortOnDrop(
            rt.spawn(async move {
                sender.send(Message::Desktop(Event::Wake(*wake.borrow_and_update())));
                loop {
                    let event = tokio::select! {
                        Some(intent) = intents.recv() => Event::Intent(intent),
                        Some(update) = updates.recv() => Event::Update(update),
                        Some(()) = quit.recv() => Event::Quit,
                        Ok(()) = wake.changed() => Event::Wake(*wake.borrow_and_update()),
                        else => break,
                    };
                    sender.send(Message::Desktop(event));
                }
            })
            .abort_handle(),
        ));
    }

    pub(crate) fn fullscreen(&self) -> bool {
        self.desktop.fullscreen
    }

    /// Called by the fullscreen idle deadline. Pointer motion restores the normal cursor.
    pub fn hide_cursor(&self, tx: &mut Tx) {
        if self.desktop.fullscreen {
            tx.set_cursor(Some(rune::Cursor::Hidden));
        }
    }

    pub fn updater(&self) -> Option<&DesktopUpdater> {
        self.desktop.updater.as_ref()
    }
    pub fn update(&self) -> &UpdateSnapshot {
        &self.desktop.update
    }

    pub(super) fn poll_desktop(&mut self, clock: f64, was_fullscreen: bool, tx: &mut Tx) {
        if due(&mut self.desktop.startup, clock, tx).is_some()
            && let Some(updater) = self.updater()
        {
            updater.check_for_update(false);
        }
        if self.desktop.fullscreen != was_fullscreen {
            tx.set_full_screen(self.desktop.fullscreen);
            if !self.desktop.fullscreen {
                tx.set_cursor(None);
            }
        }
    }

    pub(super) fn desktop_event(&mut self, event: Event, tx: &mut Tx) -> bool {
        match event {
            Event::Quit => tx.quit(),
            Event::Wake(active) => tx.set_keep_awake(active),
            Event::Update(update) => {
                if update.revision > self.desktop.update.revision {
                    self.desktop.update = update;
                    return true;
                }
            }
            Event::Intent(intent) => intent.commit(|command| self.external_playback(command)),
        }
        false
    }

    pub(super) fn external_playback(&mut self, command: TvPlaybackCommand) -> bool {
        if matches!(command, TvPlaybackCommand::Tune { .. }) && self.activation.is_none() {
            return false;
        }
        if self.send_command(command) {
            self.tune_revision = self.tune_revision.wrapping_add(1);
            return true;
        }
        false
    }
    pub(super) fn send_command(&self, command: TvPlaybackCommand) -> bool {
        self.catalog
            .runner()
            .is_some_and(|runner| runner.commands().try_send(command).is_ok())
    }
}
