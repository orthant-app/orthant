//! Embeds the source commit for the `place: started` line. When git is not
//! available the field is omitted rather than guessed, unless
//! `ORTHANT_SOURCE` names the commit a copy was made from: the
//! VM's copy is not a git checkout, so the VM build passes the commit the sync
//! carried across. A value that is not a full commit hash is refused, so a
//! typo cannot be embedded as a source.

use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (!text.is_empty()).then_some(text)
}

fn main() {
    // Rebuild when HEAD moves: the HEAD file, the branch it names, packed refs.
    for path in ["HEAD", "packed-refs"] {
        if let Some(p) = git(&["rev-parse", "--git-path", path]) {
            println!("cargo:rerun-if-changed={p}");
        }
    }
    if let Some(branch) = git(&["symbolic-ref", "-q", "HEAD"])
        && let Some(p) = git(&["rev-parse", "--git-path", &branch])
    {
        println!("cargo:rerun-if-changed={p}");
    }
    println!("cargo:rerun-if-env-changed=ORTHANT_SOURCE");
    let synced = std::env::var("ORTHANT_SOURCE")
        .ok()
        .filter(|s| !s.is_empty());
    if let Some(commit) = &synced {
        let full_hash = commit.len() == 40 && commit.bytes().all(|b| b.is_ascii_hexdigit());
        assert!(
            full_hash,
            "ORTHANT_SOURCE must be a 40-digit commit hash, got {commit:?}"
        );
    }
    if let Some(commit) = git(&["rev-parse", "HEAD"]).or(synced) {
        println!("cargo:rustc-env=ORTHANT_SOURCE={commit}");
    }
}
