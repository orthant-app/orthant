//! Launch Services and process-list fixtures, no app or native input.
#![cfg(target_os = "macos")]

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

struct Checkout(PathBuf);

impl Checkout {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "orthant launcher {} {:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        fs::create_dir(&path).unwrap();
        fs::create_dir(path.join("tool")).unwrap();
        fs::create_dir_all(path.join("target/release/OrthantDev.app")).unwrap();
        fs::copy(
            concat!(env!("CARGO_MANIFEST_DIR"), "/../../tool/rust_run_mac.sh"),
            path.join("tool/rust_run_mac.sh"),
        )
        .unwrap();
        fs::write(
            path.join("fixture.sh"),
            r#"
codesign() { return 0; }
pgrep() {
  case "$SCENARIO" in
    foreign) echo 41 ;;
    running) printf '41\n42\n' ;;
    *) return 1 ;;
  esac
}
ps() {
  if [ "$SCENARIO" = late-fatal ]; then
    echo '[orthant] hotkey: host failed error=io' >> "$log"
    return 1
  fi
  [ "$SCENARIO" != gone ] || return 1
  case "$*" in
    *lstart=) echo 'Mon Dec 14 12:00:00 2026' ;;
    *' 41 '*) echo '/other/target/release/OrthantDev.app/Contents/MacOS/OrthantDev' ;;
    *) echo "$PWD/target/release/OrthantDev.app/Contents/MacOS/OrthantDev" ;;
  esac
}
open() {
  printf '%s\n' "$@" > launched
  case "$SCENARIO" in
    failed) echo '[orthant] instance: failed error=io' > "$log" ;;
    guard) echo 'OrthantDev: dev path enters production storage' > "$log" ;;
    busy) echo '[orthant] instance: already-running' > "$log" ;;
    fatal) echo '[orthant] hotkey: handler failed status=1' > "$log" ;;
    untrusted) echo '[orthant] started pid=42 flags=none machine=mac' > "$log"
       echo '[orthant] accessibility: trusted=false' >> "$log"
       echo '[orthant] ready registered=0 refused=0 tray=ok' >> "$log" ;;
    *) echo '[orthant] started pid=42 flags=none machine=mac' > "$log"
       echo '[orthant] accessibility: trusted=true' >> "$log"
       echo '[orthant] hotkey: refused id=showGrid error=taken' >> "$log" ;;
  esac
}
sleep() {
  if [ "$SCENARIO" = exit ]; then SCENARIO=gone; return 0; fi
  [ "$SCENARIO" = ready ] || [ "$SCENARIO" = foreign ] || exit 99
  echo '[orthant] ready registered=10 refused=1 tray=ok' >> "$log"
}
"#,
        )
        .unwrap();
        Self(path)
    }

    fn run(&self, scenario: &str, args: &[&str]) -> Output {
        Command::new("/bin/bash")
            .arg(self.0.join("tool/rust_run_mac.sh"))
            .args(args)
            .env("BASH_ENV", self.0.join("fixture.sh"))
            .env("SCENARIO", scenario)
            .env("START_TIMEOUT", "1")
            .output()
            .unwrap()
    }
}

impl Drop for Checkout {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn launcher_validates_and_forwards_storage_flags() {
    let checkout = Checkout::new();
    for flag in ["--state-dir=", "--migrate-from=", "--unknown"] {
        let output = checkout.run("ready", &["start", flag]);
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(!checkout.0.join("launched").exists());
    }
    let output = checkout.run(
        "ready",
        &["start", "--state-dir=/tmp/x", "--migrate-from=/tmp/y.plist"],
    );
    assert!(output.status.success(), "{output:?}");
    let args = fs::read_to_string(checkout.0.join("launched")).unwrap();
    assert!(args.ends_with("--args\n--state-dir=/tmp/x\n--migrate-from=/tmp/y.plist\n"));
}

#[test]
fn launcher_waits_for_ready_after_refusal_and_preserves_fatal_exit() {
    let checkout = Checkout::new();
    let fatal = checkout.run("fatal", &["start"]);
    assert_eq!(fatal.status.code(), Some(3), "{fatal:?}");
    let late = checkout.run("late-fatal", &["start"]);
    assert_eq!(late.status.code(), Some(3), "{late:?}");
    let output = checkout.run("ready", &["start"]);
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8(output.stdout).unwrap().contains("pid=42"));
    let record = fs::read_to_string(checkout.0.join("target/run/started")).unwrap();
    let (_, log) = record.trim_end().split_once("log=").unwrap();
    assert!(
        fs::read_to_string(log)
            .unwrap()
            .contains("[orthant] ready ")
    );
}

#[test]
fn untrusted_launcher_points_to_the_running_agents_menu() {
    let output = Checkout::new().run("untrusted", &["start"]);
    assert!(output.status.success(), "{output:?}");
    let hint = String::from_utf8(output.stderr).unwrap();
    assert!(
        hint.contains("Enable Accessibility") && !hint.contains("request-accessibility"),
        "{hint}"
    );
}

#[test]
fn launcher_fails_fast_on_exit_or_before_a_pid_is_available() {
    let checkout = Checkout::new();
    for (scenario, code) in [
        ("gone", 1),
        ("guard", 2),
        ("busy", 1),
        ("exit", 1),
        ("failed", 1),
    ] {
        let output = checkout.run(scenario, &["start"]);
        assert_eq!(output.status.code(), Some(code), "{scenario}: {output:?}");
    }
}

#[test]
fn launcher_ignores_other_checkouts_for_status_and_start() {
    let checkout = Checkout::new();
    let running = checkout.run("running", &["status"]);
    assert!(running.status.success(), "{running:?}");
    assert!(
        String::from_utf8(running.stdout)
            .unwrap()
            .lines()
            .any(|line| line == "running: pid 42")
    );
    let duplicate = checkout.run("running", &["start"]);
    assert_eq!(duplicate.status.code(), Some(1), "{duplicate:?}");
    assert!(!checkout.0.join("launched").exists());
    let status = checkout.run("foreign", &["status"]);
    assert!(status.status.success(), "{status:?}");
    assert!(
        String::from_utf8(status.stdout)
            .unwrap()
            .contains("running: no")
    );
    let output = checkout.run("foreign", &["start"]);
    assert!(output.status.success(), "{output:?}");
}
