#![forbid(unsafe_code)]

//! Bounded multi-UUID mirror for Rune's Android Vulkan pipeline cache.
//!
//! NVIDIA Tegra X1 (Shield TV) switches the first 8 bytes of Vulkan's
//! `pipelineCacheUUID` across a small finite set of driver/power states (2–3
//! distinct UUIDs). Rune's Android `PrunePolicy::Private` retains only one
//! `vku-*.bin` and one `vk-*.bin`, so each UUID switch deletes the previous
//! state's compiled shader cache and triggers a ~2.2 s SPIR-V recompile stall
//! on cold startup. Mirroring the most recent few cache files per prefix keeps
//! all active device UUIDs warm while staying strictly bounded on disk.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Once, OnceLock},
    time::SystemTime,
};

const RUNE_CACHE_SUBDIR: &str = "rune-pipeline-cache";
const MIRROR_SUBDIR: &str = "rune-pipeline-cache-mirror";
const TEMP_SUFFIX: &str = ".mirror.tmp";
const PREFIXES: [&str; 2] = ["vku-", "vk-"];
const MAX_FILES_PER_PREFIX: usize = 4;
const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;

static CACHE_ROOT: OnceLock<PathBuf> = OnceLock::new();
static RESTORED: Once = Once::new();

pub(crate) fn register_cache_root(cache_root: PathBuf) {
    CACHE_ROOT.set(cache_root).ok();
}

pub(crate) fn cache_root() -> Option<PathBuf> {
    CACHE_ROOT.get().cloned()
}

/// Restores any mirrored `vku-*.bin` / `vk-*.bin` files that Rune pruned into
/// `<cache_root>/rune-pipeline-cache/` before `rune::embed::prewarm()` runs.
/// Runs at most once per process; fast path when files are present does zero copies.
pub(crate) fn restore(cache_root: &Path) {
    RESTORED.call_once(|| restore_inner(cache_root));
}

fn restore_inner(cache_root: &Path) {
    let mirror_dir = cache_root.join(MIRROR_SUBDIR);
    let Ok(entries) = fs::read_dir(&mirror_dir) else {
        return;
    };
    let rune_dir = cache_root.join(RUNE_CACHE_SUBDIR);
    if fs::create_dir_all(&rune_dir).is_err() {
        return;
    }
    cleanup_temps(&rune_dir);
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !is_cache_bin(name_str) {
            continue;
        }
        let dest = rune_dir.join(&name);
        if dest.exists() {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_FILE_BYTES {
            continue;
        }
        atomic_copy(&entry.path(), &dest);
    }
}

/// Mirrors newly written `vku-*.bin` / `vk-*.bin` files from Rune's cache dir
/// into the bounded mirror directory and prunes each prefix to the newest
/// [`MAX_FILES_PER_PREFIX`] files.
pub(crate) fn snapshot(cache_root: &Path) {
    let rune_dir = cache_root.join(RUNE_CACHE_SUBDIR);
    let Ok(entries) = fs::read_dir(&rune_dir) else {
        return;
    };
    let mirror_dir = cache_root.join(MIRROR_SUBDIR);
    if fs::create_dir_all(&mirror_dir).is_err() {
        return;
    }
    cleanup_temps(&mirror_dir);
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !is_cache_bin(name_str) {
            continue;
        }
        let Ok(src_meta) = entry.metadata() else {
            continue;
        };
        if !src_meta.is_file() || src_meta.len() == 0 || src_meta.len() > MAX_FILE_BYTES {
            continue;
        }
        let dest = mirror_dir.join(&name);
        if let Ok(dst_meta) = fs::metadata(&dest)
            && dst_meta.len() == src_meta.len()
            && dst_meta.modified().ok() >= src_meta.modified().ok()
        {
            continue;
        }
        atomic_copy(&entry.path(), &dest);
    }
    for prefix in PREFIXES {
        prune_prefix(&mirror_dir, prefix, MAX_FILES_PER_PREFIX);
    }
}

fn is_cache_bin(name: &str) -> bool {
    name.ends_with(".bin") && PREFIXES.iter().any(|prefix| name.starts_with(prefix))
}

fn atomic_copy(src: &Path, dest: &Path) {
    let Some(file_name) = dest.file_name().and_then(|n| n.to_str()) else {
        return;
    };
    let tmp = dest.with_file_name(format!(
        "{file_name}.{pid}{TEMP_SUFFIX}",
        pid = std::process::id()
    ));
    if fs::copy(src, &tmp).is_ok() {
        if fs::rename(&tmp, dest).is_err() {
            fs::remove_file(&tmp).ok();
        }
    } else {
        fs::remove_file(&tmp).ok();
    }
}

fn cleanup_temps(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.ends_with(TEMP_SUFFIX))
        {
            fs::remove_file(entry.path()).ok();
        }
    }
}

fn prune_prefix(dir: &Path, prefix: &str, keep: usize) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut matching: Vec<(SystemTime, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let name_str = name.to_str()?;
            if !name_str.starts_with(prefix) || !name_str.ends_with(".bin") {
                return None;
            }
            let meta = entry.metadata().ok()?;
            if !meta.is_file() {
                return None;
            }
            let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            Some((modified, entry.path()))
        })
        .collect();
    if matching.len() <= keep {
        return;
    }
    matching.sort_by_key(|a| std::cmp::Reverse(a.0));
    for (_, path) in matching.into_iter().skip(keep) {
        fs::remove_file(path).ok();
    }
}
