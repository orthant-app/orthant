//! State paths, atomic persistence and read-only import of 1.2.0 preferences.
#![forbid(unsafe_code)]

mod files;
pub mod legacy;

use crate::flags::Flags;
use files::{GuardedFile, Snapshot, WriteError};
use legacy::{LegacySnapshot, LegacySourceKind};
use orthant_core::{
    bindings::{Binding, complete_bindings, default_bindings},
    chord::{KeyChord, is_bindable},
    commands::{CommandRef, CustomRegion},
    engine::AppState,
    identity::{AppIdentity, HotkeyProfile, PlatformKind},
    log::Sink,
    mods::Mods,
    recovery::{Reread, StoreProblem},
    settings::{OnboardingState, Settings},
};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs,
    io::{self, ErrorKind},
    path::{Component, Path, PathBuf},
};

pub enum OsBaseDirs {
    Mac {
        library: PathBuf,
        account_library: PathBuf,
    },
    Windows {
        app_data: PathBuf,
    },
}

impl OsBaseDirs {
    pub fn current() -> Result<Self, PathGuardError> {
        #[cfg(target_os = "macos")]
        {
            let account = crate::platform::storage::account_home()?;
            let effective = dirs::home_dir().unwrap_or_else(|| account.clone());
            if !effective.is_absolute() || !account.is_absolute() {
                return Err(invalid("ambiguous home directory"));
            }
            Ok(Self::Mac {
                library: effective.join("Library"),
                account_library: account.join("Library"),
            })
        }
        #[cfg(windows)]
        dirs::data_dir()
            .map(|app_data| Self::Windows { app_data })
            .ok_or_else(|| io::Error::other("cannot locate application data directory"))
    }

    fn state_dir(&self, identity: &AppIdentity) -> PathBuf {
        match self {
            Self::Mac { library, .. } => library
                .join("Application Support")
                .join(identity.mac_bundle_id),
            Self::Windows { app_data } => app_data.join("Orthant").join(identity.win_app_dir),
        }
    }

    fn production_locations(&self) -> Vec<(PathBuf, PathBuf)> {
        let prod = AppIdentity::prod();
        match self {
            Self::Mac {
                library,
                account_library,
            } => {
                let mut libraries = vec![library, account_library];
                libraries.dedup();
                libraries
                    .into_iter()
                    .map(|base| {
                        (
                            base.join("Application Support").join(prod.mac_bundle_id),
                            base.join("Preferences")
                                .join(format!("{}.plist", prod.mac_bundle_id)),
                        )
                    })
                    .collect()
            }
            Self::Windows { .. } => {
                let dir = self.state_dir(&prod);
                vec![(dir.clone(), dir.join("shared_preferences.json"))]
            }
        }
    }
}

// A production link may protect an otherwise ordinary external target.
// Only inspect metadata for plain files, including installed preferences.
fn production_file_targets(dir: &Path, legacy: PathBuf) -> io::Result<Vec<PathBuf>> {
    let mut targets = Vec::new();
    for path in [dir.join("state.json"), dir.join("instance.lock"), legacy] {
        match fs::symlink_metadata(&path) {
            Ok(meta) if !is_link(&meta) => continue,
            Ok(_) => (),
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        }
        let target = match fs::canonicalize(&path) {
            Ok(target) => target,
            Err(e) if confirmed_missing(&path, &e) => continue,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                // Resolve a dangling link relative to its own parent.
                let link = fs::read_link(&path)?;
                normalize(&path.with_file_name(link), &[])?
            }
            Err(e) => return Err(e),
        };
        targets.push(folded(&target)?);
    }
    Ok(targets)
}

pub type PathGuardError = io::Error;

#[derive(Debug)]
pub struct StorePaths {
    state_file: GuardedFile,
    lock_file: PathBuf,
    migrate_from: Option<GuardedFile>,
    reserved: Vec<PathBuf>,
}

impl StorePaths {
    pub fn resolve(
        identity: &AppIdentity,
        flags: &Flags,
        dirs: &OsBaseDirs,
    ) -> Result<Self, PathGuardError> {
        let requested = flags
            .state_dir
            .clone()
            .unwrap_or_else(|| dirs.state_dir(identity));
        let mut protected = Vec::new();
        let mut targets = Vec::new();
        if !identity.auto_migrate_legacy {
            // Metadata only. Use the resolved paths for all later operations too.
            for (dir, legacy) in dirs.production_locations() {
                protected.push(folded(&normalize(&dir, &[])?)?);
                if let Some(parent) = legacy.parent().filter(|p| *p != dir) {
                    protected.push(folded(&normalize(parent, &[])?)?);
                }
                targets.extend(production_file_targets(&dir, legacy)?);
            }
        }
        let dir = normalize(&requested, &protected)?;
        let source = flags
            .migrate_from
            .as_deref()
            .map(|path| normalize(path, &protected))
            .transpose()?;
        let state_file = dir.join("state.json");
        let lock_file = dir.join("instance.lock");
        if !identity.auto_migrate_legacy {
            let state = folded(&dir)?;
            if protected.iter().any(|path| path.starts_with(&state)) {
                return Err(invalid("--state-dir is an ancestor of production storage"));
            }
            for path in [&state_file, &lock_file].into_iter().chain(source.iter()) {
                let candidate = folded(path)?;
                if targets.iter().any(|target| candidate.starts_with(target)) {
                    return Err(invalid("dev path aliases a production file"));
                }
                check_file(path)?;
            }
            if let Some(src) = &source
                && (folded(src)? == folded(&state_file)? || folded(src)? == folded(&lock_file)?)
            {
                return Err(invalid("--migrate-from overlaps app files"));
            }
        }
        // A dangling production link or a missing import can name a
        // seemingly free backup. Never create those paths either.
        if let Some(source) = &source {
            targets.push(folded(source)?);
        }
        Ok(Self {
            reserved: targets,
            state_file: GuardedFile::new(state_file)?,
            lock_file,
            migrate_from: source.map(GuardedFile::new).transpose()?,
        })
    }

    pub fn state_file(&self) -> &Path {
        self.state_file.path()
    }
    #[cfg(target_os = "macos")]
    pub(crate) fn open_lock(&mut self) -> io::Result<fs::File> {
        self.state_file.open_lock(&self.lock_file)
    }
    pub fn lock_file(&self) -> &Path {
        &self.lock_file
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, message)
}

// Walk in order. A parent step must pop the resolved symlink target, and
// after "missing/.." a later component can be an existing link again.
fn normalize(path: &Path, protected: &[PathBuf]) -> io::Result<PathBuf> {
    if path.as_os_str().is_empty() {
        return Err(invalid("empty path"));
    }
    if !path.is_absolute()
        && (path.has_root() || matches!(path.components().next(), Some(Component::Prefix(_))))
    {
        return Err(invalid("ambiguous drive-relative path"));
    }
    let mut resolved = PathBuf::new();
    let absolute = if path.is_absolute() {
        path.to_owned()
    } else {
        std::env::current_dir()?.join(path)
    };
    for component in absolute.components() {
        match component {
            Component::CurDir => continue,
            Component::ParentDir => {
                resolved.pop();
            }
            Component::Prefix(prefix) => {
                use std::path::Prefix;
                if !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)) {
                    return Err(invalid("ambiguous device or network path"));
                }
                resolved.push(prefix.as_os_str());
            }
            Component::RootDir => resolved.push(component.as_os_str()),
            Component::Normal(name) => {
                #[cfg(windows)]
                {
                    let name = name.to_string_lossy();
                    if name.ends_with(['.', ' ']) || name.contains([':', '/']) {
                        return Err(invalid("ambiguous Windows path component"));
                    }
                }
                resolved.push(name);
                match fs::symlink_metadata(&resolved) {
                    Ok(_) => resolved = fs::canonicalize(&resolved)?,
                    Err(e) if e.kind() == ErrorKind::NotFound => (),
                    Err(e) => return Err(e),
                }
                // Reject entry into a protected directory before following
                // any links below it, even links that redirect outside it.
                let key = folded(&resolved)?;
                if protected.iter().any(|root| key.starts_with(root)) {
                    return Err(invalid("dev path enters production storage"));
                }
            }
        }
    }
    Ok(resolved)
}

// Keep the canonical spelling for I/O, including long-path support. Use
// component comparisons on a case-folded key only for the guard.
fn folded(path: &Path) -> io::Result<PathBuf> {
    let text = path
        .to_str()
        .ok_or_else(|| invalid("ambiguous path encoding"))?;
    #[cfg(windows)]
    let text = text.strip_prefix(r"\\?\").unwrap_or(text);
    Ok(PathBuf::from(text.to_lowercase()))
}

fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
    }
    #[cfg(unix)]
    metadata.is_symlink()
}

fn check_file(path: &Path) -> io::Result<()> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if is_link(&metadata) {
        return Err(invalid("app file aliases a different path"));
    }
    // A directory in place of state or an import is a recoverable read
    // failure. Special files can block or cause side effects on open.
    if !metadata.is_file() && !metadata.is_dir() {
        return Err(invalid("expected a regular file"));
    }
    if metadata.is_file() {
        #[cfg(unix)]
        let count = std::os::unix::fs::MetadataExt::nlink(&metadata);
        #[cfg(windows)]
        let count = {
            use std::os::windows::fs::OpenOptionsExt;
            // No data access. The std link count accessor is nightly-only.
            let file = fs::File::options().access_mode(0).open(path)?;
            winapi_util::file::information(file)?.number_of_links()
        };
        if count != 1 {
            return Err(invalid("app file has multiple hard links"));
        }
    }
    Ok(())
}

const CURRENT_SCHEMA_VERSION: u64 = 1;

// Decode the version before a map can collapse duplicate keys. Keep
// everything else as JSON for tolerant, per-field recovery.
#[derive(serde::Deserialize)]
struct StateDocument {
    #[serde(rename = "schemaVersion")]
    version: u64,
    #[serde(flatten)]
    fields: serde_json::Map<String, Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadReport {
    Fresh,
    Loaded,
    Migrated(LegacySourceKind),
    WriteProtected,
}

pub struct Store {
    paths: StorePaths,
    identity: AppIdentity,
    platform: PlatformKind,
    problem: Option<StoreProblem>,
    snapshot: Option<Snapshot>,
    pending: Option<Result<Option<Snapshot>, StoreProblem>>,
    sequence: u64,
}

enum Read {
    Saved(AppState, Snapshot),
    Imported(AppState, LegacySourceKind),
    Nothing,
}

impl Store {
    pub fn state_file(&self) -> &Path {
        self.paths.state_file()
    }
    pub fn lock_file(&self) -> &Path {
        self.paths.lock_file()
    }
    pub fn is_write_protected(&self) -> bool {
        !matches!(self.problem, None | Some(StoreProblem::SaveFailed))
    }

    pub fn problem(&self) -> Option<StoreProblem> {
        self.problem
    }

