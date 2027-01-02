//! Launch at login. Only Run belongs to us. The user's choice in
//! StartupApproved belongs to Windows and survives edits to Run.

use async_channel::Receiver;
use orthant_core::identity::AppIdentity;
use orthant_core::login_item::{LoginItemStatus, windows_login_item_status};
use std::{path::Path, sync::mpsc, thread};
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_ROUTINE_FLAGS, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ,
    RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, w};

pub(super) struct WinLoginItem {
    run: HSTRING,
    approved: HSTRING,
    name: HSTRING,
}

type Job = Box<dyn FnOnce(&WinLoginItem) + Send>;

pub(in crate::platform) struct WinLoginItemWorker {
    jobs: mpsc::Sender<Job>,
}

impl WinLoginItemWorker {
    pub fn new(identity: AppIdentity) -> Self {
        let (jobs, queue) = mpsc::channel::<Job>();
        thread::spawn(move || {
            let item = WinLoginItem::new(&identity);
            for job in queue {
                job(&item);
            }
        });
        Self { jobs }
    }

    fn submit<T: Send + 'static>(
        &self,
        job: impl FnOnce(&WinLoginItem) -> T + Send + 'static,
    ) -> Receiver<T> {
        let (result, reply) = async_channel::bounded(1);
        let _ = self.jobs.send(Box::new(move |item| {
            let _ = result.try_send(job(item));
        }));
        reply
    }

    pub fn status(&self) -> Receiver<LoginItemStatus> {
        self.submit(WinLoginItem::status)
    }

    pub fn set_enabled(&self, enabled: bool) -> Receiver<LoginItemStatus> {
        self.submit(move |item| {
            let Ok(exe) = std::env::current_exe() else {
                return LoginItemStatus::Unsupported;
            };
            if !item.set_enabled(enabled, &exe) {
                crate::log::line("login-item: change failed", &[]);
            }
            item.status_for(&exe)
        })
    }

    pub fn open_settings(&self) -> Receiver<()> {
        self.submit(|item| {
            if !item.open_settings() {
                crate::log::line("login-item: settings failed", &[]);
            }
        })
    }
}

impl WinLoginItem {
    pub fn new(identity: &AppIdentity) -> Self {
        Self {
            run: HSTRING::from(r"Software\Microsoft\Windows\CurrentVersion\Run"),
            approved: HSTRING::from(
                r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run",
            ),
            name: HSTRING::from(identity.win_startup_value),
        }
    }

    pub fn status(&self) -> LoginItemStatus {
        std::env::current_exe().map_or(LoginItemStatus::Unsupported, |exe| self.status_for(&exe))
    }

    fn status_for(&self, exe: &Path) -> LoginItemStatus {
        let matches = match self.read(&self.run, RRF_RT_REG_SZ) {
            Ok(None) => false,
            Ok(Some(bytes)) => match run_matches(&bytes, exe) {
                Some(matches) => matches,
                None => return LoginItemStatus::Unsupported,
            },
            Err(()) => return LoginItemStatus::Unsupported,
        };
        if !matches {
            return windows_login_item_status(false, None);
        }
        match self.read(&self.approved, RRF_RT_REG_BINARY) {
            Ok(record) => windows_login_item_status(true, record.as_deref()),
            Err(()) => LoginItemStatus::Unsupported,
        }
    }

