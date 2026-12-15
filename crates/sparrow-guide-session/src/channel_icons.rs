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
/// Alpha and chroma weight the hue histogram so transparent padding and white
/// lettering cannot outvote the coloured part of a Channel Icon.
pub fn dominant_hue(bgra: &[u8]) -> Option<f32> {
    let mut bins = [(0_f32, 0_f32); 24];
    let mut coverage = 0.;
    let mut chroma_sum = 0.;
    for &[b, g, r, a] in bgra.as_chunks::<4>().0 {
        let alpha = f32::from(a) / 255.;
        coverage += alpha;
        let chroma = f32::from(r.max(g).max(b) - r.min(g).min(b)) / 255.;
        if alpha == 0. || chroma < 0.12 {
            continue;
        }
        let [r, g, b] = [r, g, b].map(|v| f32::from(v) / 255.);
        let max = r.max(g).max(b);
        let lightness = (max + r.min(g).min(b)) * 0.5;
        let hue = if max == r {
            ((g - b) / chroma).rem_euclid(6.)
        } else if max == g {
            2. + (b - r) / chroma
        } else {
            4. + (r - g) / chroma
        } / 6.;
        if !(0.08..=0.92).contains(&lightness) {
            continue;
        }
        let weight = alpha * chroma;
        chroma_sum += weight;
        let index = (hue * bins.len() as f32) as usize % bins.len();
        bins[index].0 += weight;
        bins[index].1 += weight * hue;
    }
    if coverage == 0. || chroma_sum < 0.12 * coverage {
        return None;
    }
    let (weight, sum) = bins.into_iter().max_by(|a, b| a.0.total_cmp(&b.0))?;
    Some(sum / weight)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tint_ignores_transparent_and_neutral_pixels_and_reads_bgra() {
        assert_eq!(dominant_hue(&[255, 0, 0, 0, 200, 200, 200, 255]), None);
        let hue = dominant_hue(&[255, 0, 0, 255, 255, 0, 0, 255, 0, 0, 255, 255]).unwrap();
        assert!((hue - 2. / 3.).abs() < 0.001);
    }
}
