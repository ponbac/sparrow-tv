//! The viewer's order for Channel Groups, kept by exact name.
//!
//! Names absent from the order come last in catalog order, so an empty order is the
//! catalog's own. Names absent from the catalog keep their place for when they return.

use std::collections::{HashMap, HashSet};

use sparrow_core::{ChannelGroupFilter, ChannelGroupView};

pub(crate) fn sorted(catalog: &[ChannelGroupView], order: &[String]) -> Vec<ChannelGroupView> {
    let ranks: HashMap<&str, usize> = order
        .iter()
        .enumerate()
        .map(|(rank, name)| (name.as_str(), rank))
        .collect();
    let mut groups = catalog.to_vec();
    groups.sort_by_key(|group| ranks.get(group.name()).copied().unwrap_or(usize::MAX));
    groups
}

/// The order after two groups trade places. Every other group keeps its own, hidden and
/// absent ones included. Empty when that is the catalog's order again, and `None` when a
/// name cannot be stored.
pub(crate) fn swapped(
    catalog: &[ChannelGroupView],
    order: &[String],
    first: &str,
    second: &str,
) -> Option<Vec<String>> {
    let known: HashSet<&str> = order.iter().map(String::as_str).collect();
    let mut next = order.to_vec();
    next.extend(
        catalog
            .iter()
            .map(ChannelGroupView::name)
            .filter(|name| !known.contains(name) && ChannelGroupFilter::parse(*name).is_ok())
            .map(str::to_owned),
    );
    let place = |name: &str| next.iter().position(|known| known == name);
    let (first, second) = (place(first)?, place(second)?);
    next.swap(first, second);
    if next.iter().eq(catalog.iter().map(ChannelGroupView::name)) {
        next.clear();
    }
    Some(next)
}
