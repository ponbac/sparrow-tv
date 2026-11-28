use std::{future::Future, sync::Arc};

use tokio::sync::{Mutex, OwnedMutexGuard};

use crate::PlaybackManagerError;

use super::{AndroidPlaybackError, AndroidPlaybackIdentity};

/// Serializes changes to the Rust transport and its Android presentation.
///
/// Callbacks are invoked under an async permit. Presentation callbacks must
/// settle only after the host acknowledges their work. Keep the executor alive
/// through presentation shutdown and drain admitted work before reusing the
/// gate on another executor.
#[derive(Default)]
pub struct AndroidPresentationGate {
    operation: Arc<Mutex<()>>,
}

impl AndroidPresentationGate {
    pub(crate) async fn validate_then_start<Validate, Start>(
        &self,
        identity: AndroidPlaybackIdentity,
        validate_transport: impl FnOnce(AndroidPlaybackIdentity) -> Validate,
        start_presentation: impl FnOnce(AndroidPlaybackIdentity) -> Start + Send + 'static,
    ) -> Result<(), PlaybackManagerError>
    where
        Validate: Future<Output = Result<(), PlaybackManagerError>>,
        Start: Future<Output = Result<(), AndroidPlaybackError>> + Send + 'static,
    {
        let permit = Arc::clone(&self.operation).lock_owned().await;
        validate_transport(identity.clone()).await?;
        run_presentation(permit, move || start_presentation(identity)).await
    }

    pub async fn presentation_call<Output, Operation>(
        &self,
        operation: impl FnOnce() -> Operation + Send + 'static,
    ) -> Result<Output, PlaybackManagerError>
    where
        Output: Send + 'static,
        Operation: Future<Output = Result<Output, AndroidPlaybackError>> + Send + 'static,
    {
        let permit = Arc::clone(&self.operation).lock_owned().await;
        run_presentation(permit, operation).await
    }

    pub async fn transport_transition<Output, Transition>(
        &self,
        transition: impl FnOnce() -> Transition,
    ) -> Result<Output, PlaybackManagerError>
    where
        Transition: Future<Output = Result<Output, PlaybackManagerError>>,
    {
        let _permit = Arc::clone(&self.operation).lock_owned().await;
        transition().await
    }

    pub async fn stop_after_transport<Transport, Presentation>(
        &self,
        stop_transport: impl FnOnce() -> Transport + Send + 'static,
        stop_presentation: impl FnOnce() -> Presentation + Send + 'static,
    ) -> Result<(), PlaybackManagerError>
    where
        Transport: Future<Output = Result<(), PlaybackManagerError>> + Send + 'static,
        Presentation: Future<Output = Result<(), AndroidPlaybackError>> + Send + 'static,
    {
        let permit = Arc::clone(&self.operation).lock_owned().await;
        run_cleanup(permit, stop_transport, stop_presentation).await
    }
}

/// Once a presentation operation starts, a cancelled caller must not release
/// the permit ahead of its acknowledgement.
async fn run_presentation<Output, Operation>(
    permit: OwnedMutexGuard<()>,
    operation: impl FnOnce() -> Operation + Send + 'static,
) -> Result<Output, PlaybackManagerError>
where
    Output: Send + 'static,
    Operation: Future<Output = Result<Output, AndroidPlaybackError>> + Send + 'static,
{
    tokio::spawn(async move {
        let _permit = permit;
        operation()
            .await
            .map_err(|_| PlaybackManagerError::Unavailable)
    })
    .await
    .map_err(|_| PlaybackManagerError::Unavailable)?
}

/// Keeps the whole cleanup alive after the requester has been cancelled.
/// Acquiring the permit before spawning limits detached work to one operation.
async fn run_cleanup<Transport, Presentation>(
    permit: OwnedMutexGuard<()>,
    stop_transport: impl FnOnce() -> Transport + Send + 'static,
    stop_presentation: impl FnOnce() -> Presentation + Send + 'static,
) -> Result<(), PlaybackManagerError>
where
    Transport: Future<Output = Result<(), PlaybackManagerError>> + Send + 'static,
    Presentation: Future<Output = Result<(), AndroidPlaybackError>> + Send + 'static,
{
    tokio::spawn(async move {
        let _permit = permit;
        let transport_result = stop_transport().await;
        let presentation_result = stop_presentation().await;

        // Always attempt presentation cleanup. The transport failure wins
        // when both steps return an error.
        transport_result?;
        presentation_result.map_err(|_| PlaybackManagerError::Unavailable)
    })
    .await
    .map_err(|_| PlaybackManagerError::Unavailable)?
}

#[cfg(test)]
mod tests;
