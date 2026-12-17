//! Reading the owner's Watch History from the Hub: the viewings the
//! owner's other devices sent, one page at a time.

use std::{future::Future, time::Instant};

use sparrow_core::ReceivedViewing;

use crate::{
    HubError, Model, Sides,
    pace::{Paged, Passed, ReadOutcome, ReadTicket},
    transport::{Failure, ReadAnswer, RequestError},
    upload::HistoryFailure,
};

impl Sides {
    /// One page of the owner's Watch History, after where reading stands.
    /// `None` when it was ended unanswered. Like an upload pass it starts
    /// only once a check of the saved settings has succeeded in this run,
    /// and reports the last such check as it began and as it ended.
    ///
    /// The position is taken in the locked step that dispatches the
    /// request, and the page is kept only in another that finds the read
    /// still running: a press, new settings, a change of sharing, a clear
    /// or the last host going ends it in the step that makes the change,
    /// so nothing read before the change is kept after it.
    ///
    /// Every page is kept with its cursor, though none of its records is:
    /// a record that does not parse as the Hub's schema, holds a text the
    /// outbound screen would change, is this device's own, or is kept
    /// already, is passed over. A page must move the position to one its
    /// pass has not been at when it holds records or says there are more;
    /// one that does not goes round in a cycle, fails and keeps nothing.
    /// An empty last page stays where it was asked to read after, which
    /// the Hub echoes; only one that read from the start may name any.
    /// When the Hub no longer knows the position and the ticket may
    /// forget, it is forgotten, so the next page reads from the start; the
    /// upload position is not touched. Any other answer keeps nothing, and
    /// the read stops for the caller to back off. A refused token marks the
    /// saved Hub refused.
    pub(crate) fn read(
        &self,
        ticket: ReadTicket,
    ) -> Option<impl Future<Output = Option<Passed<ReadOutcome>>> + Send + use<>> {
        let client = self.client.clone();
        self.beside(ticket.permit(), move |side, settings| async move {
            let began = side.began()?;
            let failed = |error: HubError, wait| {
                let failure = Err(HistoryFailure { wait });
                side.end(began, failure, |model| model.settings.read_failed(error))
            };
            // The dispatch. Nothing awaits between this step and the
            // request's start.
            let (after, device) =
                side.step(|model| model.settings.start_page(ticket.first()))??;
            let answer = match client.read_history(&settings, after.as_ref()).await {
                Ok(answer) => answer,
                Err(RequestError::Refused) => {
                    return side.end(began, Err(HistoryFailure { wait: None }), Model::refusal);
                }
                Err(RequestError::Failed(Failure { error, wait })) => return failed(error, wait),
            };
            let page = match answer {
                ReadAnswer::Page(page) => page,
                ReadAnswer::Unknown if ticket.may_forget() => {
                    return side.end(began, Ok(Paged::Forgot), Model::forget_read_position);
                }
                ReadAnswer::Unknown => return failed(HubError::Unexpected, None),
            };
            let strays = if !page.records.is_empty() || page.has_more {
                side.step(|model| model.settings.read_before(&page.cursor))?
            } else {
                after.as_ref().is_some_and(|after| *after != page.cursor)
            };
            if strays {
                return failed(HubError::Unexpected, None);
            }
            let received = (page.records.iter())
                .filter_map(|record| ReceivedViewing::from_page(record.get(), device.wire()))
                .collect();
            let paged = if page.has_more {
                Paged::More
            } else {
                Paged::Done
            };
            side.end(began, Ok(paged), |model| {
                model.page_read(page.cursor, received, Instant::now());
            })
        })
    }
}
