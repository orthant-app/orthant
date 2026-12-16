pub mod activation;
pub mod ax;
pub mod eui;
pub mod keyboard_layout;
pub mod monitors;
pub mod windows;

/// Identifies which placement owns a deferred accessibility restore.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Generation(pub u64);
