//! `OrthantDev`: the thin binary over the library.
//!
//! On Windows the release binary is a GUI-subsystem app, as Orthant's runner
//! is: a console one gets a console window of its own at launch, which takes
//! the foreground. Its log still reaches a launcher that redirects stdout,
//! through the inherited handle. Test builds keep their console.

#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

use gpui::{App, QuitMode};
use orthant_app::flags::Flags;
use orthant_app::{MACHINE, SOURCE, log, overlay};
use orthant_core::a11y::{self, AnnouncePath};
use orthant_core::timing;

/// The exit status when the summon chord does not register.
const SUMMON_REFUSED: i32 = 3;

/// The summon chord as the user presses it, for the refusal's sentence.
const SUMMON_NAME: &str = if cfg!(target_os = "windows") {
    "Ctrl+Alt+Shift+G"
} else {
    "Control+Option+Shift+G"
};

fn main() {
    timing::init();
    // Alone, and before `Flags::parse`, which refuses every flag it does not
    // know: asks macOS to prompt for the Accessibility grant, once, says
    // whether it is held, and quits. It never logs `place: started`.
    #[cfg(target_os = "macos")]
    if std::env::args().skip(1).eq(["--request-accessibility"]) {
        let trusted = orthant_app::request_accessibility();
        log::line(
            "accessibility: requested",
            &[("trusted", trusted.to_string())],
        );
        std::process::exit(0);
    }
    let flags = match Flags::parse(std::env::args().skip(1)) {
        Ok(flags) => flags,
        Err(error) => {
            eprintln!("OrthantDev: {error}");
            std::process::exit(2);
        }
    };
    // How a selection change is spoken: a choice the run makes, logged as a
    // fact rather than carried in `flags=`.
    let announce = match AnnouncePath::parse(std::env::var(AnnouncePath::ENV).ok().as_deref()) {
        Ok(path) => path,
        Err(error) => {
            eprintln!("OrthantDev: {error}");
            std::process::exit(2);
        }
    };
    a11y::set_announce_path(announce);

    // The first line of the log, before anything the platform layer says.
    let mut fields = vec![
        ("pid", std::process::id().to_string()),
        ("flags", flags.describe()),
        ("machine", MACHINE.to_string()),
    ];
    if let Some(source) = SOURCE {
        fields.push(("source", source.to_string()));
    }
    log::line("place: started", &fields);
    log::line("a11y:", &[("announce", announce.name().into())]);
    // Without the grant every summon is refused `not-trusted`; this says so
    // at the start (`run-mac.sh status` shows it).
    #[cfg(target_os = "macos")]
    log::line(
        "accessibility:",
        &[("trusted", orthant_app::accessibility_trusted().to_string())],
    );

    // An agent never quits because its last window closed.
    let app = gpui_platform::application().with_quit_mode(QuitMode::Explicit);
    // Accessory from launch, so no Dock icon appears before `run` calls back.
    #[cfg(target_os = "macos")]
    let app = app.with_windowing(gpui::WindowingRequest::Headless);

    app.run(move |cx: &mut App| {
        overlay::init(cx);
        #[cfg(target_os = "macos")]
        cx.set_activation_policy(gpui::ActivationPolicy::Accessory);

        if !orthant_app::start(cx, &flags) {
            eprintln!("OrthantDev: the summon chord {SUMMON_NAME} could not be registered, so OrthantDev quits.");
            std::process::exit(SUMMON_REFUSED);
        }
    });
}