    pub fn load(
        identity: &AppIdentity,
        platform: PlatformKind,
        paths: StorePaths,
        prod_legacy_reader: impl FnOnce() -> Result<Option<LegacySnapshot>, String>,
        sink: &mut dyn Sink,
    ) -> (Self, AppState, LoadReport) {
        let mut store = Self {
            paths,
            identity: *identity,
            platform,
            problem: None,
            snapshot: None,
            pending: None,
            sequence: 0,
        };
        let defaults = || AppState {
            settings: Settings::default(),
            bindings: default_bindings(platform, identity.hotkey_profile),
            regions: Vec::new(),
            onboarding: OnboardingState::default(),
        };
        match store.read(prod_legacy_reader, sink) {
            Ok(Read::Saved(state, snapshot)) => {
                store.snapshot = Some(snapshot);
                (store, state, LoadReport::Loaded)
            }
            Ok(Read::Imported(state, kind)) => {
                if let Err(error) = store.save(&state, sink) {
                    sink.line("store: migration write failed", &[("error", error)]);
                }
                (store, state, LoadReport::Migrated(kind))
            }
            Ok(Read::Nothing) => (store, defaults(), LoadReport::Fresh),
            Err(problem) => {
                store.problem = Some(problem);
                (store, defaults(), LoadReport::WriteProtected)
            }
        }
    }

    fn read(
        &self,
        legacy: impl FnOnce() -> Result<Option<LegacySnapshot>, String>,
        sink: &mut dyn Sink,
    ) -> Result<Read, StoreProblem> {
        let profile = self.identity.hotkey_profile;
        let platform = self.platform;
        match self.paths.state_file.read_state() {
            Ok(Some(snapshot)) => match serde_json::from_slice::<StateDocument>(&snapshot.bytes) {
                Ok(StateDocument {
                    version: CURRENT_SCHEMA_VERSION,
                    fields,
                }) => {
                    let state =
                        decode_state(&Value::Object(fields), platform, profile, decode_binding);
                    Ok(Read::Saved(state, snapshot))
                }
                Ok(StateDocument { version, .. }) if version > CURRENT_SCHEMA_VERSION => {
                    sink.line(
                        "store: unsupported-schema",
                        &[("version", version.to_string())],
                    );
                    Err(StoreProblem::Newer)
                }
                _ => {
                    sink.line("store: corrupt", &[]);
                    Err(StoreProblem::Damaged)
                }
            },
            Ok(None) => {
                let source = legacy::read_source(
                    self.paths.migrate_from.as_ref(),
                    &self.identity,
                    platform,
                    legacy,
                )
                .map_err(|error| {
                    sink.line("store: legacy unreadable", &[("error", error)]);
                    StoreProblem::ImportFailed
                })?;
                let Some((kind, state)) = source.and_then(|(kind, snapshot)| {
                    legacy::decode_legacy(&snapshot, platform, profile).map(|s| (kind, s))
                }) else {
                    return Ok(Read::Nothing);
                };
                sink.line(
                    "store: migrated",
                    &[
                        ("source", kind.name().into()),
                        ("bindings", state.bindings.len().to_string()),
                        ("regions", state.regions.len().to_string()),
                    ],
                );
                Ok(Read::Imported(state, kind))
            }
            Err(e) => {
                sink.line("store: unreadable", &[("error", e.to_string())]);
                Err(StoreProblem::CannotOpen)
            }
        }
    }

    pub fn read_again(
        &mut self,
        legacy: impl FnOnce() -> Result<Option<LegacySnapshot>, String>,
        sink: &mut dyn Sink,
    ) -> Result<Reread, StoreProblem> {
        let (answer, pending) = match self.read(legacy, sink) {
            Ok(Read::Saved(state, snapshot)) => (Ok(Reread::Saved(state)), Ok(Some(snapshot))),
            Ok(Read::Imported(state, _)) => (Ok(Reread::Imported(state)), Ok(None)),
            Ok(Read::Nothing) => (Ok(Reread::Nothing), Ok(None)),
            Err(error) => (Err(error), Err(error)),
        };
        self.pending = Some(pending);
        answer
    }

    pub fn adopt(&mut self) {
        if let Some(pending) = self.pending.take() {
            self.problem = pending.as_ref().err().copied();
            self.snapshot = pending.ok().flatten();
        }
    }

    pub fn save(&mut self, state: &AppState, sink: &mut dyn Sink) -> Result<bool, String> {
        if self.is_write_protected() {
            sink.line(
                "store: write-skipped",
                &[("reason", "write-protected".into())],
            );
            return Ok(false);
        }
        let sequence = self.sequence;
        self.sequence += 1;
        let result = serde_json::to_vec(&encode_state(state))
            .map_err(|e| WriteError::Write(e.into()))
            .and_then(|bytes| {
                self.paths
                    .state_file
                    .atomic_write(bytes, self.snapshot.as_ref(), sequence)
            });
        match result {
            Ok(snapshot) => {
                self.snapshot = Some(snapshot);
                self.pending = None;
                self.problem = None;
                Ok(true)
            }
            Err(error) => {
                self.problem = Some(match error {
                    WriteError::Changed => StoreProblem::Changed,
                    _ => StoreProblem::SaveFailed,
                });
                Err(error.to_string())
            }
        }
    }

