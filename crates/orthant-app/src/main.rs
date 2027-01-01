//! `OrthantDev`: the thin binary over the library.
//!
//! On Windows the release binary is a GUI-subsystem app, as Orthant's runner
//! is: a console one gets a console window of its own at launch, which takes
//! the foreground. Its log still reaches a launcher that redirects stdout,
//! through the inherited handle. Test builds keep their console.

#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

use gpui::{App, QuitMode};
use orthant_app::flags::Flags;
use orthant_app::store::{OsBaseDirs, StorePaths};
use orthant_app::{MACHINE, SOURCE, log, overlay};
use orthant_core::a11y::{self, AnnouncePath};
use orthant_core::identity::AppIdentity;
use orthant_core::timing;

fn main() -> std::process::ExitCode {
    timing::init();
    // Alone, and before `Flags::parse`, which refuses every flag it does not
    // know: asks macOS to prompt for the Accessibility grant, once, says
    // whether it is held, and quits. It never logs `started`.
    #[cfg(target_os = "macos")]
    if std::env::args().skip(1).eq(["--request-accessibility"]) {
        let trusted = orthant_app::request_accessibility();
        log::line(
            "accessibility: requested",
            &[("trusted", trusted.to_string())],
        );
        std::process::exit(0);
    }
    let identity = AppIdentity::dev();
    let (flags, announce, dirs, mut paths) = match startup_options(
        identity,
        std::env::args().skip(1),
        std::env::var(AnnouncePath::ENV).ok().as_deref(),
        OsBaseDirs::current,
    ) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("OrthantDev: {error}");
            std::process::exit(2);
        }
    };
    let _instance_guard = match orthant_app::acquire_instance(identity, &mut paths) {
        Ok(Some(guard)) => guard,
        Ok(None) => return orthant_app::second_copy(&identity, &mut log::Stdout),
        Err(error) => {
            log::line("instance: failed", &[("error", error)]);
            std::process::exit(1);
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
    log::line("started", &fields);
    log::line("a11y:", &[("announce", announce.name().into())]);
    // The launcher reports why the agent is waiting to register shortcuts.
    #[cfg(target_os = "macos")]
    log::line(
        "accessibility:",
        &[("trusted", orthant_app::accessibility_trusted().to_string())],
    );

    let (store, state) = orthant_app::load_store(identity, paths, &dirs);

    let launch = orthant_app::launch(identity);

    // An agent never quits because its last window closed.
    let app = gpui_platform::application()
        .with_assets(orthant_app::Icons)
        .with_quit_mode(QuitMode::Explicit);
    // Accessory from launch, so no Dock icon appears before `run` calls back.
    #[cfg(target_os = "macos")]
    let app = app.with_windowing(gpui::WindowingRequest::Headless);

    #[cfg(target_os = "macos")]
    app.on_reopen(orthant_app::reopen);

    app.run(move |cx: &mut App| {
        overlay::init(cx);
        #[cfg(target_os = "macos")]
        cx.set_activation_policy(gpui::ActivationPolicy::Accessory);

        if !orthant_app::start(cx, &flags, identity, store, state, launch) {
            // A missing native event host is fatal. Individual refusals aren't.
            std::process::exit(3);
        }
    });
    std::process::ExitCode::SUCCESS
}

fn startup_options(
    identity: AppIdentity,
    args: impl IntoIterator<Item = String>,
    announce: Option<&str>,
    bases: impl FnOnce() -> std::io::Result<OsBaseDirs>,
) -> Result<(Flags, AnnouncePath, OsBaseDirs, StorePaths), String> {
    let flags = Flags::parse(args)?;
    let announce = AnnouncePath::parse(announce)?;
    let dirs = bases().map_err(|e| e.to_string())?;
    let paths = StorePaths::resolve(&identity, &flags, &dirs).map_err(|e| e.to_string())?;
    Ok((flags, announce, dirs, paths))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preflight_rejects_production_storage_before_lock_or_state_io() {
        let home = std::env::temp_dir().join(format!("orthant-boot-{}", std::process::id()));
        std::fs::create_dir(&home).unwrap();
        for (bases, prod) in [
            (
                OsBaseDirs::Mac {
                    library: home.join("Library"),
                    account_library: home.join("Library"),
                },
                home.join("Library/Application Support/app.orthant.orthant"),
            ),
            (
                OsBaseDirs::Windows {
                    app_data: home.join("AppData"),
                },
                home.join("AppData/Orthant/Orthant"),
            ),
        ] {
            let result = startup_options(
                AppIdentity::dev(),
                [format!("--state-dir={}", prod.display())],
                None,
                || Ok(bases),
            );
            assert!(
                matches!(result, Err(message) if message.contains("production storage")),
                "accepted {}",
                prod.display()
            );
            assert!(!prod.exists());
        }
        std::fs::remove_dir(home).unwrap();
    }
}
