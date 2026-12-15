use crate::FormFactor;
use sparrow_channel_icons::{
    ChannelIconClient, DecodedChannelIcon,
    cache::{CacheLimits, REQUEST_LIMIT},
    disk::DiskCache,
};
use std::sync::{Arc, OnceLock};
use tokio::{
    sync::Semaphore,
    task::{AbortHandle, spawn_blocking},
};
pub fn limits(form_factor: FormFactor) -> (CacheLimits, u64, u64) {
    match form_factor {
        FormFactor::Desktop => (
            CacheLimits {
                max_bytes: 128 << 20,
                max_entries: 512,
                max_desired: 128,
            },
            14,
            30,
        ),
        FormFactor::Handheld => (
            CacheLimits {
                max_bytes: 64 << 20,
                max_entries: 256,
                max_desired: 96,
            },
            6,
            16,
        ),
        FormFactor::Television => (
            CacheLimits {
                max_bytes: 32 << 20,
                max_entries: 160,
                max_desired: 64,
            },
            4,
            12,
        ),
    }
}
pub struct AbortOnDrop(pub AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

static CLIENT: OnceLock<Option<ChannelIconClient>> = OnceLock::new();
static REQUESTS: Semaphore = Semaphore::const_new(REQUEST_LIMIT);
static DECODER: Semaphore = Semaphore::const_new(1);
pub async fn load<T: Send + 'static>(
    convert: fn(DecodedChannelIcon) -> Option<T>,
    disk: Option<Arc<DiskCache>>,
    location: &str,
) -> Option<T> {
    let request = REQUESTS.acquire().await.ok()?;
    let client = CLIENT
        .get_or_init(|| ChannelIconClient::new().ok())
        .as_ref()?;
    let encoded = client.fetch(location).await.ok()?;
    let decoder = DECODER.acquire().await.ok()?;
    let location = location.to_owned();
    let decode = spawn_blocking(move || {
        // Cancellation stops the async task immediately. A started decode
        // keeps both permits until it finishes and releases its buffers.
        let permits = (request, decoder);
        let decoded = encoded.decode().ok()?;
        let sweep = disk.filter(|disk| disk.store(&location, &decoded).unwrap_or(false));
        let image = convert(decoded);
        drop(permits);
        if let Some(disk) = sweep {
            spawn_blocking(move || disk.trim());
        }
        image
    });
    let _cancel = AbortOnDrop(decode.abort_handle());
    decode.await.ok().flatten()
}
