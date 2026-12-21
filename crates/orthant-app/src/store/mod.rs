//! State paths, atomic persistence and read-only import of 1.2.0 preferences.
#![forbid(unsafe_code)]

mod files;
pub mod legacy;

use crate::flags::Flags;
use files::{GuardedFile, Snapshot};
use legacy::{LegacySnapshot, LegacySourceKind};
use orthant_core::{
    bindings::{Binding, complete_bindings, default_bindings},
    chord::{KeyChord, is_bindable},
    commands::{CommandRef, CustomRegion},
    engine::AppState,
    identity::{AppIdentity, HotkeyProfile, PlatformKind},
    log::Sink,
    mods::Mods,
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
        Ok(Self {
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
    write_protected: bool,
    snapshot: Option<Snapshot>,
    sequence: u64,
}

impl Store {
    pub fn state_file(&self) -> &Path {
        self.paths.state_file()
    }
    pub fn lock_file(&self) -> &Path {
        self.paths.lock_file()
    }
    pub fn is_write_protected(&self) -> bool {
        self.write_protected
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
            write_protected: false,
            snapshot: None,
            sequence: 0,
        };
        let profile = identity.hotkey_profile;
        let defaults = || AppState {
            settings: Settings::default(),
            bindings: default_bindings(platform, profile),
            regions: Vec::new(),
            onboarding: OnboardingState::default(),
        };
        match store.paths.state_file.read_state() {
            Ok(Some(snapshot)) => match serde_json::from_slice::<StateDocument>(&snapshot.bytes) {
                Ok(StateDocument {
                    version: CURRENT_SCHEMA_VERSION,
                    fields,
                }) => {
                    let state =
                        decode_state(&Value::Object(fields), platform, profile, decode_binding);
                    store.snapshot = Some(snapshot);
                    return (store, state, LoadReport::Loaded);
                }
                Ok(StateDocument { version, .. }) if version > CURRENT_SCHEMA_VERSION => sink.line(
                    "store: unsupported-schema",
                    &[("version", version.to_string())],
                ),
                _ => sink.line("store: corrupt", &[]),
            },
            Ok(None) => {
                let snapshot = legacy::read_source(
                    store.paths.migrate_from.as_ref(),
                    identity,
                    platform,
                    prod_legacy_reader,
                );
                match snapshot {
                    Ok(source) => {
                        let Some((kind, state)) = source.and_then(|(kind, snapshot)| {
                            legacy::decode_legacy(&snapshot, platform, profile).map(|s| (kind, s))
                        }) else {
                            return (store, defaults(), LoadReport::Fresh);
                        };
                        sink.line(
                            "store: migrated",
                            &[
                                ("source", kind.name().into()),
                                ("bindings", state.bindings.len().to_string()),
                                ("regions", state.regions.len().to_string()),
                            ],
                        );
                        if let Err(error) = store.save(&state, sink) {
                            sink.line("store: migration write failed", &[("error", error)]);
                        }
                        return (store, state, LoadReport::Migrated(kind));
                    }
                    Err(error) => sink.line("store: legacy unreadable", &[("error", error)]),
                }
            }
            Err(e) => sink.line("store: unreadable", &[("error", e.to_string())]),
        }
        store.write_protected = true;
        (store, defaults(), LoadReport::WriteProtected)
    }

    pub fn save(&mut self, state: &AppState, sink: &mut dyn Sink) -> Result<bool, String> {
        if self.write_protected {
            sink.line(
                "store: write-skipped",
                &[("reason", "write-protected".into())],
            );
            return Ok(false);
        }
        let bytes = serde_json::to_vec(&encode_state(state)).map_err(|e| e.to_string())?;
        let sequence = self.sequence;
        self.sequence += 1;
        self.snapshot = Some(
            self.paths
                .state_file
                .atomic_write(bytes, self.snapshot.as_ref(), sequence)
                .map_err(|e| e.to_string())?,
        );
        Ok(true)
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
