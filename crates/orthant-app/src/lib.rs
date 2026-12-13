//! GPUI shell and native event pump.
pub mod flags;
pub mod log;
pub mod overlay;
mod platform;

use flags::Flags;
use gpui::App;
use orthant_core::platform::NativeEvent;

#[cfg(target_os = "macos")]
pub use platform::mac::{accessibility_trusted, request_accessibility};

/// Run one native event at a time, including all of its asynchronous opens.
pub fn start(cx: &mut App, flags: &Flags) -> bool {
    let (tx, rx) = async_channel::unbounded::<NativeEvent>();
    if !platform::start(cx, flags, tx) {
        return false;
    }
    cx.spawn(async move |cx| {
        while let Ok(event) = rx.recv().await {
            let batch = cx.update(|cx| platform::handle(event, cx));
            if let Some(session) = batch.session() {
                let result = batch.finish().await;
                cx.update(|cx| platform::finish_open(session, result, cx));
            }
        }
    })
    .detach();
    true
}

/// The `machine=` field of the `place: started` line, from the target OS.
pub const MACHINE: &str = if cfg!(target_os = "windows") {
    "windows"
} else if cfg!(target_os = "macos") {
    "mac"
} else {
    "other"
};

/// The source commit `build.rs` embedded, when git was available at build time.
pub const SOURCE: Option<&str> = option_env!("ORTHANT_SOURCE");