    pub fn keep(&mut self, state: &AppState, sink: &mut dyn Sink) -> Result<(), StoreProblem> {
        let sequence = self.sequence;
        self.sequence += 1;
        self.pending = None;
        let result = serde_json::to_vec(&encode_state(state))
            .map_err(|e| WriteError::Write(e.into()))
            .and_then(|bytes| {
                self.paths
                    .state_file
                    .keep(bytes, sequence, &self.paths.reserved, sink)
            });
        match result {
            Ok(snapshot) => {
                self.snapshot = Some(snapshot);
                self.problem = None;
                Ok(())
            }
            Err(error) => {
                let problem = match error {
                    WriteError::Changed => StoreProblem::Changed,
                    WriteError::Read(_) => StoreProblem::CannotOpen,
                    WriteError::Write(_) => self.problem.unwrap_or(StoreProblem::SaveFailed),
                };
                self.problem = Some(problem);
                Err(problem)
            }
        }
    }
}

// A dangling link is not an absent store.
fn confirmed_missing(path: &Path, error: &io::Error) -> bool {
    error.kind() == ErrorKind::NotFound
        && fs::symlink_metadata(path).is_err_and(|e| e.kind() == ErrorKind::NotFound)
}

fn encode_state(state: &AppState) -> Value {
    let settings = state.settings;
    let onboarding = state.onboarding;
    let bindings: Vec<_> = state
        .bindings
        .iter()
        .map(|b| {
            let chord = b.chord.map(|chord| {
                let m = chord.mods;
                let modifiers: Vec<_> = [
                    (m.ctrl, "ctrl"),
                    (m.alt, "alt"),
                    (m.shift, "shift"),
                    (m.meta, "meta"),
                ]
                .into_iter()
                .filter_map(|(held, name)| held.then_some(name))
                .collect();
                json!({"physical":chord.physical,"logical":chord.logical,"modifiers":modifiers})
            });
            json!({"command":b.command.json_name(),"chord":chord})
        })
        .collect();
    let regions: Vec<_> = state
        .regions
        .iter()
        .map(|r| {
            json!({
                    "id":r.id, "name":r.name, "cols":r.cols, "rows":r.rows,
                    "c0":r.c0, "c1":r.c1, "r0":r.r0, "r1":r.r1,
            })
        })
        .collect();
    json!({
        "schemaVersion":CURRENT_SCHEMA_VERSION,
        "settings": {
            "gridCols": settings.grid_cols,
            "gridRows": settings.grid_rows,
            "gaps": settings.gaps,
            "gapSize": settings.gap_size,
        },
        "bindings":bindings, "regions":regions,
        "onboarding":{
            "onboarded":onboarding.onboarded,
            "onboardingStarted":onboarding.onboarding_started,
            "accessibilityPrompted":onboarding.accessibility_prompted,
        },
    })
}

fn decode_state(
    document: &Value,
    platform: PlatformKind,
    profile: HotkeyProfile,
    binding: fn(&Value) -> Option<Binding>,
) -> AppState {
    let mut seen = HashSet::new();
    let regions: Vec<_> = document["regions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(decode_region)
        .filter(|r| seen.insert(r.id.clone()))
        .collect();
    let stored: Vec<_> = document["bindings"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(binding)
        .collect();
    let onboarding = &document["onboarding"];
    AppState {
        settings: decode_settings(&document["settings"]),
        bindings: complete_bindings(&stored, &regions, &default_bindings(platform, profile)),
        regions,
        onboarding: OnboardingState {
            onboarded: onboarding["onboarded"].as_bool().unwrap_or(false),
            onboarding_started: onboarding["onboardingStarted"].as_bool().unwrap_or(false),
            accessibility_prompted: onboarding["accessibilityPrompted"]
                .as_bool()
                .unwrap_or(false),
        },
    }
}

fn decode_settings(value: &Value) -> Settings {
    // Clamp signed Dart settings before narrowing to the core's unsigned axes.
    let number = |key: &str, fallback: u32| {
        value[key]
            .as_i64()
            .map(|n| n.clamp(0, i64::from(u32::MAX)) as u32)
            .unwrap_or(fallback)
    };
    let defaults = Settings::default();
    Settings {
        grid_cols: number("gridCols", defaults.grid_cols),
        grid_rows: number("gridRows", defaults.grid_rows),
        gap_size: number("gapSize", defaults.gap_size),
        gaps: value["gaps"].as_bool().unwrap_or(defaults.gaps),
    }
    .clamped()
}

fn decode_region(value: &Value) -> Option<CustomRegion> {
    let name = value["name"].as_str()?;
    let number = |key: &str| u32::try_from(value[key].as_u64()?).ok();
    CustomRegion::new(
        value["id"].as_str()?.into(),
        name.into(),
        number("cols")?,
        number("rows")?,
        number("c0")?,
        number("c1")?,
        number("r0")?,
        number("r1")?,
    )
}

fn decode_binding(value: &Value) -> Option<Binding> {
    let command = CommandRef::try_parse(value["command"].as_str()?)?;
    let chord = value.get("chord")?;
    if chord.is_null() {
        return Some(Binding::unbound(command));
    }
    let physical = u32::try_from(chord["physical"].as_u64()?).ok()?;
    let logical = chord["logical"].as_u64()?;
    let mut mods = Mods::NONE;
    for name in chord["modifiers"].as_array()? {
        match name.as_str()? {
            "ctrl" => mods.ctrl = true,
            "alt" => mods.alt = true,
            "shift" => mods.shift = true,
            "meta" => mods.meta = true,
            _ => return None,
        }
    }
    if !is_bindable(physical) || logical == 0 || mods.is_empty() {
        return None;
    }
    Some(Binding {
        command,
        chord: Some(KeyChord {
            physical,
            logical,
            mods,
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use legacy::{LegacySnapshot, LegacySourceKind, LegacyValue};
    use orthant_core::chord::hid;
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("orthant-store-{}-{n}", std::process::id()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn mac(&self) -> OsBaseDirs {
            OsBaseDirs::Mac {
                library: self.0.join("Library"),
                account_library: self.0.join("Library"),
            }
        }

        fn windows(&self) -> OsBaseDirs {
            OsBaseDirs::Windows {
                app_data: self.0.join("Roaming"),
            }
        }

        fn paths(&self, migrate_from: Option<PathBuf>) -> StorePaths {
            let flags = Flags {
                state_dir: Some(self.0.join("dev")),
                migrate_from,
                ..Flags::default()
            };
            StorePaths::resolve(&AppIdentity::dev(), &flags, &self.mac()).unwrap()
        }

        fn load(
            &self,
            source: Option<PathBuf>,
            log: &mut Vec<String>,
        ) -> (Store, AppState, LoadReport) {
            Store::load(
                &AppIdentity::dev(),
                PlatformKind::Mac,
                self.paths(source),
                || panic!("dev must never read production preferences"),
                log,
            )
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[cfg(unix)]
    use std::os::unix::fs::{symlink as link_dir, symlink as link_file};

    #[cfg(windows)]
    use std::os::windows::fs::symlink_file as link_file;

    #[cfg(windows)]
    fn link_dir(target: &Path, alias: &Path) -> std::io::Result<()> {
        // mklink interprets forward path separators as command switches.
        let output = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(alias.components().collect::<PathBuf>())
            .arg(target.components().collect::<PathBuf>())
            .output()?;
        assert!(output.status.success(), "{output:?}");
        Ok(())
    }

    fn reject(dirs: &OsBaseDirs, path: &Path, state: bool) {
        let flags = if state {
            Flags {
                state_dir: Some(path.into()),
                ..Flags::default()
            }
        } else {
            Flags {
                migrate_from: Some(path.into()),
                ..Flags::default()
            }
        };
        let result = StorePaths::resolve(&AppIdentity::dev(), &flags, dirs);
        assert!(result.is_err(), "accepted {flags:?}");
    }

    #[test]
    fn dev_protects_both_the_account_and_effective_library() {
        let fixture = Fixture::new();
        let effective = fixture.0.join("effective/Library");
        let account = fixture.0.join("account/Library");
        let dirs = OsBaseDirs::Mac {
            library: effective.clone(),
            account_library: account.clone(),
        };
        for library in [&effective, &account] {
            let support = library.join("Application Support");
            let production = support.join("app.orthant.orthant");
            let preferences = library.join("Preferences");
            for path in [&production, &preferences] {
                reject(&dirs, path, true);
                reject(&dirs, &path.join("missing"), true);
                reject(&dirs, &path.join("state.json"), false);
            }
            reject(&dirs, &support, true);
            let plist = preferences.join("app.orthant.orthant.plist");
            reject(&dirs, &plist, false);
            assert!(!library.exists());
            fs::create_dir_all(&preferences).unwrap();
            let external = library.join("external.plist");
            fs::write(&external, "private").unwrap();
            link_file(&external, &plist).unwrap();
            reject(&dirs, &external, false);
        }
        let paths = StorePaths::resolve(&AppIdentity::dev(), &Flags::default(), &dirs).unwrap();
        assert_eq!(
            paths.state_file(),
            effective
                .canonicalize()
                .unwrap()
                .join("Application Support/app.orthant.dev/state.json")
        );
    }

    #[test]
    fn a_changed_state_parent_before_load_does_not_trigger_migration() {
        let fixture = Fixture::new();
        let dir = fixture.0.join("dev");
        fs::create_dir(&dir).unwrap();
        let paths = fixture.paths(None);
        fs::rename(&dir, fixture.0.join("old")).unwrap();
        let other = fixture.0.join("other");
        fs::create_dir(&other).unwrap();
        link_dir(&other, &dir).unwrap();
        let (store, state, _) = Store::load(
            &AppIdentity::prod(),
            PlatformKind::Mac,
            paths,
            || panic!("unconfirmed absence must not migrate"),
            &mut vec![],
        );
        assert_protected(store, state, HotkeyProfile::Prod);
        assert_eq!(fs::read_dir(other).unwrap().count(), 0);
    }

    #[test]
    fn migration_refuses_a_redirected_source_after_preflight() {
        let fixture = Fixture::new();
        let dir = fixture.0.join("export");
        fs::create_dir(&dir).unwrap();
        let paths = fixture.paths(Some(dir.join("source.json")));
        fs::rename(&dir, fixture.0.join("old")).unwrap();
        let other = fixture.0.join("other");
        fs::create_dir(&other).unwrap();
        fs::write(
            other.join("source.json"),
            br#"{"flutter.orthant.onboarded.v1":true}"#,
        )
        .unwrap();
        link_dir(&other, &dir).unwrap();
        let (store, state, _) = Store::load(
            &AppIdentity::dev(),
            PlatformKind::Mac,
            paths,
            || panic!("no auto migration"),
            &mut vec![],
        );
        assert_protected(store, state, HotkeyProfile::Dev);
        assert!(!fixture.0.join("dev").exists());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn instance_lock_refuses_a_redirected_parent_after_preflight() {
        let fixture = Fixture::new();
        let mut paths = fixture.paths(None);
        let other = fixture.0.join("other");
        fs::create_dir(&other).unwrap();
        link_dir(&other, fixture.0.join("dev")).unwrap();
        let result = crate::acquire_instance(AppIdentity::dev(), &mut paths);
        assert!(!other.join("instance.lock").exists());
        assert!(result.is_err());
    }

    #[test]
    fn dev_path_guard_rejects_prod_ancestors_children_symlinks_and_case_variants() {
        let fixture = Fixture::new();
        for (dirs, prod, dev, file) in [
            (
                fixture.mac(),
                "Library/Application Support/app.orthant.orthant",
                "Library/Application Support/app.orthant.dev",
                "state.json",
            ),
            (
                fixture.mac(),
                "Library/Preferences",
                "Library/Application Support/app.orthant.dev",
                "app.orthant.orthant.plist",
            ),
            (
                fixture.windows(),
                "Roaming/Orthant/Orthant",
                "Roaming/Orthant/OrthantDev",
                "shared_preferences.json",
            ),
        ] {
            let prod = fixture.0.join(prod);
            let parent = prod.parent().unwrap();
            let leaf = prod.file_name().unwrap().to_str().unwrap();
            let child = prod.join("missing/sub");
            for path in [
                &prod,
                &child,
                &parent.join("missing/..").join(leaf),
                &parent.join(leaf.to_uppercase()),
                &parent.join(leaf.to_lowercase()),
            ] {
                reject(&dirs, path, true);
                reject(&dirs, path, false);
            }
            reject(&dirs, parent, true);
            assert!(!prod.exists());
            fs::create_dir_all(prod.join("existing")).unwrap();
            fs::write(prod.join(file), "private").unwrap();
            let alias = fixture.0.join(format!("alias-{leaf}"));
            link_dir(&prod, &alias).unwrap();
            let deep = fixture.0.join(format!("inner-{leaf}"));
            let existing = prod.join("existing");
            link_dir(&existing, &deep).unwrap();
            for path in [
                &alias,
                &alias.join("sub"),
                &deep.join(".."),
                &fixture
                    .0
                    .join("missing/..")
                    .join(alias.file_name().unwrap()),
            ] {
                reject(&dirs, path, true);
                reject(&dirs, &path.join(file), false);
            }
            let source = fixture.0.join(format!("alias-{file}"));
            link_file(prod.join(file), &source).unwrap();
            reject(&dirs, &source, false);
            let paths = StorePaths::resolve(&AppIdentity::dev(), &Flags::default(), &dirs).unwrap();
            assert!(
                paths
                    .state_file()
                    .ends_with(Path::new(dev).join("state.json"))
            );
            assert!(
                paths
                    .lock_file()
                    .ends_with(Path::new(dev).join("instance.lock"))
            );
            assert!(!fixture.0.join(dev).exists());
            assert!(!child.exists());
            assert_eq!(fs::read(prod.join(file)).unwrap(), b"private");
        }
        assert!(fixture.paths(None).state_file().ends_with("dev/state.json"));
    }

    #[test]
    fn dev_rejects_production_paths_even_if_their_leaf_is_redirected() {
        let fixture = Fixture::new();
        let dirs = fixture.windows();
        let prod = fixture.0.join("Roaming/Orthant/Orthant");
        fs::create_dir_all(&prod).unwrap();
        let outside = fixture.0.join("outside");
        fs::create_dir(&outside).unwrap();
        let redirected = prod.join("redirected");
        link_dir(&outside, &redirected).unwrap();
        reject(&dirs, &redirected, true);
        let legacy = outside.join("prefs.json");
        fs::write(&legacy, "private").unwrap();
        let alias = prod.join("shared_preferences.json");
        link_file(&legacy, &alias).unwrap();
        reject(&dirs, &alias, false);
        assert_eq!(fs::read(&legacy).unwrap(), b"private");
    }

    #[test]
    fn dev_rejects_external_targets_of_production_state_and_lock_links() {
        let fixture = Fixture::new();
        let outside = fixture.0.join("outside");
        fs::create_dir(&outside).unwrap();
        for (dirs, prod) in [
            (
                fixture.mac(),
                "Library/Application Support/app.orthant.orthant",
            ),
            (fixture.windows(), "Roaming/Orthant/Orthant"),
        ] {
            let prod = fixture.0.join(prod);
            fs::create_dir_all(&prod).unwrap();
            for leaf in ["state.json", "instance.lock"] {
                let target = outside.join(leaf);
                fs::write(&target, "private").unwrap();
                link_file(&target, prod.join(leaf)).unwrap();
                reject(&dirs, &outside, true);
                reject(&dirs, &target, false);
                assert!(StorePaths::resolve(&AppIdentity::dev(), &Flags::default(), &dirs).is_ok());
                assert_eq!(fs::read(&target).unwrap(), b"private");
                fs::remove_file(prod.join(leaf)).unwrap();
            }
        }
    }

    #[test]
    fn dev_rejects_external_targets_of_production_preferences_links() {
        let fixture = Fixture::new();
        for (dirs, prod, name) in [
            (
                fixture.mac(),
                "Library/Preferences/app.orthant.orthant.plist",
                "snapshot.plist",
            ),
            (
                fixture.windows(),
                "Roaming/Orthant/Orthant/shared_preferences.json",
                "snapshot.json",
            ),
        ] {
            let prod = fixture.0.join(prod);
            fs::create_dir_all(prod.parent().unwrap()).unwrap();
            let target = fixture.0.join(name);
            fs::write(&target, "private").unwrap();
            link_file(&target, &prod).unwrap();
            reject(&dirs, &target, false);
            assert!(StorePaths::resolve(&AppIdentity::dev(), &Flags::default(), &dirs).is_ok());
            assert_eq!(fs::read(&target).unwrap(), b"private");
        }
    }

    #[test]
    fn dev_rejects_external_targets_of_dangling_production_links_before_creation() {
        let fixture = Fixture::new();
        let outside = fixture.0.join("missing");
        for (dirs, prod) in [
            (
                fixture.mac(),
                "Library/Application Support/app.orthant.orthant/state.json",
            ),
            (fixture.windows(), "Roaming/Orthant/Orthant/state.json"),
        ] {
            let prod = fixture.0.join(prod);
            fs::create_dir_all(prod.parent().unwrap()).unwrap();
            let relative = Path::new("..")
                .join("..")
                .join("..")
                .join("missing")
                .join("state.json");
            for target in [outside.join("state.json"), relative] {
                link_file(&target, &prod).unwrap();
                reject(&dirs, &outside, true);
                // Creating an ancestor directory at the link target also
                // changes what production would find when it opens the link.
                reject(&dirs, &outside.join("state.json").join("nested"), true);
                assert!(!outside.exists());
                assert!(fs::symlink_metadata(&prod).unwrap().is_symlink());
                assert!(StorePaths::resolve(&AppIdentity::dev(), &Flags::default(), &dirs).is_ok());
                fs::remove_file(&prod).unwrap();
            }
        }
    }

    #[test]
    fn dev_rejects_aliased_generated_files_and_ambiguous_links() {
        let fixture = Fixture::new();
        let prod = fixture.0.join("Library/Preferences");
        fs::create_dir_all(&prod).unwrap();
        let prefs = prod.join("app.orthant.orthant.plist");
        fs::write(&prefs, "private").unwrap();
        let dir = fixture.0.join("dev");
        fs::create_dir(&dir).unwrap();
        for leaf in ["instance.lock", "state.json", "source.plist"] {
            let alias = dir.join(leaf);
            let state = leaf != "source.plist";
            let arg = if state { &dir } else { &alias };
            for target in [&prefs, &prod.join("missing")] {
                link_file(target, &alias).unwrap();
                reject(&fixture.mac(), arg, state);
                fs::remove_file(&alias).unwrap();
            }
            fs::hard_link(&prefs, &alias).unwrap();
            reject(&fixture.mac(), arg, state);
            fs::remove_file(alias).unwrap();
        }
        assert_eq!(fs::read(prefs).unwrap(), b"private");
        assert_eq!(fs::read_dir(dir).unwrap().count(), 0);
    }

    #[test]
    fn dev_checks_the_default_location_and_rejects_migration_from_its_own_files() {
        let fixture = Fixture::new();
        let support = fixture.0.join("Library/Application Support");
        let prod = support.join("app.orthant.orthant");
        fs::create_dir_all(&prod).unwrap();
        let flags = Flags::default();
        let dev = support.join("app.orthant.dev");
        link_dir(&prod, &dev).unwrap();
        assert!(StorePaths::resolve(&AppIdentity::dev(), &flags, &fixture.mac()).is_err());
        for name in ["instance.lock", "state.json"] {
            let dir = fixture.0.join("dev");
            let flags = Flags {
                state_dir: Some(dir.clone()),
                migrate_from: Some(dir.join(name)),
                ..Flags::default()
            };
            assert!(StorePaths::resolve(&AppIdentity::dev(), &flags, &fixture.mac()).is_err());
            assert!(!dir.exists());
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_dev_guard_refuses_ambiguous_names_and_verbatim_production_aliases() {
        let fixture = Fixture::new();
        let prod = fixture.0.join("Roaming/Orthant/Orthant");
        fs::create_dir_all(&prod).unwrap();
        for path in [
            prod.canonicalize().unwrap(),
            prod.with_file_name("Orthant."),
            prod.with_file_name("Orthant "),
            prod.with_file_name("Orthant:stream"),
            PathBuf::from(r"C:Orthant"),
        ] {
            reject(&fixture.windows(), &path, true);
            reject(&fixture.windows(), &path, false);
        }
    }

    fn region() -> Value {
        json!({"id":"r","name":"Left ⅔","cols":3,"rows":1,"c0":0,"c1":1,"r0":0,"r1":0})
    }

    fn custom_state() -> AppState {
        let mut bindings = default_bindings(PlatformKind::Mac, HotkeyProfile::Dev);
        bindings[1].chord = None;
        bindings[2].chord = Some(KeyChord {
            physical: hid::P,
            logical: 122,
            mods: Mods {
                ctrl: true,
                meta: true,
                ..Mods::NONE
            },
        });
        bindings.push(Binding {
            command: CommandRef::Custom("r".into()),
            chord: KeyChord::us(
                hid::S,
                Mods {
                    alt: true,
                    shift: true,
                    ..Mods::NONE
                },
            ),
        });
        AppState {
            settings: Settings {
                grid_cols: 4,
                grid_rows: 7,
                gaps: true,
                gap_size: 12,
            },
            bindings,
            regions: vec![
                CustomRegion::new("r".into(), "Left ⅔".into(), 3, 1, 0, 1, 0, 0).unwrap(),
            ],
            onboarding: OnboardingState {
                onboarded: true,
                onboarding_started: false,
                accessibility_prompted: true,
            },
        }
    }

    fn damaged(fixture: &Fixture) -> Store {
        let dir = fixture.0.join("dev");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("state.json"), "damaged").unwrap();
        fixture.load(None, &mut vec![]).0
    }

    #[cfg(target_os = "macos")]
    fn assert_read_only_handles(path: &Path) -> io::Result<()> {
        use std::{io::Write, os::unix::fs::MetadataExt};

        let expected = fs::metadata(path)?;
        let mut pinned = false;
        for entry in fs::read_dir("/dev/fd")? {
            // Opening /dev/fd duplicates a descriptor with its original access mode.
            let Ok(mut file) = fs::File::open(entry?.path()) else {
                continue;
            };
            let actual = file.metadata()?;
            if (actual.dev(), actual.ino()) != (expected.dev(), expected.ino()) {
                continue;
            }
            assert_eq!(
                file.write(&[]).map_err(|error| error.raw_os_error()),
                Err(Some(libc::EBADF)),
                "writable handle for {}",
                path.display()
            );
            pinned = true;
        }
        assert!(pinned, "identity handle missing for {}", path.display());
        Ok(())
    }

    #[cfg(target_os = "macos")]
    fn assert_staged_file_is_read_only(path: &Path) -> io::Result<()> {
        let temp = path.with_file_name(format!("state.json.tmp.{}.0", std::process::id()));
        assert_read_only_handles(&temp)
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn save_closes_its_writer_before_the_final_check() {
        let fixture = Fixture::new();
        let dir = fixture.0.join("dev");
        fs::create_dir(&dir).unwrap();
        let state = custom_state();
        fs::write(dir.join("state.json"), encode_state(&state).to_string()).unwrap();
        let (mut store, mut state, report) = fixture.load(None, &mut vec![]);
        assert_eq!(report, LoadReport::Loaded);
        state.settings.grid_rows = 8;
        store.paths.state_file.fault = Some((files::Step::Check, assert_staged_file_is_read_only));
        assert_eq!(store.save(&state, &mut vec![]), Ok(true));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn keep_closes_its_writers_before_the_final_check() {
        let fixture = Fixture::new();
        let mut store = damaged(&fixture);
        store.paths.state_file.fault = Some((files::Step::Check, |path| {
            assert_staged_file_is_read_only(path)?;
            assert_read_only_handles(&path.with_file_name("state.old.json"))
        }));
        assert_eq!(store.keep(&custom_state(), &mut vec![]), Ok(()));
    }

    #[test]
    fn keep_copies_then_replaces() {
        use StoreProblem::*;
        for (problem, bytes) in [
            (Damaged, b"\xffbroken".as_slice()),
            (Newer, br#"{"schemaVersion":2}"#),
            (Changed, b"another writer"),
        ] {
            let fixture = Fixture::new();
            let dir = fixture.0.join("dev");
            fs::create_dir(&dir).unwrap();
            let file = dir.join("state.json");
            if problem != Changed {
                fs::write(&file, bytes).unwrap();
            }
            let (mut store, state, _) = fixture.load(None, &mut vec![]);
            if problem == Changed {
                fs::write(&file, bytes).unwrap();
                assert!(store.save(&state, &mut vec![]).is_err());
            }
            assert_eq!(store.problem(), Some(problem));
            let mut log = vec![];
            assert_eq!(store.keep(&custom_state(), &mut log), Ok(()));
            assert_eq!(log, ["[orthant] store: kept file=state.old.json"]);
            assert_eq!(fs::read(dir.join("state.old.json")).unwrap(), bytes);
            assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
            assert_eq!(store.problem(), None);
            assert_eq!(fixture.load(None, &mut vec![]).1, custom_state());
            assert_eq!(store.save(&state, &mut vec![]), Ok(true));
            assert_eq!(fixture.load(None, &mut vec![]).1, state);
        }
    }

    #[test]
    fn keep_never_reuses_a_name() {
        let fixture = Fixture::new();
        let mut store = damaged(&fixture);
        let dir = fixture.0.join("dev");
        let first = dir.join("state.old.json");
        let second = dir.join("state.old-2.json");
        fs::write(&first, "first").unwrap();
        fs::write(&second, "second").unwrap();
        let mut log = vec![];
        assert_eq!(store.keep(&custom_state(), &mut log), Ok(()));
        assert_eq!(fs::read(first).unwrap(), b"first");
        assert_eq!(fs::read(second).unwrap(), b"second");
        assert_eq!(fs::read(dir.join("state.old-3.json")).unwrap(), b"damaged");
        assert_eq!(log, ["[orthant] store: kept file=state.old-3.json"]);
    }

    #[test]
    fn a_backup_never_creates_a_missing_import_or_production_target() {
        let fixture = Fixture::new();
        let dir = fixture.0.join("dev");
        fs::create_dir(&dir).unwrap();
        let source = dir.join("state.old.json");
        let target = dir.join("state.old-2.json");
        let prefs = fixture
            .0
            .join("Library/Preferences/app.orthant.orthant.plist");
        fs::create_dir_all(prefs.parent().unwrap()).unwrap();
        link_file(&target, &prefs).unwrap();
        let (mut store, _, _) = fixture.load(Some(source.clone()), &mut vec![]);
        assert_eq!(store.problem(), Some(StoreProblem::ImportFailed));
        fs::write(store.state_file(), "appeared").unwrap();
        assert_eq!(store.keep(&custom_state(), &mut vec![]), Ok(()));
        assert!(!source.exists());
        assert!(!target.exists());
        assert_eq!(fs::read(dir.join("state.old-3.json")).unwrap(), b"appeared");
    }

    #[test]
    fn losing_the_checked_copy_keeps_the_original() {
        for replaced in [false, true] {
            let fixture = Fixture::new();
            let mut store = damaged(&fixture);
            store.paths.state_file.fault = Some((
                files::Step::Replace,
                if replaced {
                    |path| {
                        let new = path.with_file_name("other");
                        fs::write(&new, "not ours")?;
                        fs::rename(new, path.with_file_name("state.old.json"))
                    }
                } else {
                    |path| fs::write(path.with_file_name("state.old.json"), "broken")
                },
            ));
            assert_eq!(
                store.keep(&custom_state(), &mut vec![]),
                Err(StoreProblem::Damaged)
            );
            assert_eq!(fs::read(store.state_file()).unwrap(), b"damaged");
            let copy = store.state_file().with_file_name("state.old.json");
            if replaced {
                assert_eq!(fs::read(copy).unwrap(), b"not ours");
            } else {
                assert!(!copy.exists());
            }
        }
    }

    #[test]
    fn keep_fails_cleanly_at_every_step() {
        use files::Step::*;
        for step in [Create, Write, Sync, Read, Compare, Check, Replace] {
            let fixture = Fixture::new();
            let mut store = damaged(&fixture);
            let dir = fixture.0.join("dev");
            let first = dir.join("state.old.json");
            fs::write(&first, "first").unwrap();
            store.paths.state_file.fault = Some((
                step,
                if step == Compare {
                    |path| fs::write(path.with_file_name("state.old-2.json"), "bad copy")
                } else {
                    |_| Err(io::Error::other("injected"))
                },
            ));
            let mut log = vec![];
            assert_eq!(
                store.keep(&custom_state(), &mut log),
                Err(StoreProblem::Damaged),
                "{step:?}"
            );
            assert_eq!(store.problem(), Some(StoreProblem::Damaged));
            assert!(store.is_write_protected());
            assert_eq!(fs::read(store.state_file()).unwrap(), b"damaged");
            assert_eq!(fs::read(first).unwrap(), b"first");
            assert_eq!(fs::read_dir(dir).unwrap().count(), 2);
            assert!(log.is_empty());
        }
    }

    #[test]
    fn save_never_replaces_a_file_changed_after_staging() {
        let fixture = Fixture::new();
        let dir = fixture.0.join("dev");
        fs::create_dir(&dir).unwrap();
        let state = custom_state();
        fs::write(dir.join("state.json"), encode_state(&state).to_string()).unwrap();
        let (mut store, mut state, report) = fixture.load(None, &mut vec![]);
        assert_eq!(report, LoadReport::Loaded);
        state.settings.grid_rows = 8;
        store.paths.state_file.fault = Some((files::Step::Check, |path| fs::write(path, "last")));
        assert!(store.save(&state, &mut vec![]).is_err());
        assert_eq!(store.problem(), Some(StoreProblem::Changed));
        assert_eq!(fs::read(dir.join("state.json")).unwrap(), b"last");
        assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
    }

    #[test]
    fn a_file_that_changes_before_the_answer_is_never_lost() {
        use files::Step::*;
        for step in [None, Some(Check), Some(Replace)] {
            for in_place in [false, true] {
                let fixture = Fixture::new();
                let mut store = damaged(&fixture);
                let file = store.state_file().to_owned();
                assert_eq!(
                    store.read_again(|| Ok(None), &mut vec![]),
                    Err(StoreProblem::Damaged)
                );
                fs::write(&file, "at answer").unwrap();
                if let Some(step) = step {
                    store.paths.state_file.fault = Some((
                        step,
                        if in_place {
                            |path| fs::write(path, "last")
                        } else {
                            |path| {
                                let new = path.with_file_name("other");
                                fs::write(&new, "last")?;
                                fs::rename(new, path)
                            }
                        },
                    ));
                }
                let answer = store.keep(&custom_state(), &mut vec![]);
                let old = file.with_file_name("state.old.json");
                if step.is_some() {
                    assert_eq!(answer, Err(StoreProblem::Changed), "{step:?} {in_place}");
                    assert_eq!(store.problem(), Some(StoreProblem::Changed));
                    assert_eq!(fs::read(&file).unwrap(), b"last");
                    assert!(!old.exists());
                    assert_eq!(fs::read_dir(file.parent().unwrap()).unwrap().count(), 1);
                } else {
                    assert_eq!(answer, Ok(()));
                    assert_eq!(fs::read(old).unwrap(), b"at answer");
                    assert_eq!(fixture.load(None, &mut vec![]).1, custom_state());
                }
            }
        }
        let fixture = Fixture::new();
        let mut store = damaged(&fixture);
        fs::remove_file(store.state_file()).unwrap();
        fs::create_dir(store.state_file()).unwrap();
        assert_eq!(
            store.keep(&custom_state(), &mut vec![]),
            Err(StoreProblem::CannotOpen)
        );
        assert_eq!(store.problem(), Some(StoreProblem::CannotOpen));
        assert!(store.state_file().is_dir());
    }

    #[test]
    fn a_failed_swap_back_keeps_both_versions() {
        check_stranded_file(files::Step::SwapBack, false);
    }

    #[test]
    fn a_failed_move_out_keeps_both_versions() {
        check_stranded_file(files::Step::MoveOut, false);
    }

    #[test]
    fn an_unmovable_file_is_named_in_the_log_and_never_reused() {
        check_stranded_file(files::Step::MoveOut, true);
        check_stranded_file(files::Step::SwapBack, true);
    }

    fn check_stranded_file(step: files::Step, cannot_name: bool) {
        use files::Step::*;
        let fixture = Fixture::new();
        let mut store = damaged(&fixture);
        let dir = fixture.0.join("dev");
        fs::write(dir.join("state.old-2.json"), "occupied").unwrap();
        store.paths.state_file.fault = Some((Replace, |path| fs::write(path, "last write")));
        store.paths.state_file.failures.push(step);
        let mut displaced = PathBuf::from("state.old-3.json");
        if cannot_name {
            store.paths.state_file.failures.push(NameDisplaced);
            let temp = format!("state.json.tmp.{}.0", std::process::id());
            displaced = if cfg!(windows) && step == MoveOut {
                PathBuf::from(format!("{temp}.swap")).join("previous")
            } else {
                temp.into()
            };
        }
        let mut log = vec![];
        let state = custom_state();
        let new = serde_json::to_vec(&encode_state(&state)).unwrap();
        let answer = store.keep(&state, &mut log);
        assert_eq!(fs::read(store.state_file()).unwrap(), new);
        assert_eq!(answer, Ok(()), "{step:?} {cannot_name}");
        assert_eq!(store.problem(), None);
        let check_files = || {
            assert_eq!(fs::read(dir.join("state.old.json")).unwrap(), b"damaged");
            assert_eq!(fs::read(dir.join("state.old-2.json")).unwrap(), b"occupied");
            assert_eq!(fs::read(dir.join(&displaced)).unwrap(), b"last write");
        };
        assert_eq!(
            log,
            [
                "[orthant] store: kept file=state.old.json".to_string(),
                format!("[orthant] store: kept file={}", displaced.display()),
            ]
        );
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 4);
        check_files();
        let (reopened, loaded, report) = fixture.load(None, &mut vec![]);
        assert_eq!(report, LoadReport::Loaded);
        assert_eq!(reopened.problem(), None);
        assert_eq!(loaded, state);
        store.paths.state_file.fault = None;
        store.paths.state_file.failures.clear();
        let mut next = state.clone();
        next.settings.grid_rows = 8;
        assert_eq!(store.save(&next, &mut vec![]), Ok(true));
        assert_eq!(store.keep(&state, &mut vec![]), Ok(()));
        assert_eq!(fixture.load(None, &mut vec![]).1, state);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 5);
        check_files();
    }

    #[test]
    fn temporary_names_from_an_earlier_run_never_block_the_next_attempt() {
        let fixture = Fixture::new();
        let mut store = damaged(&fixture);
        let dir = fixture.0.join("dev");
        let prefix = format!("state.json.tmp.{}", std::process::id());
        let temp = dir.join(format!("{prefix}.0"));
        let scratch = dir.join(files::scratch_name(&format!("{prefix}.0")));
        fs::write(&temp, "unfinished").unwrap();
        fs::create_dir(&scratch).unwrap();
        fs::write(scratch.join("previous"), "previous").unwrap();
        let mut log = vec![];
        assert_eq!(
            store.keep(&custom_state(), &mut log),
            Err(StoreProblem::Damaged)
        );
        assert_eq!(store.problem(), Some(StoreProblem::Damaged));
        assert_eq!(fs::read(store.state_file()).unwrap(), b"damaged");
        assert!(log.is_empty());
        assert!(
            !dir.join(files::scratch_name(&format!("{prefix}.1")))
                .exists()
        );
        assert_eq!(store.keep(&custom_state(), &mut log), Ok(()));
        assert_eq!(store.problem(), None);
        assert_eq!(fixture.load(None, &mut vec![]).1, custom_state());
        assert_eq!(fs::read(temp).unwrap(), b"unfinished");
        assert_eq!(fs::read(scratch.join("previous")).unwrap(), b"previous");
        assert_eq!(fs::read(dir.join("state.old.json")).unwrap(), b"damaged");
        assert_eq!(fs::read_dir(dir).unwrap().count(), 4);
        assert_eq!(log, ["[orthant] store: kept file=state.old.json"]);
    }

    #[test]
    fn a_failed_move_reports_what_now_occupies_the_destination() {
        use StoreProblem::*;
        for problem in [Changed, CannotOpen] {
            let fixture = Fixture::new();
            let mut store = damaged(&fixture);
            let dir = fixture.0.join("dev");
            store.paths.state_file.fault = Some((
                files::Step::MoveOut,
                if problem == Changed {
                    |path| fs::write(path, r#"{"schemaVersion":2}"#)
                } else {
                    |path| {
                        fs::remove_file(path)?;
                        fs::create_dir(path)
                    }
                },
            ));
            store.paths.state_file.failures.push(files::Step::MoveOut);
            let mut log = vec![];
            assert_eq!(store.keep(&custom_state(), &mut log), Err(problem));
            assert_eq!(store.problem(), Some(problem));
            assert_eq!(fs::read_dir(&dir).unwrap().count(), 3);
            assert_eq!(fs::read(dir.join("state.old.json")).unwrap(), b"damaged");
            assert_eq!(fs::read(dir.join("state.old-2.json")).unwrap(), b"damaged");
            assert_eq!(
                log,
                [
                    "[orthant] store: kept file=state.old.json",
                    "[orthant] store: kept file=state.old-2.json",
                ]
            );
            let (reopened, _, report) = fixture.load(None, &mut vec![]);
            assert_eq!(report, LoadReport::WriteProtected);
            if problem == Changed {
                assert_eq!(
                    fs::read(store.state_file()).unwrap(),
                    br#"{"schemaVersion":2}"#
                );
                assert_eq!(reopened.problem(), Some(Newer));
            } else {
                assert!(store.state_file().is_dir());
                assert_eq!(reopened.problem(), Some(CannotOpen));
                fs::remove_dir(store.state_file()).unwrap();
                fs::write(store.state_file(), "restored").unwrap();
            }
            store.paths.state_file.fault = None;
            store.paths.state_file.failures.clear();
            assert_eq!(store.keep(&custom_state(), &mut vec![]), Ok(()));
            assert_eq!(fixture.load(None, &mut vec![]).1, custom_state());
        }
    }

    #[cfg(windows)]
    #[test]
    fn an_editor_denying_delete_sharing_prevents_keep_until_closed() {
        use std::{io::Write, os::windows::fs::OpenOptionsExt, sync::Mutex};
        use windows::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};

        static EDITOR: Mutex<Option<fs::File>> = Mutex::new(None);
        fn edit(path: &Path) -> io::Result<()> {
            let mut file = fs::File::options()
                .write(true)
                .truncate(true)
                .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
                .open(path)?;
            file.write_all(b"last write")?;
            *EDITOR.lock().unwrap() = Some(file);
            Ok(())
        }

        for late in [true, false] {
            let fixture = Fixture::new();
            let mut store = damaged(&fixture);
            let problem = if late {
                store.paths.state_file.fault = Some((files::Step::Replace, edit));
                StoreProblem::Changed
            } else {
                edit(store.state_file()).unwrap();
                StoreProblem::Damaged
            };
            let dir = fixture.0.join("dev");
            let mut log = vec![];
            let answer = store.keep(&custom_state(), &mut log);
            let editor = EDITOR.lock().unwrap().take().unwrap();
            assert_eq!(answer, Err(problem));
            assert_eq!(store.problem(), Some(problem));
            assert_eq!(fs::read(store.state_file()).unwrap(), b"last write");
            assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
            assert!(log.is_empty());
            let (reopened, _, report) = fixture.load(None, &mut vec![]);
            assert_eq!(report, LoadReport::WriteProtected);
            assert_eq!(reopened.problem(), Some(StoreProblem::Damaged));
            drop(editor);
            store.paths.state_file.fault = None;
            assert_eq!(store.keep(&custom_state(), &mut log), Ok(()));
            assert_eq!(store.problem(), None);
            assert_eq!(fs::read(dir.join("state.old.json")).unwrap(), b"last write");
            assert_eq!(fs::read_dir(dir).unwrap().count(), 2);
            assert_eq!(log, ["[orthant] store: kept file=state.old.json"]);
            assert_eq!(fixture.load(None, &mut vec![]).1, custom_state());
        }
    }

    #[cfg(windows)]
    #[test]
    fn an_editor_sharing_deletion_keeps_both_versions() {
        use std::{io::Write, os::windows::fs::OpenOptionsExt, sync::Mutex};
        use windows::Win32::Storage::FileSystem::{
            FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        };

        static EDITOR: Mutex<Option<fs::File>> = Mutex::new(None);
        let fixture = Fixture::new();
        let mut store = damaged(&fixture);
        store.paths.state_file.fault = Some((files::Step::Replace, |path| {
            let mut file = fs::File::options()
                .write(true)
                .truncate(true)
                .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0)
                .open(path)?;
            file.write_all(b"last write")?;
            *EDITOR.lock().unwrap() = Some(file);
            Ok(())
        }));

        let state = custom_state();
        let dir = fixture.0.join("dev");
        let mut log = vec![];
        let answer = store.keep(&state, &mut log);
        let editor = EDITOR.lock().unwrap().take().unwrap();
        assert_eq!(answer, Ok(()));
        assert_eq!(store.problem(), None);
        assert_eq!(
            fs::read(store.state_file()).unwrap(),
            serde_json::to_vec(&encode_state(&state)).unwrap()
        );
        assert_eq!(fs::read(dir.join("state.old.json")).unwrap(), b"damaged");
        assert_eq!(
            fs::read(dir.join("state.old-2.json")).unwrap(),
            b"last write"
        );
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 3);
        assert_eq!(
            log,
            [
                "[orthant] store: kept file=state.old.json",
                "[orthant] store: kept file=state.old-2.json",
            ]
        );
        let (reopened, loaded, report) = fixture.load(None, &mut vec![]);
        assert_eq!(report, LoadReport::Loaded);
        assert_eq!(reopened.problem(), None);
        assert_eq!(loaded, state);

        drop(editor);
        store.paths.state_file.fault = None;
        let mut next = state;
        next.settings.grid_rows = 8;
        assert_eq!(store.save(&next, &mut vec![]), Ok(true));
        assert_eq!(fixture.load(None, &mut vec![]).1, next);
    }

    #[test]
    fn keep_without_an_old_file_just_writes() {
        let fixture = Fixture::new();
        let source = fixture.0.join("legacy.json");
        fs::write(&source, "broken").unwrap();
        let (mut store, _, _) = fixture.load(Some(source.clone()), &mut vec![]);
        let mut log = vec![];
        assert_eq!(store.keep(&custom_state(), &mut log), Ok(()));
        assert_eq!(store.problem(), None);
        assert_eq!(fs::read_dir(fixture.0.join("dev")).unwrap().count(), 1);
        assert_eq!(fs::read(&source).unwrap(), b"broken");
        assert_eq!(fixture.load(Some(source), &mut vec![]).1, custom_state());
        assert!(log.is_empty());
    }

    #[test]
    fn reading_again_changes_nothing() {
        use StoreProblem::*;
        for result in [
            Ok(Reread::Saved(custom_state())),
            Ok(Reread::Imported(custom_state())),
            Ok(Reread::Nothing),
            Err(CannotOpen),
            Err(Damaged),
            Err(Newer),
            Err(ImportFailed),
        ] {
            let fixture = Fixture::new();
            let dir = fixture.0.join("dev");
            fs::create_dir(&dir).unwrap();
            let file = dir.join("state.json");
            fs::write(&file, "bad").unwrap();
            let source = fixture.0.join("prefs.json");
            let (mut store, state, _) = fixture.load(Some(source.clone()), &mut vec![]);
            fs::remove_file(&file).unwrap();
            match &result {
                Ok(Reread::Saved(s)) => fs::write(&file, encode_state(s).to_string()).unwrap(),
                Ok(Reread::Imported(_)) => fs::write(
                    &source,
                    json!({
                        "flutter.orthant.settings.v1":r#"{"gridRows":8}"#
                    })
                    .to_string(),
                )
                .unwrap(),
                Ok(Reread::Nothing) => fs::write(&source, "{}").unwrap(),
                Err(CannotOpen) => fs::create_dir(&file).unwrap(),
                Err(Damaged) => fs::write(&file, "still bad").unwrap(),
                Err(Newer) => fs::write(&file, r#"{"schemaVersion":99}"#).unwrap(),
                Err(ImportFailed) => fs::write(&source, "bad").unwrap(),
                _ => unreachable!(),
            }
            let before = || {
                (
                    fs::read(&file).ok(),
                    file.is_dir(),
                    fs::read(&source).ok(),
                    fs::read_dir(&dir).unwrap().count(),
                )
            };
            let original = before();
            let read = store.read_again(|| panic!("explicit source"), &mut vec![]);
            if matches!(result, Ok(Reread::Imported(_))) {
                let mut imported = state.clone();
                imported.settings.grid_rows = 8;
                assert_eq!(read, Ok(Reread::Imported(imported)));
            } else {
                assert_eq!(read, result);
            }
            assert_eq!(store.problem(), Some(Damaged));
            assert!(store.is_write_protected());
            assert_eq!(store.save(&state, &mut vec![]), Ok(false));
            assert_eq!(before(), original);
            store.adopt();
            assert_eq!(store.problem(), result.err());
            assert_eq!(before(), original);
            assert_eq!(store.save(&state, &mut vec![]), Ok(read.is_ok()));
        }
        let fixture = Fixture::new();
        let (mut store, state, _) = fixture.load(None, &mut vec![]);
        assert_eq!(store.save(&state, &mut vec![]), Ok(true));
        fs::write(store.state_file(), "bad").unwrap();
        assert_eq!(store.read_again(|| Ok(None), &mut vec![]), Err(Damaged));
        assert!(!store.is_write_protected());
        assert!(store.save(&state, &mut vec![]).is_err());
        assert_eq!(fs::read(store.state_file()).unwrap(), b"bad");
    }

    #[test]
    fn a_failed_import_leaves_no_settings_file() {
        let fixture = Fixture::new();
        let source = fixture.0.join("prefs.json");
        fs::write(&source, "unreadable").unwrap();
        for _ in 0..2 {
            let (mut store, mut state, _) = fixture.load(Some(source.clone()), &mut vec![]);
            assert_eq!(store.problem(), Some(StoreProblem::ImportFailed));
            state.settings.grid_cols = 9;
            assert_eq!(store.save(&state, &mut vec![]), Ok(false));
            assert_eq!(
                store.read_again(|| Ok(None), &mut vec![]),
                Err(StoreProblem::ImportFailed)
            );
            assert_eq!(store.save(&state, &mut vec![]), Ok(false));
            assert!(!store.state_file().exists());
            assert_eq!(fs::read(&source).unwrap(), b"unreadable");
        }
    }

    #[test]
    fn an_outside_change_is_not_a_failed_save() {
        let fixture = Fixture::new();
        let dir = fixture.0.join("dev");
        fs::create_dir(&dir).unwrap();
        let temp = dir.join(format!("state.json.tmp.{}.0", std::process::id()));
        fs::write(&temp, "occupied").unwrap();
        let source = fixture.0.join("prefs.json");
        fs::write(&source, r#"{"flutter.orthant.onboarded.v1":true}"#).unwrap();
        let (mut store, state, _) = fixture.load(Some(source), &mut vec![]);
        assert_eq!(store.problem(), Some(StoreProblem::SaveFailed));
        assert_eq!(store.save(&state, &mut vec![]), Ok(true));
        assert_eq!(store.problem(), None);
        fs::write(store.state_file(), "changed").unwrap();
        assert_eq!(
            store.save(&state, &mut vec![]),
            Err("state.json changed since load".into())
        );
        assert_eq!(store.problem(), Some(StoreProblem::Changed));
        assert_eq!(store.save(&state, &mut vec![]), Ok(false));
        assert_eq!(fs::read(store.state_file()).unwrap(), b"changed");
        assert_eq!(fs::read(temp).unwrap(), b"occupied");
    }

    #[test]
    fn state_json_round_trip_and_tolerant_v1_decode() {
        let fixture = Fixture::new();
        let mut log = Vec::new();
        let (mut store, _, _) = fixture.load(None, &mut log);
        let state = custom_state();
        assert_eq!(store.save(&state, &mut log), Ok(true));
        let file = store.state_file();
        let raw: Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
        assert_eq!(raw["schemaVersion"], 1);
        assert_eq!(raw["regions"], json!([region()]));
        assert_eq!(
            raw["bindings"][1],
            json!({"command":"leftHalf","chord":null})
        );
        assert_eq!(
            raw["bindings"][2],
            json!({"command":"rightHalf","chord":{"physical":458771,"logical":122,"modifiers":["ctrl","meta"]}})
        );
        let (_, reloaded, report) = fixture.load(Some(fixture.0.join("absent.json")), &mut log);
        assert_eq!(report, LoadReport::Loaded);
        assert_eq!(reloaded, state);

        let mut invalid = region();
        invalid["c1"] = json!(3);
        let mut duplicate = region();
        duplicate["name"] = json!("Duplicate");
        let partial = json!({
            "schemaVersion":1,
            "settings":{"gridCols":"bad","gridRows":99,"gapSize":-1,"gaps":true},
            "regions":[invalid,region(),duplicate],
            "bindings":[
                {"command":"unknown","chord":null}, {"command":"showGrid"},
                {"command":"custom:missing","chord":null}, {"command":"leftHalf","chord":null},
                {"command":"rightHalf","chord":{"physical":458771,"logical":112,"modifiers":["ctrl","bad"]}},
                {"command":"topHalf","chord":{"physical":458771,"logical":112,"modifiers":[]}},
                {"command":"bottomHalf","chord":{"physical":458793,"logical":112,"modifiers":["ctrl"]}},
                {"command":"center","chord":{"physical":458771,"logical":0,"modifiers":["ctrl"]}}
            ],
            "onboarding":{"onboarded":"yes","onboardingStarted":true}
        });
        fs::write(file, partial.to_string()).unwrap();
        let (mut recovered, mut state, _) = fixture.load(None, &mut log);
        assert!(!recovered.is_write_protected());
        assert_eq!(
            state.settings,
            Settings {
                grid_cols: 6,
                grid_rows: 12,
                gap_size: 0,
                gaps: true
            }
        );
        assert_eq!(
            state.onboarding,
            OnboardingState {
                onboarding_started: true,
                ..OnboardingState::default()
            }
        );
        assert_eq!(state.regions, custom_state().regions);
        let mut expected = default_bindings(PlatformKind::Mac, HotkeyProfile::Dev);
        expected[1].chord = None;
        expected.push(Binding::unbound(CommandRef::Custom("r".into())));
        assert_eq!(state.bindings, expected);
        state.settings.grid_cols = 9;
        assert_eq!(recovered.save(&state, &mut log), Ok(true));
        assert_eq!(fixture.load(None, &mut log).1, state);
        assert_eq!(fs::read_dir(file.parent().unwrap()).unwrap().count(), 1);
    }

    fn assert_protected(mut store: Store, mut state: AppState, profile: HotkeyProfile) {
        assert!(store.is_write_protected());
        assert_eq!(state.settings, Settings::default());
        assert_eq!(state.bindings, default_bindings(PlatformKind::Mac, profile));
        assert!(state.regions.is_empty());
        assert_eq!(state.onboarding, OnboardingState::default());
        let mut log = Vec::new();
        state.onboarding.accessibility_prompted = true;
        assert_eq!(store.save(&state, &mut log), Ok(false));
        state.settings.gaps = true;
        assert_eq!(store.save(&state, &mut log), Ok(false));
        assert_eq!(
            log,
            ["[orthant] store: write-skipped reason=write-protected"; 2]
        );
    }

    #[test]
    fn write_protected_skips_save_on_corrupt_or_future_schema() {
        let fixture = Fixture::new();
        let dir = fixture.0.join("dev");
        let file = dir.join("state.json");
        fs::create_dir(&dir).unwrap();
        for (bytes, reason) in [
            ("{broken", "corrupt"),
            ("[]", "corrupt"),
            ("{}", "corrupt"),
            (r#"{"schemaVersion":"1"}"#, "corrupt"),
            (r#"{"schemaVersion":1.0}"#, "corrupt"),
            (r#"{"schemaVersion":0}"#, "corrupt"),
            (
                r#"{"schemaVersion":99,"opaque":"future","schemaVersion":1}"#,
                "corrupt",
            ),
            (
                r#"{"schemaVersion":1,"opaque":"future","schemaVersion":99}"#,
                "corrupt",
            ),
            (r#"{"schemaVersion":1,"schemaVersion":1}"#, "corrupt"),
            (
                r#"{"schemaVersion":null,"schema\u0056ersion":1}"#,
                "corrupt",
            ),
            (r#"[1]"#, "corrupt"),
            (r#"{"schemaVersion":99}"#, "unsupported-schema version=99"),
        ] {
            fs::write(&file, bytes).unwrap();
            let mut log = Vec::new();
            let (store, state, _) = Store::load(
                &AppIdentity::prod(),
                PlatformKind::Mac,
                fixture.paths(None),
                || panic!("existing current state always wins over legacy"),
                &mut log,
            );
            assert_protected(store, state, HotkeyProfile::Prod);
            assert!(
                log[0].starts_with(&format!("[orthant] store: {reason}")),
                "{log:?}"
            );
            assert_eq!(fs::read(&file).unwrap(), bytes.as_bytes());
        }
        fs::remove_file(&file).unwrap();
        fs::create_dir(&file).unwrap();
        let mut log = Vec::new();
        let (store, state, _) = fixture.load(None, &mut log);
        assert_protected(store, state, HotkeyProfile::Dev);
        assert!(log[0].starts_with("[orthant] store: unreadable error="));
        assert!(file.is_dir());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    }

    #[test]
    fn unreadable_missing_or_corrupt_migration_source_protects_every_save() {
        let fixture = Fixture::new();
        for (leaf, content) in [
            ("missing.plist", None),
            ("bad.plist", Some("{bad")),
            ("bad.json", Some("{bad")),
            ("list.json", Some("[]")),
            ("unknown.txt", Some("{}")),
        ] {
            let source = fixture.0.join(leaf);
            if let Some(content) = content {
                fs::write(&source, content).unwrap();
            }
            let mut log = Vec::new();
            let (store, state, _) = fixture.load(Some(source.clone()), &mut log);
            assert_protected(store, state, HotkeyProfile::Dev);
            assert!(!log.is_empty());
            assert!(!fixture.0.join("dev").exists());
            assert_eq!(fs::read_to_string(&source).ok().as_deref(), content);
        }
        let source = fixture.0.join("invalid.plist");
        plist::to_file_binary(&source, &vec![1, 2]).unwrap();
        let bytes = fs::read(&source).unwrap();
        let (store, state, _) = fixture.load(Some(source.clone()), &mut vec![]);
        assert_protected(store, state, HotkeyProfile::Dev);
        assert_eq!(fs::read(&source).unwrap(), bytes);
        let (store, state, _) = Store::load(
            &AppIdentity::prod(),
            PlatformKind::Mac,
            fixture.paths(None),
            || Err("unreadable legacy preferences".into()),
            &mut vec![],
        );
        assert_protected(store, state, HotkeyProfile::Prod);
        assert!(!fixture.0.join("dev").exists());
    }

    #[test]
    fn fresh_install_confirmed_absence_is_lazy() {
        let fixture = Fixture::new();
        let mut log = Vec::new();
        let source = fixture.0.join("empty.json");
        fs::write(&source, r#"{"other":"data"}"#).unwrap();
        for source in [None, Some(source)] {
            let (store, state, report) = fixture.load(source, &mut log);
            assert!(!store.is_write_protected());
            assert_eq!(report, LoadReport::Fresh);
            assert_eq!(state.settings, Settings::default());
            assert_eq!(
                state.bindings,
                default_bindings(PlatformKind::Mac, HotkeyProfile::Dev)
            );
            assert!(!store.state_file().exists());
            assert!(!store.lock_file().exists());
        }
        let (mut store, state, report) = Store::load(
            &AppIdentity::prod(),
            PlatformKind::Mac,
            fixture.paths(None),
            || Ok(None),
            &mut log,
        );
        assert_eq!(report, LoadReport::Fresh);
        assert!(!store.state_file().exists());
        assert_eq!(store.save(&state, &mut log), Ok(true));
        assert!(store.state_file().exists());
    }

    #[test]
    fn save_rejects_a_redirected_state_directory_even_when_initially_missing() {
        for existing in [true, false] {
            let fixture = Fixture::new();
            let dir = fixture.0.join("dev");
            if existing {
                fs::create_dir(&dir).unwrap();
            }
            let (mut store, mut state, report) = fixture.load(None, &mut vec![]);
            assert_eq!(report, LoadReport::Fresh);
            assert_eq!(dir.exists(), existing);
            let old = fixture.0.join("old");
            if existing {
                fs::rename(&dir, &old).unwrap();
            }
            let protected = fixture
                .0
                .join("Library/Application Support/app.orthant.orthant");
            fs::create_dir_all(&protected).unwrap();
            let future = protected.join("state.json");
            let bytes = br#"{"schemaVersion":99}"#;
            fs::write(&future, bytes).unwrap();
            link_dir(&protected, &dir).unwrap();
            state.onboarding.accessibility_prompted = true;
            let saved = store.save(&state, &mut vec![]);
            assert_eq!(fs::read(&future).unwrap(), bytes);
            assert_eq!(fs::read_dir(&protected).unwrap().count(), 1);
            assert!(!old.join("state.json").exists());
            assert!(saved.is_err());
        }
    }

    #[test]
    fn save_rejects_an_unrelated_directory_at_the_same_path() {
        let fixture = Fixture::new();
        let dir = fixture.0.join("dev");
        fs::create_dir(&dir).unwrap();
        let (mut store, state, _) = fixture.load(None, &mut vec![]);
        let old = fixture.0.join("old");
        fs::rename(&dir, &old).unwrap();
        fs::create_dir(&dir).unwrap();
        assert!(store.save(&state, &mut vec![]).is_err());
        for path in [&old, &dir] {
            assert_eq!(fs::read_dir(path).unwrap().count(), 0);
        }
    }

    #[test]
    fn save_preserves_uninspected_state_that_appeared_after_load() {
        let fixture = Fixture::new();
        let dir = fixture.0.join("dev");
        fs::create_dir(&dir).unwrap();
        let (mut store, state, _) = fixture.load(None, &mut vec![]);
        let file = dir.join("state.json");
        let future = br#"{"schemaVersion":99}"#;
        fs::write(&file, future).unwrap();
        assert!(store.save(&state, &mut vec![]).is_err());
        assert_eq!(fs::read(file).unwrap(), future);
        assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
    }

    #[test]
    fn save_rejects_same_bytes_in_a_different_state_file() {
        let fixture = Fixture::new();
        let dir = fixture.0.join("dev");
        fs::create_dir(&dir).unwrap();
        let file = dir.join("state.json");
        let original = br#"{"schemaVersion":1}"#;
        fs::write(&file, original).unwrap();
        let (mut store, state, report) = fixture.load(None, &mut vec![]);
        assert_eq!(report, LoadReport::Loaded);
        fs::rename(&file, dir.join("previous")).unwrap();
        fs::write(&file, original).unwrap();
        assert!(store.save(&state, &mut vec![]).is_err());
        assert_eq!(fs::read(file).unwrap(), original);
        assert_eq!(fs::read_dir(dir).unwrap().count(), 2);
    }

    #[test]
    fn successive_saves_recheck_the_last_written_state() {
        let fixture = Fixture::new();
        let (mut store, mut state, _) = fixture.load(None, &mut vec![]);
        assert_eq!(store.save(&state, &mut vec![]), Ok(true));
        state.settings.grid_rows = 8;
        assert_eq!(store.save(&state, &mut vec![]), Ok(true));
        assert_eq!(fixture.load(None, &mut vec![]).1, state);
        let future = br#"{"schemaVersion":99}"#;
        fs::write(store.state_file(), future).unwrap();
        assert_eq!(
            store.save(&state, &mut vec![]),
            Err("state.json changed since load".into())
        );
        assert_eq!(fs::read(store.state_file()).unwrap(), future);
    }

    #[test]
    fn save_rejects_an_identical_replacement_of_the_last_written_state() {
        let fixture = Fixture::new();
        let (mut store, mut state, _) = fixture.load(None, &mut vec![]);
        assert_eq!(store.save(&state, &mut vec![]), Ok(true));
        let original = fs::read(store.state_file()).unwrap();
        let replacement = fixture.0.join("replacement");
        fs::write(&replacement, &original).unwrap();
        fs::rename(replacement, store.state_file()).unwrap();

        state.settings.grid_rows = 8;
        assert_eq!(
            store.save(&state, &mut vec![]),
            Err("state.json changed since load".into())
        );
        assert_eq!(fs::read(store.state_file()).unwrap(), original);
    }

    #[cfg(windows)]
    fn open_with_read_sharing_only(store: &Store) -> fs::File {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;

        fs::File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ.0)
            .open(store.state_file())
            .unwrap()
    }

    #[cfg(windows)]
    #[test]
    fn windows_state_allows_read_sharing_only_after_each_save_and_load() {
        fn check_rows(store: &Store, rows: u32) {
            let text = io::read_to_string(open_with_read_sharing_only(store)).unwrap();
            let raw: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(raw["settings"]["gridRows"], rows);
        }

        let fixture = Fixture::new();
        let (mut store, mut state, _) = fixture.load(None, &mut vec![]);
        for rows in [7, 8] {
            state.settings.grid_rows = rows;
            assert_eq!(store.save(&state, &mut vec![]), Ok(true));
            check_rows(&store, rows);
        }
        drop(store);
        let (store, _, report) = fixture.load(None, &mut vec![]);
        assert_eq!(report, LoadReport::Loaded);
        check_rows(&store, 8);
    }

    #[cfg(windows)]
    #[test]
    fn windows_blocked_replace_preserves_state_cleans_up_and_allows_retry() {
        let fixture = Fixture::new();
        let (mut store, mut state, _) = fixture.load(None, &mut vec![]);
        assert_eq!(store.save(&state, &mut vec![]), Ok(true));
        let original = fs::read(store.state_file()).unwrap();
        let reader = open_with_read_sharing_only(&store);
        state.settings.grid_rows = 8;
        assert!(store.save(&state, &mut vec![]).is_err());
        drop(reader);
        assert_eq!(fs::read(store.state_file()).unwrap(), original);
        assert_eq!(fs::read_dir(fixture.0.join("dev")).unwrap().count(), 1);
        assert_eq!(store.save(&state, &mut vec![]), Ok(true));
        assert_eq!(fixture.load(None, &mut vec![]).1, state);
    }

    #[cfg(unix)]
    #[test]
    fn dev_rejects_special_files_before_opening_state_lock_or_migration_source() {
        let fixture = Fixture::new();
        let dir = fixture.0.join("dev");
        fs::create_dir(&dir).unwrap();
        for leaf in ["state.json", "instance.lock", "legacy.plist"] {
            let file = dir.join(leaf);
            assert!(
                std::process::Command::new("/usr/bin/mkfifo")
                    .arg(&file)
                    .status()
                    .unwrap()
                    .success()
            );
            let state = leaf != "legacy.plist";
            reject(&fixture.mac(), if state { &dir } else { &file }, state);
            fs::remove_file(file).unwrap();
        }
    }

    #[test]
    fn failed_rename_cleans_only_our_temp_file() {
        let fixture = Fixture::new();
        let (mut store, state, _) = fixture.load(None, &mut vec![]);
        fs::create_dir_all(store.state_file()).unwrap();
        assert!(store.save(&state, &mut vec![]).is_err());
        assert!(store.state_file().is_dir());
        assert_eq!(fs::read_dir(fixture.0.join("dev")).unwrap().count(), 1);
    }

    fn carbon_bindings() -> Value {
        json!([
            {"command":"showGrid","keyCode":35,"modifiers":6144},
            {"command":"leftHalf","keyCode":-1,"modifiers":0},
            {"command":"rightHalf","keyCode":-1,"modifiers":4096},
            {"command":"custom:r","keyCode":35,"modifiers":512}
        ])
    }

    fn v3() -> Value {
        let mut blank = region();
        blank["id"] = json!("blank");
        blank["name"] = json!("\u{feff}");
        json!({
            "bindings":[
                {"command":"showGrid","chord":{"physical":458771,"logical":112,"modifiers":["ctrl","alt"]}},
                {"command":"leftHalf","chord":null},
                {"command":"custom:r","chord":{"physical":458771,"logical":112,"modifiers":["shift"]}}
            ],
            "regions":[region(),blank]
        })
    }

    #[test]
    fn migrates_binary_and_xml_plist_v3_v2_v1_and_leaves_source_untouched() {
        for binary in [false, true] {
            for (key, document) in [
                ("flutter.orthant.bindings.v3", v3()),
                (
                    "flutter.orthant.bindings.v2",
                    json!({"bindings":carbon_bindings(),"regions":[region()]}),
                ),
                ("flutter.orthant.bindings.v1", carbon_bindings()),
            ] {
                let fixture = Fixture::new();
                let source = fixture.0.join("example.plist");
                let data = json!({
                    (key): document.to_string(),
                    "flutter.orthant.settings.v1":r#"{"gridCols":4,"gridRows":7,"gapSize":12,"gaps":true}"#,
                    "flutter.orthant.onboarded.v1":true,
                    "flutter.orthant.onboardingStarted.v1":false,
                    "flutter.orthant.accessibilityPrompted.v1":true
                });
                if binary {
                    plist::to_file_binary(&source, &data).unwrap();
                } else {
                    plist::to_file_xml(&source, &data).unwrap();
                }
                let before = Sha256::digest(fs::read(&source).unwrap());
                let mut log = Vec::new();
                let (store, state, report) = fixture.load(Some(source.clone()), &mut log);
                assert_eq!(report, LoadReport::Migrated(LegacySourceKind::Plist));
                assert!(!store.is_write_protected());
                assert_eq!(state.settings, custom_state().settings);
                assert_eq!(state.onboarding, custom_state().onboarding);
                let mut expected = default_bindings(PlatformKind::Mac, HotkeyProfile::Dev);
                expected[0].chord = KeyChord::us(
                    hid::P,
                    Mods {
                        ctrl: true,
                        alt: true,
                        ..Mods::NONE
                    },
                );
                expected[1].chord = None;
                if key.ends_with(".v1") {
                    assert!(state.regions.is_empty());
                } else {
                    assert_eq!(state.regions, custom_state().regions);
                    expected.push(Binding {
                        command: CommandRef::Custom("r".into()),
                        chord: KeyChord::us(
                            hid::P,
                            Mods {
                                shift: true,
                                ..Mods::NONE
                            },
                        ),
                    });
                }
                assert_eq!(state.bindings, expected);
                assert!(store.state_file().is_file());
                assert_eq!(fixture.load(None, &mut log).1, state);
                assert_eq!(Sha256::digest(fs::read(&source).unwrap()), before);
            }
        }
    }

    #[test]
    fn v3_present_with_corrupt_value_does_not_fall_back_to_v2() {
        for bad in [json!("{bad"), json!(42), json!([]), Value::Null] {
            let fixture = Fixture::new();
            let source = fixture.0.join("shared_preferences.json");
            let v2 = json!({"bindings":carbon_bindings(),"regions":[region()]});
            let data = json!({
                "flutter.orthant.bindings.v3": bad,
                "flutter.orthant.bindings.v2": v2.to_string(),
                "flutter.orthant.settings.v1": r#"{"gridCols":3}"#,
                "flutter.orthant.onboardingStarted.v1": true
            });
            fs::write(&source, data.to_string()).unwrap();
            let (store, state, _) = fixture.load(Some(source), &mut vec![]);
            assert!(store.state_file().is_file());
            assert_eq!(state.settings.grid_cols, 3);
            assert!(state.onboarding.onboarding_started);
            assert_eq!(
                state.bindings,
                default_bindings(PlatformKind::Mac, HotkeyProfile::Dev)
            );
            assert!(state.regions.is_empty());
        }
    }

    #[test]
    fn migrates_windows_shared_preferences_json_and_retries_on_write_failure() {
        let fixture = Fixture::new();
        let dir = fixture.0.join("dev");
        fs::create_dir(&dir).unwrap();
        let collision = dir.join(format!("state.json.tmp.{}.0", std::process::id()));
        fs::write(&collision, "someone else's file").unwrap();
        let source = fixture.0.join("shared_preferences.json");
        let bytes = json!({
            "flutter.orthant.bindings.v3": v3().to_string(),
            "flutter.orthant.onboarded.v1": true,
        })
        .to_string();
        fs::write(&source, &bytes).unwrap();
        let load = |log: &mut Vec<String>| {
            Store::load(
                &AppIdentity::dev(),
                PlatformKind::Windows,
                fixture.paths(Some(source.clone())),
                || panic!("explicit migration"),
                log,
            )
        };
        let mut log = Vec::new();
        let (store, state, _) = load(&mut log);
        assert!(!store.is_write_protected());
        assert!(state.onboarding.onboarded);
        assert_eq!(state.regions, custom_state().regions);
        assert_eq!(state.bindings.len(), 12);
        assert!(state.bindings[2].chord.unwrap().mods.meta);
        assert!(!store.state_file().exists());
        assert_eq!(fs::read(&collision).unwrap(), b"someone else's file");
        assert!(
            log.iter()
                .any(|l| l.starts_with("[orthant] store: migration write failed error="))
        );
        fs::remove_file(collision).unwrap();
        let (store, retry, _) = load(&mut log);
        assert_eq!(retry, state);
        assert!(store.state_file().is_file());
        assert_eq!(fs::read(source).unwrap(), bytes.as_bytes());
        assert!(
            log.iter()
                .any(|l| l.starts_with("[orthant] store: migrated source=")
                    && l.ends_with("bindings=12 regions=1"))
        );
    }

    #[test]
    fn explicit_snapshot_with_a_resolved_parent_takes_precedence_in_production() {
        let fixture = Fixture::new();
        let export = fixture.0.join("export");
        let alias = fixture.0.join("alias");
        fs::create_dir(&export).unwrap();
        link_dir(&export, &alias).unwrap();
        let file = export.join("snapshot.plist");
        let data = std::collections::BTreeMap::from([("flutter.orthant.onboarded.v1", true)]);
        plist::to_file_binary(&file, &data).unwrap();
        let bytes = fs::read(&file).unwrap();
        let identity = AppIdentity::prod();
        let flags = Flags {
            state_dir: Some(fixture.0.join("state")),
            migrate_from: Some(alias.join("snapshot.plist")),
            ..Flags::default()
        };
        let paths = StorePaths::resolve(&identity, &flags, &fixture.mac()).unwrap();
        let (store, state, report) = Store::load(
            &identity,
            PlatformKind::Mac,
            paths,
            || panic!("explicit source wins"),
            &mut vec![],
        );
        assert_eq!(report, LoadReport::Migrated(LegacySourceKind::Plist));
        assert!(state.onboarding.onboarded);
        assert!(store.state_file().is_file());
        assert_eq!(fs::read(file).unwrap(), bytes);
    }

    #[test]
    fn production_readers_distinguish_absence_from_failure_and_only_run_when_needed() {
        let fixture = Fixture::new();
        let dirs = fixture.windows();
        assert!(legacy::read_windows_defaults(&dirs).unwrap().is_none());
        let dir = fixture.0.join("Roaming/Orthant/Orthant");
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("shared_preferences.json");
        fs::write(&file, "{broken").unwrap();
        assert!(legacy::read_windows_defaults(&dirs).is_err());
        fs::write(&file, r#"{"flutter.orthant.onboarded.v1":true}"#).unwrap();
        assert_eq!(
            legacy::read_windows_defaults(&dirs).unwrap().unwrap()["flutter.orthant.onboarded.v1"],
            LegacyValue::Bool(true)
        );

        let identity = AppIdentity::prod();
        let paths = || StorePaths::resolve(&identity, &Flags::default(), &fixture.mac()).unwrap();
        let snapshot = LegacySnapshot::from([(
            "flutter.orthant.onboarded.v1".into(),
            LegacyValue::Bool(true),
        )]);
        let (store, state, report) = Store::load(
            &identity,
            PlatformKind::Mac,
            paths(),
            || Ok(Some(snapshot)),
            &mut vec![],
        );
        assert_eq!(
            report,
            LoadReport::Migrated(LegacySourceKind::PersistentDomain)
        );
        assert!(state.onboarding.onboarded);
        assert!(
            store
                .state_file()
                .ends_with("Application Support/app.orthant.orthant/state.json")
        );
        let (_, reloaded, _) = Store::load(
            &identity,
            PlatformKind::Mac,
            paths(),
            || panic!("already migrated"),
            &mut vec![],
        );
        assert_eq!(reloaded, state);
    }
}
