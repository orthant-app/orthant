#[cfg(target_os = "windows")]
use orthant_core::identity::AppIdentity;
#[cfg(target_os = "windows")]
use windows::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
        Globalization::GetThreadPreferredUILanguages,
        System::Registry::{
            HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW,
            RegSetKeyValueW,
        },
    },
    core::{HSTRING, PWSTR, w},
};

fn preferred(units: &[u16]) -> Vec<String> {
    // Only pass complete UTF-16 multi-strings to the embedder's parser.
    if !units.ends_with(&[0, 0]) || char::decode_utf16(units.iter().copied()).any(|c| c.is_err()) {
        return Vec::new();
    }
    orthant_core::win::languages::parse_preferred(units)
}

#[cfg(target_os = "windows")]
fn language_buffer() -> Option<Vec<u16>> {
    // MUI_LANGUAGE_NAME with both system and user fallbacks.
    const FLAGS: u32 = 0x8 | 0x10 | 0x20;
    let (mut count, mut length) = (0, 0);
    // SAFETY: both calls count UTF-16 units, including the final nulls.
    // A longer list between calls is a failed read.
    unsafe {
        GetThreadPreferredUILanguages(FLAGS, &mut count, None, &mut length).ok()?;
        if length == 0 {
            return None;
        }
        let mut units = vec![0; length as usize];
        GetThreadPreferredUILanguages(
            FLAGS,
            &mut count,
            Some(PWSTR(units.as_mut_ptr())),
            &mut length,
        )
        .ok()?;
        units.truncate(length as usize);
        Some(units)
    }
}

#[cfg(target_os = "windows")]
pub(crate) fn system() -> Vec<String> {
    language_buffer()
        .as_deref()
        .map(preferred)
        .unwrap_or_default()
}

#[cfg(target_os = "windows")]
pub(crate) struct Choice(HSTRING);

#[cfg(target_os = "windows")]
impl Choice {
    pub fn of(identity: &AppIdentity) -> Self {
        Self(HSTRING::from(format!(
            r"Software\Orthant\{}\Settings",
            identity.win_app_dir
        )))
    }

    pub fn read(&self) -> Option<String> {
        let mut units = [0u16; 256];
        let mut size = std::mem::size_of_val(&units) as u32;
        // SAFETY: the size is in bytes and the buffer is aligned for UTF-16.
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                &self.0,
                w!("Language"),
                RRF_RT_REG_SZ,
                None,
                Some(units.as_mut_ptr().cast()),
                Some(&mut size),
            )
        };
        if status != ERROR_SUCCESS || !size.is_multiple_of(2) {
            return None;
        }
        let tag = units.get(..size as usize / 2)?.strip_suffix(&[0])?;
        if tag.is_empty() || tag.contains(&0) {
            return None;
        }
        String::from_utf16(tag).ok()
    }

    pub fn write(&self, tag: Option<&str>) -> bool {
        let Some(tag) = tag else {
            // SAFETY: both names are terminated and only this value is removed.
            return matches!(
                unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, &self.0, w!("Language")) },
                ERROR_SUCCESS | ERROR_FILE_NOT_FOUND
            );
        };
        let value = HSTRING::from(tag);
        let Ok(bytes) = u32::try_from((value.len() + 1) * 2) else {
            return false;
        };
        // SAFETY: the byte count includes the string's terminating null.
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                &self.0,
                w!("Language"),
                REG_SZ.0,
                Some(value.as_ptr().cast()),
                bytes,
            )
        }
        .is_ok()
    }
}

#[test]
fn only_an_intact_system_list_is_used() {
    for units in [&[][..], &[0, 0], &[0xd800, 0, 0], &[122, 104, 0]] {
        assert!(preferred(units).is_empty());
    }
    assert_eq!(preferred(&[122, 104, 0, 101, 110, 0, 0]), ["zh", "en"]);
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;
    use windows::Win32::System::Registry::{
        REG_DWORD, REG_MULTI_SZ, RRF_RT_REG_DWORD, RegDeleteKeyW,
    };

    struct TestKey {
        choice: Choice,
    }
    impl TestKey {
        fn new() -> Self {
            let id = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let key = HSTRING::from(format!(
                r"Software\OrthantLanguageTest-{}-{id}",
                std::process::id()
            ));
            let test = Self {
                choice: Choice(key),
            };
            // SAFETY: unique test key, four bytes of DWORD data.
            unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    &test.choice.0,
                    w!("Other"),
                    REG_DWORD.0,
                    Some(42u32.to_le_bytes().as_ptr().cast()),
                    4,
                )
                .ok()
                .unwrap();
            }
            test
        }
        fn check_other(&self) {
            let mut value = 0u32;
            let mut size = 4;
            // SAFETY: only DWORDs fit this four-byte buffer.
            unsafe {
                RegGetValueW(
                    HKEY_CURRENT_USER,
                    &self.choice.0,
                    w!("Other"),
                    RRF_RT_REG_DWORD,
                    None,
                    Some((&raw mut value).cast()),
                    Some(&mut size),
                )
                .ok()
                .unwrap();
            }
            assert_eq!(value, 42);
        }
    }
    impl Drop for TestKey {
        fn drop(&mut self) {
            // SAFETY: this test owns the whole key, even on failure.
            let result = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, &self.choice.0) };
            if !std::thread::panicking() {
                assert_eq!(result, ERROR_SUCCESS);
            }
        }
    }

    #[test]
    fn a_choice_is_written_read_and_cleared() {
        let key = TestKey::new();
        assert!(key.choice.write(Some("zh-Hant")));
        assert_eq!(key.choice.read().as_deref(), Some("zh-Hant"));
        key.check_other();
        assert!(key.choice.write(None));
        assert_eq!(key.choice.read(), None);
        // SAFETY: a size query without a data buffer checks actual deletion.
        let mut size = 0;
        assert_eq!(
            unsafe {
                RegGetValueW(
                    HKEY_CURRENT_USER,
                    &key.choice.0,
                    w!("Language"),
                    RRF_RT_REG_SZ,
                    None,
                    None,
                    Some(&mut size),
                )
            },
            ERROR_FILE_NOT_FOUND
        );
        key.check_other();
    }

    #[test]
    fn a_strange_choice_or_list_never_panics() {
        let key = TestKey::new();
        for (kind, data) in [
            (REG_DWORD, vec![1u16, 0]),
            (REG_SZ, vec![0]),
            (REG_MULTI_SZ, vec![122, 104, 0, 0]),
            (REG_SZ, vec![0xd800, 0]),
        ] {
            // SAFETY: the test owns the key, and size counts bytes.
            unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    &key.choice.0,
                    w!("Language"),
                    kind.0,
                    Some(data.as_ptr().cast()),
                    (data.len() * 2) as u32,
                )
                .ok()
                .unwrap();
            }
            assert_eq!(key.choice.read(), None);
        }
    }

    #[test]
    fn windows_answers_with_languages_in_order() {
        let raw = language_buffer().expect("GetThreadPreferredUILanguages");
        let names = system();
        assert!(!names.is_empty());
        let original = String::from_utf16(&raw).unwrap();
        let codes: Vec<_> = original
            .split('\0')
            .take_while(|s| !s.is_empty())
            .map(|s| s.split('-').next().unwrap())
            .collect();
        assert_eq!(names.len(), codes.len());
        assert!(
            (2..=3).contains(&codes[0].len()) && codes[0].bytes().all(|c| c.is_ascii_alphabetic())
        );
        for (name, code) in names.iter().zip(codes) {
            assert_eq!(name.split('-').next(), Some(code));
        }
        assert_eq!(system(), names);
    }
}
