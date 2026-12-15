use crate::{
    guide_surface::{Message, Sender},
    guide_view::channel_icon::family_icon,
};
use rune::{Pixels, time::now};
use sparrow_channel_icons::{
    DecodedChannelIcon,
    cache::{IconCache, RequestId},
};
use sparrow_core::ChannelIcon;
use sparrow_guide_session::{
    FormFactor,
    catalog::Catalog,
    channel_icons::{self, AbortOnDrop},
};
use sparrow_tv_guide::guide_screen::GuideScreen;
use std::{collections::HashMap, sync::Arc, time::Duration};

pub(crate) struct IconImage {
    pub pixels: Pixels,
    pub tint: Option<f32>,
    pub source: (u32, u32),
    bytes: usize,
}

impl IconImage {
    fn new(decoded: DecodedChannelIcon) -> Option<Self> {
        let source = decoded.source_dimensions();
        let (w, h, mut rgba) = decoded.into_bgra();
        let tint = dominant_hue(&rgba);
        for pixel in rgba.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        let bytes = rgba.capacity() + rgba.len();
        Some(Self {
            tint,
            pixels: Pixels::from_rgba(w, h, rgba),
            bytes,
            source,
        })
    }

    fn charged(self) -> (Self, usize) {
        let bytes = self.bytes;
        (self, bytes)
    }
}

pub(crate) enum Completion {
    Disk(RequestId, Option<(IconImage, bool)>),
    Network(RequestId, Option<IconImage>),
}

pub(crate) struct ChannelIcons {
    cache: IconCache<IconImage>,
    requests: HashMap<RequestId, AbortOnDrop>,
}

impl ChannelIcons {
    pub fn new() -> Self {
        Self {
            cache: IconCache::with_limits(channel_icons::limits(FormFactor::Desktop).0),
            requests: HashMap::new(),
        }
    }

    pub fn get(&self, icon: &ChannelIcon) -> Option<&IconImage> {
        self.cache.get(icon.as_str())
    }

    pub fn pending(&self) -> bool {
        !self.requests.is_empty()
    }

    pub fn hide(&mut self) {
        self.cache.hide();
        self.requests.clear();
    }

    pub fn reset(&mut self) {
        self.cache.reset_generation();
        self.requests.clear();
    }

    pub fn navigate(&mut self) {
        self.cache.note_navigation(now());
    }

    pub fn reconcile(
        &mut self,
        screen: &GuideScreen,
        search: Vec<&ChannelIcon>,
        catalog: &Catalog,
        sender: &Sender,
    ) {
        let locations = search
            .into_iter()
            .chain(
                screen.families()[screen.visible_families(1)]
                    .iter()
                    .filter_map(family_icon),
            )
            .chain(screen.preview_family().and_then(family_icon))
            .map(ChannelIcon::as_str);
        for id in self.cache.reconcile(locations, now()) {
            self.requests.remove(&id);
        }
        if let (Some(disk), Some(rt)) = (catalog.icon_cache(), catalog.runtime()) {
            for location in self.cache.disk_candidates().collect::<Vec<_>>() {
                let disk = Arc::clone(&disk);
                let sender = sender.clone();
                let id = self.cache.begin_disk_read(Arc::clone(&location));
                let task = rt.spawn_blocking(move || {
                    let hit = disk
                        .load(&location)
                        .and_then(|hit| Some((IconImage::new(hit.icon)?, hit.stale)));
                    sender.send(Message::Icon(Completion::Disk(id, hit)));
                });
                self.requests.insert(id, AbortOnDrop(task.abort_handle()));
            }
        }
        self.admit(catalog, sender);
    }

    pub fn admit(&mut self, catalog: &Catalog, sender: &Sender) -> Option<Duration> {
        let rt = catalog.runtime()?;
        let at = now();
        for request in self.cache.admit(at) {
            let id = request.id();
            let sender = sender.clone();
            let disk = catalog.icon_cache();
            let task = rt.spawn(async move {
                let image = channel_icons::load(IconImage::new, disk, request.location()).await;
                sender.send(Message::Icon(Completion::Network(id, image)));
            });
            self.requests.insert(id, AbortOnDrop(task.abort_handle()));
        }
        self.cache
            .deferred_admission(at)
            .map(|due| due.saturating_duration_since(at))
    }

    pub fn apply(&mut self, result: Completion) -> bool {
        let at = now();
        match result {
            Completion::Network(id, image) => {
                self.requests.remove(&id);
                self.cache.complete(id, image.map(IconImage::charged), at).0
            }
            Completion::Disk(id, hit) => {
                self.requests.remove(&id);
                self.cache
                    .complete_disk_read(id, hit.map(|(i, stale)| (i.charged(), stale)), at)
                    .0
            }
        }
    }
}

fn dominant_hue(bgra: &[u8]) -> Option<f32> {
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
