//! A request beside the worker's commands, and the only ways one reaches
//! the Hub's runtime: [`Side::request`], which hands a request over in the
//! locked step that finds its slot still held, and [`Sides::beside`],
//! which hands a whole request over as it is admitted. Nothing outside
//! this module can spawn onto that runtime for one.

use std::{future::Future, sync::Arc, time::Instant};

use sparrow_installed_catalog::HubSettings;
use tokio::{runtime::Handle, task::AbortHandle};

use crate::{Model, Shared, Sides};

/// The Hub's own runtime, as the requests beside the checks reach it: only
/// this module spawns onto it.
#[derive(Clone)]
pub(crate) struct SideRuntime(Handle);

impl SideRuntime {
    pub(crate) const fn new(runtime: Handle) -> Self {
        Self(runtime)
    }
}

/// A request beside the worker's commands, and the permit it runs under.
pub(crate) struct SideRequest<P> {
    pub(crate) id: u64,
    pub(crate) permit: P,
    abort: AbortHandle,
    /// The request it last handed to another runtime, which ends with it
    /// (see [`Side::request`]).
    handed: Option<AbortHandle>,
}

impl<P> SideRequest<P> {
    /// Ends the request, and what it handed to another runtime.
    pub(crate) fn end(self) {
        self.abort.abort();
        if let Some(handed) = self.handed {
            handed.abort();
        }
    }
}

/// The permit a request beside the checks runs under, and whether it may
/// run now.
pub(crate) trait SidePermit: Copy + Eq + Send + 'static {
    /// The one test of whether a request under this permit may run: the
    /// worker takes commands, no Save or Remove waits and the permit is
    /// the saved Hub's; for an upload, a read or a round of Follows, also
    /// that a window of the host is active and no Save press waits for its
    /// draft; for an upload or a read, also that it is under the consent
    /// in force, no change of sharing waits and no clear of Watch History
    /// is under way. A request is admitted only when it holds, and ends
    /// wherever it stops holding.
    fn may_run(self, model: &Model) -> bool;

    /// Whether a request under this permit may start now: it may run, and
    /// for an upload or a read, a check of the saved settings succeeded in
    /// this run, so no run's first request carries a viewing. A round of
    /// Follows is only asked for once one has.
    fn may_start(self, model: &Model) -> bool {
        self.may_run(model)
    }

    /// Where the model keeps the running request of this kind.
    fn slot(model: &mut Model) -> &mut Option<SideRequest<Self>>;
}

/// A running request beside the checks, as its task holds it. It frees its
/// slot however the task ends, a panic included, unless a newer request
/// took it.
pub(crate) struct Side<P: SidePermit> {
    pub(crate) shared: Arc<Shared>,
    pub(crate) id: u64,
    /// The Hub's runtime, which only [`Self::request`] hands work to.
    requests: SideRuntime,
    kind: std::marker::PhantomData<P>,
}

impl<P: SidePermit> Side<P> {
    /// Runs `step` in one locked step, only while the request still holds
    /// its slot: no press, no change of settings or sharing, no clear and
    /// no host going ended it. What the step changed is published in the same step.
    /// `None`, with nothing run, once the request has ended.
    ///
    /// Holding the slot means the permit may still run: every change that
    /// could stop it ends the request in the same locked step (see
    /// `Model::end_stale_requests`), and `Shared::publish` asserts it.
    pub(crate) fn step<R>(&self, step: impl FnOnce(&mut Model) -> R) -> Option<R> {
        let mut model = self.shared.model();
        P::slot(&mut model)
            .as_ref()
            .is_some_and(|running| running.id == self.id)
            .then(|| {
                let stepped = step(&mut model);
                self.shared.publish_changes(&model);
                stepped
            })
    }

    /// Hands `request` to the Hub's runtime in one locked step, only while
    /// the request still holds its slot, and records it there before the lock
    /// is let go: whatever ends the slot from then on ends it too, before
    /// or while it runs, so nothing is handed over for settings that were
    /// replaced or removed, or for a host that went. Returns, with what it
    /// handed over, the last successful check of the saved settings at
    /// that moment. The answer is awaited outside the lock: `None` when the
    /// request was ended unanswered. `None`, with nothing handed over, once
    /// the request has ended.
    pub(crate) fn request<T: Send + 'static, F: Future<Output = T> + Send + 'static>(
        &self,
        request: F,
    ) -> Option<(
        impl Future<Output = Option<T>> + use<P, T, F>,
        Option<Instant>,
    )> {
        let (task, contact) = self.step(|model| {
            let task = self.requests.0.spawn(request);
            if let Some(running) = P::slot(model) {
                running.handed = Some(task.abort_handle());
            }
            (task, model.settings.last_contact())
        })?;
        Some((async move { task.await.ok() }, contact))
    }

    /// The last step: frees the slot, then runs `step`.
    pub(crate) fn finish<R>(&self, step: impl FnOnce(&mut Model) -> R) -> Option<R> {
        self.step(|model| {
            *P::slot(model) = None;
            step(model)
        })
    }

    /// The Hub refused the token this request carried, which, the request
    /// still holding its slot, is the saved one: it is marked refused, as
    /// a check would mark it.
    pub(crate) fn refused(&self) -> Option<()> {
        self.finish(Model::refusal)
    }
}

impl<P: SidePermit> Drop for Side<P> {
    /// What the request handed over ends with it, however it ended.
    fn drop(&mut self) {
        let mut model = self.shared.model();
        let slot = P::slot(&mut model);
        if slot.as_ref().is_some_and(|running| running.id == self.id)
            && let Some(running) = slot.take()
        {
            running.end();
        }
    }
}

impl Sides {
    /// Starts a request beside the worker's commands on the Hub's own
    /// runtime, when `permit` may start and no request of its kind runs.
    /// It takes the saved settings in the locked step that admits it, and
    /// holds its slot until it ends. The future resolves to `None` when the
    /// request was ended unanswered: by a press, new settings, a refusal,
    /// a change of sharing, a clear, the last host going, or the Hub
    /// stopping.
    pub(crate) fn beside<P: SidePermit, T: Send + 'static, F, R>(
        &self,
        permit: P,
        run: R,
    ) -> Option<impl Future<Output = Option<T>> + Send + use<P, T, F, R>>
    where
        R: FnOnce(Side<P>, HubSettings) -> F,
        F: Future<Output = Option<T>> + Send + 'static,
    {
        self.beside_on(&self.requests.0, permit, run)
    }

    /// Starts a request beside the worker's commands as [`Self::beside`]
    /// does, on `runtime`.
    pub(crate) fn beside_on<P: SidePermit, T: Send + 'static, F, R>(
        &self,
        runtime: &Handle,
        permit: P,
        run: R,
    ) -> Option<impl Future<Output = Option<T>> + Send + use<P, T, F, R>>
    where
        R: FnOnce(Side<P>, HubSettings) -> F,
        F: Future<Output = Option<T>> + Send + 'static,
    {
        let mut model = self.shared.model();
        if P::slot(&mut model).is_some() || !permit.may_start(&model) {
            return None;
        }
        let settings = model.settings.saved_settings()?.clone();
        let id = model.next_side;
        model.next_side += 1;
        let side = Side {
            shared: Arc::clone(&self.shared),
            id,
            requests: self.requests.clone(),
            kind: std::marker::PhantomData,
        };
        let task = runtime.spawn(run(side, settings));
        *P::slot(&mut model) = Some(SideRequest {
            id,
            permit,
            abort: task.abort_handle(),
            handed: None,
        });
        Some(async move { task.await.ok().flatten() })
    }
}
