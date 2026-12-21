//! Read-only adapters for the 1.2.0 shared_preferences stores.

use super::{GuardedFile, OsBaseDirs, decode_binding, decode_state, normalize};
use orthant_core::{
    bindings::Binding,
    chord::KeyChord,
    commands::CommandRef,
    engine::AppState,
    identity::{AppIdentity, HotkeyProfile, PlatformKind},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, BufReader},
    path::Path,
};

pub type LegacySnapshot = BTreeMap<String, LegacyValue>;
pub type LegacyError = io::Error;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LegacyValue {
    String(String),
    Bool(bool),
    /// Even an unreadable v3 value shadows older bindings.
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LegacySourceKind {
    Plist,
    SharedPreferences,
    PersistentDomain,
}

impl LegacySourceKind {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Plist => "plist",
            Self::SharedPreferences => "shared_preferences.json",
            Self::PersistentDomain => "persistent-domain",
        }
    }
}

fn invalid(message: impl ToString) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_string())
}

fn open_file(source: &GuardedFile) -> io::Result<File> {
    source.open()?.ok_or_else(|| io::ErrorKind::NotFound.into())
}

pub fn read_plist_file(path: &Path) -> Result<LegacySnapshot, LegacyError> {
    let source = GuardedFile::new(normalize(path, &[])?)?;
    read_plist(open_file(&source)?)
}

fn read_plist(file: File) -> Result<LegacySnapshot, LegacyError> {
    let dictionary = plist::Value::from_reader(BufReader::new(file))
        .map_err(invalid)?
        .into_dictionary()
        .ok_or_else(|| invalid("expected a plist dictionary"))?;
    Ok(dictionary
        .into_iter()
        .map(|(key, value)| {
            let value = match value {
                plist::Value::String(s) => LegacyValue::String(s),
                plist::Value::Boolean(b) => LegacyValue::Bool(b),
                _ => LegacyValue::Other,
            };
            (key, value)
        })
        .collect())
}

pub fn read_shared_preferences_file(path: &Path) -> Result<LegacySnapshot, LegacyError> {
    let source = GuardedFile::new(normalize(path, &[])?)?;
    read_json(open_file(&source)?)
}

fn read_json(file: File) -> Result<LegacySnapshot, LegacyError> {
    let text = io::read_to_string(file)?;
    let entries: BTreeMap<String, Value> = serde_json::from_str(&text).map_err(invalid)?;
    Ok(entries
        .into_iter()
        .map(|(key, value)| {
            let value = match value {
                Value::String(s) => LegacyValue::String(s),
                Value::Bool(b) => LegacyValue::Bool(b),
                _ => LegacyValue::Other,
            };
            (key, value)
        })
        .collect())
}

pub fn read_windows_defaults(dirs: &OsBaseDirs) -> Result<Option<LegacySnapshot>, String> {
    let OsBaseDirs::Windows { .. } = dirs else {
        return Err("expected Windows application data directory".into());
    };
    let dir = dirs.state_dir(&AppIdentity::prod());
    let read = || {
        let path = normalize(&dir, &[])?.join("shared_preferences.json");
        GuardedFile::new(path)?.open()?.map(read_json).transpose()
    };
    read().map_err(|e| e.to_string())
}

pub(super) fn read_source(
    source: Option<&GuardedFile>,
    identity: &AppIdentity,
    platform: PlatformKind,
    prod_legacy_reader: impl FnOnce() -> Result<Option<LegacySnapshot>, String>,
) -> Result<Option<(LegacySourceKind, LegacySnapshot)>, String> {
    if let Some(source) = source {
        let (kind, result) = match source.path().extension().and_then(|ext| ext.to_str()) {
            Some(ext) if ext.eq_ignore_ascii_case("plist") => (
                LegacySourceKind::Plist,
                open_file(source).and_then(read_plist),
            ),
            Some(ext) if ext.eq_ignore_ascii_case("json") => (
                LegacySourceKind::SharedPreferences,
                open_file(source).and_then(read_json),
            ),
            _ => return Err("expected .plist or .json migration source".into()),
        };
        return result.map(|s| Some((kind, s))).map_err(|e| e.to_string());
    }
    if !identity.auto_migrate_legacy {
        return Ok(None);
    }
    let kind = match platform {
        PlatformKind::Mac => LegacySourceKind::PersistentDomain,
        PlatformKind::Windows => LegacySourceKind::SharedPreferences,
    };
    Ok(prod_legacy_reader()?.map(|s| (kind, s)))
}

pub fn decode_legacy(
    snapshot: &LegacySnapshot,
    platform: PlatformKind,
    profile: HotkeyProfile,
) -> Option<AppState> {
    if !snapshot
        .keys()
        .any(|key| key.starts_with("flutter.orthant."))
    {
        return None;
    }
    let decoded = |key: &str| match snapshot.get(key) {
        Some(LegacyValue::String(raw)) => serde_json::from_str::<Value>(raw).unwrap_or_default(),
        _ => Value::Null,
    };
    let flag = |key: &str| matches!(snapshot.get(key), Some(LegacyValue::Bool(true)));
    // Select by presence before decoding: bad new data must never resurrect
    // obsolete custom regions or bindings from a previous version.
    let mut binding: fn(&Value) -> Option<Binding> = carbon_binding;
    let shortcuts = if snapshot.contains_key("flutter.orthant.bindings.v3") {
        binding = decode_binding;
        decoded("flutter.orthant.bindings.v3")
    } else if snapshot.contains_key("flutter.orthant.bindings.v2") {
        decoded("flutter.orthant.bindings.v2")
    } else {
        json!({"bindings":decoded("flutter.orthant.bindings.v1")})
    };
    let document = json!({
        "settings":decoded("flutter.orthant.settings.v1"),
        "bindings":shortcuts["bindings"],
        "regions":shortcuts["regions"],
        "onboarding":{
            "onboarded":flag("flutter.orthant.onboarded.v1"),
            "onboardingStarted":flag("flutter.orthant.onboardingStarted.v1"),
            "accessibilityPrompted":flag("flutter.orthant.accessibilityPrompted.v1"),
        },
    });
    Some(decode_state(&document, platform, profile, binding))
}

fn carbon_binding(value: &Value) -> Option<Binding> {
    let command = CommandRef::try_parse(value["command"].as_str()?)?;
    let code = value["keyCode"].as_i64()?;
    let mask = u32::try_from(value["modifiers"].as_u64()?).ok()?;
    if code == -1 && mask == 0 {
        return Some(Binding::unbound(command));
    }
    let chord = KeyChord::from_carbon(u16::try_from(code).ok()?, mask)?;
    Some(Binding {
        command,
        chord: Some(chord),
    })
}
