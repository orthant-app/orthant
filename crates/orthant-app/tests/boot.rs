//! HOME isolates the macOS binary. On Windows the known folder API need
//! not honor APPDATA, so the binary unit test injects disposable bases.
#![cfg(target_os = "macos")]

use std::fs;
use std::process::Command;

#[test]
fn main_exits_2_on_dev_prod_state_dir_before_creating_lock() {
    let home = std::env::temp_dir().join(format!("orthant-home-{}", std::process::id()));
    fs::create_dir(&home).unwrap();
    let production = home.join("Library/Application Support/app.orthant.orthant");
    let disposable = home.join("dev");
    for args in [
        vec![format!("--state-dir={}", production.display())],
        vec![
            format!("--state-dir={}", disposable.display()),
            format!(
                "--migrate-from={}/Library/Preferences/app.orthant.orthant.plist",
                home.display()
            ),
        ],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_OrthantDev"))
            .env("HOME", &home)
            .env_remove("ORTHANT_ANNOUNCE")
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("production storage"),
            "{output:?}"
        );
        assert!(output.stdout.is_empty(), "{output:?}");
        for dir in [&production, &disposable] {
            assert!(!dir.join("instance.lock").exists());
            assert!(!dir.join("state.json").exists());
        }
    }
    fs::remove_dir(home).unwrap();
}

#[test]
fn contending_instance_exits_before_identity_and_load() {
    let home = std::env::temp_dir().join(format!("orthant-contender-{}", std::process::id()));
    fs::create_dir(&home).unwrap();
    let dir = home.join("dev");
    fs::create_dir(&dir).unwrap();
    let lock = fs::File::create(dir.join("instance.lock")).unwrap();
    lock.try_lock().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_OrthantDev"))
        .env("HOME", &home)
        .env_remove("ORTHANT_ANNOUNCE")
        .arg(format!("--state-dir={}", dir.display()))
        .arg(format!("--migrate-from={}/missing.plist", home.display()))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"[orthant] instance: already-running\n");
    assert!(!dir.join("state.json").exists());
    drop(lock);
    fs::remove_dir_all(home).unwrap();
}