    /// Only a confirmed missing value is absent. A type mismatch, read
    /// failure or race between the probe and read must never imply approval.
    fn read(&self, key: &HSTRING, kind: REG_ROUTINE_FLAGS) -> Result<Option<Vec<u8>>, ()> {
        let mut size = 0;
        // SAFETY: terminated names, a local byte count and no data buffer.
        match unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key,
                &self.name,
                kind,
                None,
                None,
                Some(&mut size),
            )
        } {
            ERROR_FILE_NOT_FOUND => return Ok(None),
            ERROR_SUCCESS => (),
            _ => return Err(()),
        }
        let mut data = vec![0u8; size as usize];
        if size != 0 {
            // SAFETY: the buffer holds the probed number of bytes. On
            // success size is the number actually copied, possibly fewer.
            unsafe {
                RegGetValueW(
                    HKEY_CURRENT_USER,
                    key,
                    &self.name,
                    kind,
                    None,
                    Some(data.as_mut_ptr().cast()),
                    Some(&mut size),
                )
            }
            .ok()
            .map_err(|_| ())?;
            data.truncate(size as usize);
        }
        Ok(Some(data))
    }

    pub fn set_enabled(&self, enabled: bool, exe: &Path) -> bool {
        if !enabled {
            // SAFETY: terminated names for this identity's Run value only.
            let result = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, &self.run, &self.name) };
            return matches!(result, ERROR_SUCCESS | ERROR_FILE_NOT_FOUND);
        }
        let Some(exe) = exe.to_str() else {
            return false;
        };
        let command = HSTRING::from(format!("\"{exe}\""));
        let Ok(size) = u32::try_from((command.len() + 1) * 2) else {
            return false;
        };
        // SAFETY: terminated names and a quoted UTF-16 command that lives
        // through the call. REG_SZ counts bytes including the terminator.
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                &self.run,
                &self.name,
                REG_SZ.0,
                Some(command.as_ptr().cast()),
                size,
            )
        }
        .is_ok()
    }

    pub fn open_settings(&self) -> bool {
        // SAFETY: static terminated strings, no arguments or window handles.
        let result = with_shell_com(|| unsafe {
            ShellExecuteW(
                None,
                w!("open"),
                w!("ms-settings:startupapps"),
                None,
                None,
                SW_SHOWNORMAL,
            )
        });
        result.0 as isize > 32
    }
}

fn with_shell_com<T>(call: impl FnOnce() -> T) -> T {
    // Shell extensions can need COM. End the apartment before the worker waits again.
    // SAFETY: the reserved pointer is null.
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
    // ShellExecuteW can still succeed if COM initialization failed.
    let result = call();
    if com.is_ok() {
        // SAFETY: balance this thread's successful call, including S_FALSE.
        unsafe { CoUninitialize() };
    }
    result
}

