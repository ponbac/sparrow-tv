use std::time::{Duration, Instant};

use sparrow_channel_icons::cache::{CacheLimits, IconCache, REQUEST_LIMIT};

/// One host gets half of the request slots.
const HOST_LIMIT: usize = REQUEST_LIMIT / 2;

#[test]
fn duplicate_placements_use_one_slot_and_retire_only_forgotten_requests() {
    let now = Instant::now();
    let mut cache = IconCache::<u8>::default();
    let key = "https://fixture.invalid/private-icon";
    // Another scheme or port is still the same host.
    let more = [
        "http://fixture.invalid/b",
        "https://fixture.invalid:8443/c",
        "http://fixture.invalid:8080/d",
        "https://fixture.invalid/e",
        "https://fixture.invalid/f",
    ];
    let last = "https://fixture.invalid/last";
    assert!(
        cache
            .reconcile([key, key].into_iter().chain(more).chain([last]), now)
            .is_empty()
    );
    let requests = cache.admit(now);
    assert_eq!(requests.len(), HOST_LIMIT);
    assert_eq!(
        requests
            .iter()
            .map(|request| request.location())
            .collect::<Vec<_>>(),
        [[key].as_slice(), &more].concat()
    );
    assert!(!format!("{:?}", requests[0]).contains(key));
    assert!(cache.admit(now).is_empty());

    let retired = cache.reconcile([key, last], now);
    assert_eq!(retired.len(), more.len());
    assert!(
        requests[1..]
            .iter()
            .all(|request| retired.contains(&request.id()))
    );
    let next = cache.admit(now);
    assert_eq!(next.len(), 1);
    assert_eq!(next[0].location(), last);

    assert!(cache.complete(requests[0].id(), Some((7, 1)), now));
    assert_eq!(cache.get(key), Some(&7));
}

#[test]
fn three_hosts_that_never_answer_leave_a_slot_for_a_working_host() {
    let now = Instant::now();
    let mut cache = IconCache::default();
    let dead: Vec<_> = (0..3 * HOST_LIMIT)
        .map(|i| format!("https://dead{}.invalid/{i}", i / HOST_LIMIT))
        .collect();
    let working = ["x", "y", "z"].map(|name| format!("https://working.invalid/{name}"));
    // The dead hosts take their slots before any working icon is on screen.
    cache.reconcile(dead.iter().map(String::as_str), now);
    cache.admit(now);
    cache.reconcile(dead.iter().chain(&working).map(String::as_str), now);
    for location in &working {
        let requests = cache.admit(now);
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].location(), location);
        assert!(cache.complete(requests[0].id(), Some(((), 1)), now));
    }
}

#[test]
fn icons_on_many_hosts_share_the_request_limit() {
    let now = Instant::now();
    let mut cache = IconCache::<()>::default();
    let icons: Vec<_> = (0..REQUEST_LIMIT + 2)
        .map(|i| format!("https://host{i}.invalid/icon"))
        .collect();
    cache.reconcile(icons.iter().map(String::as_str), now);
    assert_eq!(cache.admit(now).len(), REQUEST_LIMIT);
}

#[test]
fn navigation_wakes_only_for_an_icon_whose_host_has_a_free_slot() {
    let now = Instant::now();
    let mut cache = IconCache::<()>::default();
    let same_host: Vec<_> = (0..=HOST_LIMIT)
        .map(|i| format!("https://busy.invalid/{i}"))
        .collect();
    cache.reconcile(same_host.iter().map(String::as_str), now);
    assert_eq!(cache.admit(now).len(), HOST_LIMIT);
    cache.note_navigation(now);
    assert_eq!(cache.deferred_admission(now), None);

    let icons = same_host.iter().map(String::as_str);
    cache.reconcile(icons.chain(["https://other.invalid/icon"]), now);
    assert!(cache.deferred_admission(now).is_some());
}

