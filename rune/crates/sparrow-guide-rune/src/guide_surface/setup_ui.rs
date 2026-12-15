use super::Guide;
use rune::{Key, Tx};
use sparrow_core::CatalogStatus;
use sparrow_tv_guide::{
    now_focus::Direction,
    setup::{CatalogProgress, SetupAction, SetupControl, SetupKey, SetupStep},
};

impl Guide {
    pub(super) fn setup_catalog(&mut self, status: &CatalogStatus) {
        let progress = CatalogProgress::from_status(status);
        if let Some(setup) = &mut self.setup {
            setup.catalog(progress);
        } else if let Some(setup) = self.setup_gate.observe(progress) {
            let seed = setup.field().is_some();
            self.setup = Some(setup);
            if seed {
                self.seed_setup();
            }
        }
    }
    pub(super) fn setup_key(&mut self, key: &Key, tx: &mut Tx) -> bool {
        let draft = self.source.draft();
        let Some(setup) = &mut self.setup else {
            return false;
        };
        let before = (setup.focus(), setup.step());
        let action = match key {
            Key::Escape if !tx.key_repeat() => setup.back(draft),
            Key::Enter if !tx.key_repeat() => setup.press(SetupKey::Activate, draft),
            key => {
                let direction = match key {
                    Key::Up => Direction::Up,
                    Key::Down => Direction::Down,
                    Key::Left => Direction::Left,
                    Key::Right => Direction::Right,
                    _ => return false,
                };
                setup.press(SetupKey::Arrow(direction), draft)
            }
        };
        let changed =
            before != (setup.focus(), setup.step()) || !matches!(action, SetupAction::None);
        if changed {
            self.setup_action(action, tx);
        }
        changed
    }
    pub(crate) fn setup_click(&mut self, control: SetupControl, tx: &mut Tx) {
        if self.source.editor.is_some() {
            self.finish_edit(false, tx);
        }
        let draft = self.source.draft();
        if let Some(setup) = &mut self.setup
            && setup.set_focus(control, draft)
        {
            let action = setup.press(SetupKey::Activate, draft);
            self.setup_action(action, tx);
        }
    }
    fn setup_action(&mut self, action: SetupAction, tx: &mut Tx) {
        match action {
            SetupAction::None => {}
            SetupAction::Edit(field) => self.source_edit(field, tx),
            SetupAction::Clear(field) => {
                self.source.field(field).clear();
                self.setup.as_mut().unwrap().field_cleared(field);
            }
            SetupAction::Save { include_epg } => self.save_sources(include_epg),
            SetupAction::Retry => self.retry_setup(),
            SetupAction::ChangeSources => {
                self.setup
                    .as_mut()
                    .unwrap()
                    .change_sources(Default::default());
                self.seed_setup();
            }
            SetupAction::OpenGuide => {
                self.setup = None;
                self.close_sources(tx);
                return;
            }
            SetupAction::Exit => tx.close_window(),
        }
        self.sync(tx.clock());
    }
}
pub(super) const fn step_name(step: SetupStep) -> &'static str {
    match step {
        SetupStep::Channels => "Channels",
        SetupStep::Guide => "Guide",
        SetupStep::Loading => "Loading",
        SetupStep::Failed(_) => "Failed",
        SetupStep::Found => "Found",
    }
}

pub(super) const fn control_name(control: SetupControl) -> &'static str {
    match control {
        SetupControl::Field => "Field",
        SetupControl::Clear => "Clear",
        SetupControl::Next => "Next",
        SetupControl::Skip => "Skip",
        SetupControl::Load => "Load",
        SetupControl::TryAgain => "TryAgain",
        SetupControl::ChangeSources => "ChangeSources",
        SetupControl::OpenGuide => "OpenGuide",
    }
}

impl Guide {
    pub(crate) fn start_count(&mut self, total: u64, tx: &mut Tx) {
        self.count_text.set_instant("0");
        self.count = Some(((total, tx.clock()), tx.clock()));
        self.tick_count(tx.clock(), tx);
    }
    pub(super) fn tick_count(&mut self, clock: f64, tx: &mut Tx) {
        if self.setup.as_ref().and_then(|s| s.summary()).is_none() {
            self.count = None;
        }
        if let Some((total, start)) = super::due(&mut self.count, clock, tx) {
            let t = ((clock - start) / 1.2).min(1.);
            let shown = (total as f64 * (1. - (1. - t).powi(5))).round() as u64;
            self.count_text.set_instant(shown.to_string());
            if shown < total {
                self.count = Some(((total, start), clock + 1. / 30.));
                super::due(&mut self.count, clock, tx);
            }
        }
    }
}
