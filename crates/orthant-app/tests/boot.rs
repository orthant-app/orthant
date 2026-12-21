//! HOME isolates the macOS binary. On Windows the known folder API need
//! not honor APPDATA, so the binary unit test injects disposable bases.
#![cfg(target_os = "macos")]

use std::fs;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

fn bounded_output(command: &mut Command, limit: Duration) -> Result<Output, Output> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() >= limit {
            child.kill().unwrap();
            return Err(child.wait_with_output().unwrap());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(child.wait_with_output().unwrap())
}

#[test]
fn deadline_kills_and_reaps_a_stalled_child() {
    use std::os::unix::process::ExitStatusExt;
    let output = bounded_output(
        Command::new("/bin/sleep").arg("1"),
        Duration::from_millis(20),
    )
    .expect_err("sleep should have timed out");
    assert_eq!(output.status.signal(), Some(9));
}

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
        let output = bounded_output(
            Command::new(env!("CARGO_BIN_EXE_OrthantDev"))
                .env("HOME", &home)
                .env_remove("ORTHANT_ANNOUNCE")
                .args(args),
            Duration::from_secs(10),
        )
        .expect("guard did not exit");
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
    let output = bounded_output(
        Command::new(env!("CARGO_BIN_EXE_OrthantDev"))
            .env("HOME", &home)
            .env_remove("ORTHANT_ANNOUNCE")
            .arg(format!("--state-dir={}", dir.display()))
            .arg(format!("--migrate-from={}/missing.plist", home.display())),
        Duration::from_secs(10),
    )
    .expect("contender did not exit");
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"[orthant] instance: already-running\n");
    assert!(!dir.join("state.json").exists());
    drop(lock);
    fs::remove_dir_all(home).unwrap();
}