#[test]
fn hidden_and_replaced_requests_cannot_publish_into_the_new_viewport() {
    let now = Instant::now();
    let mut cache = IconCache::default();
    cache.reconcile(["same"], now);
    let original = cache.admit(now)[0].id();
    cache.hide();
    assert!(cache.admit(now).is_empty());

    cache.reconcile(["same"], now);
    let resumed = cache.admit(now)[0].id();
    assert_ne!(original, resumed);
    assert!(!cache.complete(original, Some((1, 1)), now));
    assert_eq!(cache.get("same"), None);

    cache.reset_generation();
    cache.reconcile(["same"], now);
    let current = cache.admit(now)[0].id();
    assert_ne!(current, resumed);
    assert!(!cache.complete(resumed, Some((2, 1)), now));
    assert!(cache.complete(current, Some((3, 1)), now));
    assert_eq!(cache.get("same"), Some(&3));
}

#[test]
fn failures_suppress_retries_until_expiry_or_catalog_change() {
    let now = Instant::now();
    let mut cache = IconCache::<()>::default();
    cache.reconcile(["failure"], now);
    let original = cache.admit(now)[0].id();
    assert!(!cache.complete(original, None, now));
    assert!(cache.admit(now + Duration::from_secs(29)).is_empty());

    let later = now + Duration::from_secs(30);
    let retry = cache.admit(later)[0].id();
    assert_ne!(retry, original);
    cache.complete(retry, None, later);
    assert!(cache.admit(later).is_empty());

    cache.reset_generation();
    cache.reconcile(["failure"], later);
    assert_eq!(cache.admit(later)[0].location(), "failure");
}

#[test]
fn growing_the_cache_evicts_the_least_recently_seen_offscreen_value() {
    const IMAGE_BYTES: usize = 5 * 1024 * 1024;
    let now = Instant::now();
    let mut cache = IconCache::default();
    for (index, key) in ["a", "b", "c"].into_iter().enumerate() {
        let at = now + Duration::from_secs(index as u64);
        cache.reconcile([key], at);
        let request = cache.admit(at)[0].id();
        assert!(cache.complete(request, Some((key, IMAGE_BYTES)), at));
    }
    cache.reconcile(["a"], now + Duration::from_secs(3));
    let later = now + Duration::from_secs(4);
    cache.reconcile(["c", "d"], later);
    let request = cache.admit(later)[0].id();
    assert!(cache.complete(request, Some(("d", IMAGE_BYTES)), later));
    assert_eq!(cache.get("b"), None);
    assert_eq!(cache.get("a"), Some(&"a"));
    assert_eq!(cache.get("c"), Some(&"c"));
    assert_eq!(cache.get("d"), Some(&"d"));
}

#[test]
fn repeated_navigation_moves_the_fill_deadline_and_admits_the_latest_viewport() {
    let now = Instant::now();
    let mut cache = IconCache::<()>::default();
    cache.note_navigation(now);
    assert_eq!(cache.deferred_admission(now), None);
    cache.reconcile(["first"], now);
    assert_eq!(
        cache.deferred_admission(now),
        Some(now + Duration::from_millis(140))
    );
    assert!(cache.admit(now).is_empty());

    let repeat = now + Duration::from_millis(130);
    cache.note_navigation(repeat);
    cache.reconcile(["latest"], repeat);
    let deadline = repeat + Duration::from_millis(140);
    assert_eq!(cache.deferred_admission(repeat), Some(deadline));
    assert!(cache.admit(deadline - Duration::from_millis(1)).is_empty());

    // A deadline wake can admit without a preceding completion or new viewport.
    let requests = cache.admit(deadline);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].location(), "latest");
    assert_eq!(cache.deferred_admission(deadline), None);
    assert!(cache.admit(deadline).is_empty());
}