/// The executable is the first quoted path or unquoted token, ignoring
/// arguments. A malformed command names no copy. Invalid UTF-16 is unreadable.
fn run_matches(bytes: &[u8], exe: &Path) -> Option<bool> {
    let (pairs, rest) = bytes.as_chunks::<2>();
    if !rest.is_empty() {
        return None;
    }
    let units: Vec<_> = pairs
        .iter()
        .copied()
        .map(u16::from_le_bytes)
        .take_while(|&u| u != 0)
        .collect();
    let command = String::from_utf16(&units).ok()?;
    let command = command.trim();
    let named = match command.strip_prefix('"') {
        Some(rest) => rest.split_once('"').map(|(path, _)| path),
        None => command.split(' ').next(),
    };
    let normalize = |path: &str| path.replace('/', "\\").to_lowercase();
    let exe = exe.to_str()?;
    Some(named.is_some_and(|path| !path.is_empty() && normalize(path) == normalize(exe)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use orthant_core::login_item::LoginItemStatus::*;
    use std::time::{SystemTime, UNIX_EPOCH};
    use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, WIN32_ERROR};
    use windows::Win32::System::Registry::{REG_BINARY, RegDeleteTreeW};

    struct Fixture {
        root: HSTRING,
        item: WinLoginItem,
    }

    impl Fixture {
        fn new() -> Self {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let root = format!(r"Software\OrthantDevTest\{}-{nonce}", std::process::id());
            Self {
                root: HSTRING::from(&root),
                item: WinLoginItem {
                    run: HSTRING::from(format!(r"{root}\Run")),
                    approved: HSTRING::from(format!(r"{root}\StartupApproved\Run")),
                    name: HSTRING::from("Fixture"),
                },
            }
        }

        fn write(&self, key: &HSTRING, kind: u32, bytes: &[u8]) {
            // SAFETY: a disposable key, terminated names and a live buffer
            // whose size is the byte count supplied.
            unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    key,
                    w!("Fixture"),
                    kind,
                    Some(bytes.as_ptr().cast()),
                    bytes.len() as u32,
                )
            }
            .ok()
            .unwrap();
        }

        fn write_command(&self, command: &str) {
            let bytes: Vec<u8> = command
                .encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect();
            self.write(&self.item.run, REG_SZ.0, &bytes);
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            // SAFETY: only the unique HKCU test subtree for this fixture.
            let result = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &self.root) };
            check_cleanup(result, std::thread::panicking(), std::io::stderr());
        }
    }

    fn check_cleanup(result: WIN32_ERROR, unwinding: bool, mut report: impl std::io::Write) {
        if !matches!(result, ERROR_SUCCESS | ERROR_FILE_NOT_FOUND) {
            assert!(unwinding, "fixture cleanup failed: {result:?}");
            let _ = writeln!(report, "fixture cleanup failed: {result:?}");
        }
    }

    #[test]
    fn the_settings_call_uses_a_single_threaded_apartment_only_during_the_call() {
        use windows::Win32::System::Com::{APTTYPE_MAINSTA, APTTYPE_STA, CoGetApartmentType};

        thread::spawn(|| {
            let apartment = || {
                let mut kind = Default::default();
                let mut qualifier = Default::default();
                // SAFETY: both out-pointers refer to local values on this thread.
                unsafe { CoGetApartmentType(&mut kind, &mut qualifier) }.map(|()| kind)
            };

            with_shell_com(|| {
                assert!(matches!(apartment(), Ok(APTTYPE_MAINSTA | APTTYPE_STA)));
            });
            // Other WinRT calls can leave the process with an implicit MTA.
            assert!(!matches!(apartment(), Ok(APTTYPE_MAINSTA | APTTYPE_STA)));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn cleanup_failure_panics_only_without_an_existing_panic() {
        assert!(
            std::panic::catch_unwind(|| check_cleanup(ERROR_ACCESS_DENIED, false, Vec::new()))
                .is_err()
        );
        let mut report = Vec::new();
        check_cleanup(ERROR_ACCESS_DENIED, true, &mut report);
        assert!(
            String::from_utf8(report)
                .unwrap()
                .contains("WIN32_ERROR(5)")
        );
    }

    #[test]
    fn run_round_trip_and_external_approval_changes_are_read_live() {
        let fixture = Fixture::new();
        let item = &fixture.item;
        let exe = std::env::current_exe().unwrap();
        assert_eq!(item.status(), Disabled);
        assert!(item.set_enabled(true, &exe));
        assert_eq!(item.status(), Enabled);
        assert!(item.set_enabled(false, &exe));
        assert_eq!(item.status(), Disabled);
        assert!(item.set_enabled(false, &exe));
        fixture.write(&item.approved, REG_BINARY.0, &[3, 0, 0, 0]);
        assert_eq!(item.status(), Disabled);
        assert!(item.set_enabled(true, &exe));
        assert_eq!(item.status(), RequiresApproval);
        assert!(item.set_enabled(false, &exe));
        assert!(item.set_enabled(true, &exe));
        assert_eq!(item.status(), RequiresApproval);
        fixture.write(&item.approved, REG_BINARY.0, &[2, 0, 0, 0]);
        assert_eq!(item.status(), Enabled);
        fixture.write(&item.approved, REG_BINARY.0, &[]);
        assert_eq!(item.status(), Unsupported);
        fixture.write(&item.approved, REG_SZ.0, &[0, 0]);
        assert_eq!(item.status(), Unsupported);
        fixture.write(&item.run, REG_BINARY.0, &[2]);
        assert_eq!(item.status(), Unsupported);
    }

    #[test]
    fn run_matches_only_the_named_executable_in_a_windows_command() {
        let fixture = Fixture::new();
        let item = &fixture.item;
        let exe = Path::new(r"C:\Program Files\Ört\OrthantDev.exe");
        assert!(item.set_enabled(true, exe));
        assert_eq!(item.status_for(exe), Enabled);
        assert_eq!(item.status_for(Path::new(r"C:\Program")), Disabled);
        fixture.write_command(r#""c:/PROGRAM FILES/ört/orthantdev.EXE" --minimized"#);
        assert_eq!(item.status_for(exe), Enabled);
        fixture.write_command(r"C:\Tools\OrthantDev.exe --minimized");
        assert_eq!(
            item.status_for(Path::new(r"C:\Tools\OrthantDev.exe")),
            Enabled
        );
        assert_eq!(item.status_for(exe), Disabled);
        fixture.write_command(r#""C:\Program Files\Ört\OrthantDev.exe"#);
        assert_eq!(item.status_for(exe), Disabled);
        fixture.write_command("");
        assert_eq!(item.status_for(exe), Disabled);
    }
}
