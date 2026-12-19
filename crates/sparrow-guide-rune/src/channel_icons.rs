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
    catalog::{Catalog, StartupIcon},
    channel_icons::{self, AbortOnDrop},
};
use sparrow_tv_guide::guide_screen::GuideScreen;
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

static NEXT_ICON_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) struct IconImage {
    pub id: u64,
    pub pixels: Pixels,
    pub tint: Option<f32>,
    pub source: (u32, u32),
    bytes: usize,
}

impl IconImage {
    fn new(decoded: DecodedChannelIcon) -> Self {
        let source = decoded.source_dimensions();
        let (w, h, mut rgba) = decoded.into_bgra();
        let tint = channel_icons::dominant_hue(&rgba, w, h);
        for pixel in rgba.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        // Charge both copies: `Pixels` keeps this buffer and Rune uploads it to the GPU.
        let (cpu, gpu) = (rgba.capacity(), rgba.len());
        let bytes = cpu + gpu;
        Self {
            id: NEXT_ICON_ID.fetch_add(1, Ordering::Relaxed),
            tint,
            pixels: Pixels::from_rgba(w, h, rgba),
            bytes,
            source,
        }
    }

    pub(crate) fn from_startup(icon: StartupIcon) -> Self {
        // Charge both copies: `Pixels` keeps this buffer and Rune uploads it to the GPU.
        let bytes = icon.rgba.capacity() + icon.rgba.len();
        Self {
            id: NEXT_ICON_ID.fetch_add(1, Ordering::Relaxed),
            tint: icon.tint,
            pixels: Pixels::from_rgba(icon.width, icon.height, icon.rgba),
            bytes,
            source: icon.source,
        }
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
    pub fn new(form: FormFactor) -> Self {
        Self {
            cache: IconCache::with_limits(channel_icons::limits(form)),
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

    pub fn prepopulate(&mut self, icons: Vec<StartupIcon>) {
        if icons.is_empty() {
            return;
        }
        let at = now();
        for icon in icons {
            let location = Arc::clone(&icon.location);
            let stale = icon.stale;
            self.cache
                .seed_disk_hit(location, IconImage::from_startup(icon).charged(), stale, at);
        }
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
                        .map(|hit| (IconImage::new(hit.icon), hit.stale));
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
                let image = channel_icons::load(
                    |icon| Some(IconImage::new(icon)),
                    disk,
                    request.location(),
                )
                .await;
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
                self.cache.complete(id, image.map(IconImage::charged), at)
            }
            Completion::Disk(id, hit) => {
                self.requests.remove(&id);
                self.cache
                    .complete_disk_read(id, hit.map(|(i, stale)| (i.charged(), stale)), at)
            }
        }
    }
}