#[test]
fn failed_refresh_preserves_the_stale_image() {
    let now = Instant::now();
    let mut cache = IconCache::default();
    cache.reconcile(["a"], now);
    let disk = cache.begin_disk_read("a".into());
    assert!(cache.complete_disk_read(disk, Some((("old", 100), true)), now));
    assert_eq!(cache.get("a"), Some(&"old"));
    let id = cache.admit(now)[0].id();
    assert!(cache.admit(now).is_empty());
    assert!(!cache.complete(id, None, now));
    assert_eq!(cache.get("a"), Some(&"old"));
    assert!(cache.admit(now + Duration::from_secs(29)).is_empty());
}

#[test]
fn successful_refresh_replaces_the_stale_image() {
    let now = Instant::now();
    let mut cache = IconCache::default();
    cache.reconcile(["a"], now);
    let disk = cache.begin_disk_read("a".into());
    assert!(cache.complete_disk_read(disk, Some((("old", 100), true)), now));
    let id = cache.admit(now)[0].id();
    assert!(cache.complete(id, Some(("new", 100)), now));
    assert_eq!(cache.get("a"), Some(&"new"));
    assert!(cache.admit(now).is_empty());
}

#[test]
fn disk_hydration_evicts_the_oldest_offscreen_image() {
    let now = Instant::now();
    let mut cache = IconCache::with_limits(CacheLimits {
        max_bytes: 303,
        max_entries: 4,
        max_desired: 4,
    });
    for (index, location) in ["a", "b", "c"].into_iter().enumerate() {
        let at = now + Duration::from_secs(index as u64);
        cache.reconcile([location], at);
        let disk = cache.begin_disk_read(location.into());
        assert!(cache.complete_disk_read(disk, Some(((location, 100), false)), at));
    }
    let at = now + Duration::from_secs(3);
    cache.reconcile(["a", "d"], at);
    let disk = cache.begin_disk_read("d".into());
    assert!(cache.complete_disk_read(disk, Some((("d", 100), false)), at));
    assert_eq!(cache.get("a"), Some(&"a"));
    assert_eq!(cache.get("b"), None);
    assert_eq!(cache.get("c"), Some(&"c"));
    assert_eq!(cache.get("d"), Some(&"d"));
}

#[test]
fn stale_disk_hits_share_the_http_limit_and_disk_reads_do_not() {
    let now = Instant::now();
    let mut cache = IconCache::default();
    let locations = ["a", "b", "c", "d", "e", "f", "g", "h", "i"];
    cache.reconcile(locations, now);
    for location in &locations[..=HOST_LIMIT] {
        let disk = cache.begin_disk_read((*location).into());
        cache.complete_disk_read(disk, Some(((1, 100), true)), now);
        assert_eq!(cache.get(location), Some(&1));
    }
    let disk = cache.begin_disk_read("h".into());
    let requests = cache.admit(now);
    assert_eq!(requests.len(), HOST_LIMIT);
    assert!(cache.complete_disk_read(disk, Some(((2, 100), false)), now));
    assert_eq!(cache.get("h"), Some(&2));
    assert!(cache.admit(now).is_empty());
    cache.complete(requests[0].id(), None, now);
    assert_eq!(cache.admit(now)[0].location(), "g");
}

#[test]
fn retired_disk_results_cannot_publish_when_a_location_returns() {
    let now = Instant::now();
    let mut cache = IconCache::default();
    cache.reconcile(["a"], now);
    let location = cache.disk_candidates().next().unwrap();
    let original = cache.begin_disk_read(location);
    assert_eq!(cache.reconcile(["b"], now), [original]);
    cache.reconcile(["a"], now);
    let location = cache.disk_candidates().next().unwrap();
    let current = cache.begin_disk_read(location);
    assert!(!cache.complete_disk_read(original, Some(((1, 100), false)), now));
    assert_eq!(cache.get("a"), None);
    assert!(cache.complete_disk_read(current, Some(((2, 100), false)), now));
    assert_eq!(cache.get("a"), Some(&2));
}
