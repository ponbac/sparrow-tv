#![forbid(unsafe_code)]

//! Plays a Channel on a Google Cast receiver.
//!
//! This device downloads the Channel, cuts it into segments and serves them to
//! the receiver over the local network. The receiver runs Google's own player.

mod audio;
mod broadcast;
mod caster;
mod channel;
mod discovery;
mod nal;
mod receiver;
mod relay;
mod segment;

pub use broadcast::{Titles, is_contained_panic};
pub use caster::Caster;
#[cfg(any(test, feature = "fixture"))]
pub use caster::Rehearsal;

#[cfg(test)]
mod tests;
