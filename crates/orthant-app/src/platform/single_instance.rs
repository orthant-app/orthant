//! Keep the instance marker alive for as long as the process owns the shell.

use crate::store::StorePaths;
use orthant_core::identity::AppIdentity;
#[cfg(target_os = "windows")]
use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SingleInstanceError {
    AlreadyRunning,
    Io(String),
}

pub(crate) struct SingleInstanceGuard {
    #[cfg(target_os = "macos")]
    _file: std::fs::File,
    #[cfg(target_os = "windows")]
    handle: HANDLE,
}

impl SingleInstanceGuard {
    #[cfg(target_os = "macos")]
    pub(crate) fn acquire(
        _: &AppIdentity,
        paths: &mut StorePaths,
    ) -> Result<Self, SingleInstanceError> {
        use std::os::fd::AsRawFd;

        let io = |error: std::io::Error| SingleInstanceError::Io(error.to_string());
        let file = paths.open_lock().map_err(io)?;
        // SAFETY: The open file owns this descriptor throughout flock.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            let error = std::io::Error::last_os_error();
            return Err(if error.raw_os_error() == Some(libc::EWOULDBLOCK) {
                SingleInstanceError::AlreadyRunning
            } else {
                io(error)
            });
        }
        // Never unlink the file. Contenders must lock the same inode.
        Ok(Self { _file: file })
    }

    #[cfg(target_os = "windows")]
    pub(crate) fn acquire(
        identity: &AppIdentity,
        _: &mut StorePaths,
    ) -> Result<Self, SingleInstanceError> {
        use windows::Win32::Foundation::ERROR_ACCESS_DENIED;
        use windows::Win32::System::Threading::CreateMutexW;
        use windows::core::PCWSTR;

        let name: Vec<u16> = identity.win_mutex_name.encode_utf16().chain([0]).collect();
        // SAFETY: name is a live, nul-terminated buffer. Check this thread's
        // last error before any other OS calls can change it.
        let (handle, status) = unsafe {
            let handle = CreateMutexW(None, false, PCWSTR(name.as_ptr())).map_err(|error| {
                // An elevated first copy can deny full access to its mutex.
                if error.code() == ERROR_ACCESS_DENIED.to_hresult() {
                    SingleInstanceError::AlreadyRunning
                } else {
                    SingleInstanceError::Io(error.to_string())
                }
            })?;
            (handle, GetLastError())
        };
        let guard = Self { handle };
        if status == ERROR_ALREADY_EXISTS {
            // Dropping the duplicate handle leaves only the first instance's.
            return Err(SingleInstanceError::AlreadyRunning);
        }
        Ok(guard)
    }
}

#[cfg(target_os = "windows")]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        // SAFETY: This guard owns exactly one successful CreateMutexW handle.
        let _ = unsafe { CloseHandle(self.handle) };
    }
}

#[cfg(target_os = "windows")]
pub(super) const WATCH_CLASS: &str = "OrthantDisplays";

#[cfg(target_os = "windows")]
pub(super) fn reopen_message(name: &str) -> u32 {
    use windows::Win32::UI::WindowsAndMessaging::RegisterWindowMessageW;
    use windows::core::HSTRING;

    // SAFETY: the registered name is NUL-terminated and copied by Windows.
    unsafe { RegisterWindowMessageW(&HSTRING::from(format!("{name}ReopenRequest"))) }
}

#[cfg(target_os = "windows")]
pub(crate) fn ask_to_reopen(identity: &AppIdentity) -> bool {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, FindWindowW, GetWindowThreadProcessId, PostMessageW,
    };
    use windows::core::HSTRING;

    let message = reopen_message(identity.display_name);
    if message == 0 {
        return false;
    }
    // SAFETY: both names are terminated. Post only to the matching watch,
    // without pointers or waiting for its UI thread to run.
    unsafe {
        let Ok(hwnd) = FindWindowW(
            &HSTRING::from(WATCH_CLASS),
            &HSTRING::from(identity.display_name),
        ) else {
            return false;
        };
        let mut pid = 0;
        if GetWindowThreadProcessId(hwnd, Some(&mut pid)) == 0 {
            return false;
        }
        // A denied foreground grant still lets us ask for the window.
        let _ = AllowSetForegroundWindow(pid);
        PostMessageW(Some(hwnd), message, WPARAM(0), LPARAM(0)).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acquire_detects_second_instance_and_releases_on_drop() {
        let lock = std::env::temp_dir()
            .join(format!("orthant-instance-test-{}", std::process::id()))
            .join("instance.lock");
        #[cfg(target_os = "macos")]
        let identity = AppIdentity::dev();
        #[cfg(target_os = "windows")]
        let identity = AppIdentity {
            win_mutex_name: format!("OrthantMutexTest-{}", std::process::id()).leak(),
            ..AppIdentity::dev()
        };

        let parent = lock.parent().unwrap().to_owned();
        let mut paths = StorePaths::resolve(
            &identity,
            &crate::flags::Flags {
                state_dir: Some(parent.clone()),
                ..Default::default()
            },
            &crate::store::OsBaseDirs::Windows {
                app_data: parent.with_extension("roaming"),
            },
        )
        .unwrap();
        let first = SingleInstanceGuard::acquire(&identity, &mut paths).unwrap();
        assert!(matches!(
            SingleInstanceGuard::acquire(&identity, &mut paths),
            Err(SingleInstanceError::AlreadyRunning)
        ));
        drop(first);
        drop(SingleInstanceGuard::acquire(&identity, &mut paths).unwrap());

        #[cfg(target_os = "macos")]
        {
            std::fs::remove_file(&lock).unwrap();
            std::fs::remove_dir(lock.parent().unwrap()).unwrap();
        }
    }
}

#[cfg(all(test, target_os = "windows"))]
mod named_objects {
    use super::*;
    use windows::Win32::Foundation::ERROR_ACCESS_DENIED;
    use windows::Win32::Security::{
        ACL, ACL_REVISION, InitializeAcl, InitializeSecurityDescriptor, PSECURITY_DESCRIPTOR,
        SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR, SetSecurityDescriptorDacl,
    };
    use windows::Win32::System::Threading::{CreateEventW, CreateMutexW};
    use windows::core::{HSTRING, Owned};

    fn test_instance(kind: &str) -> (AppIdentity, StorePaths) {
        let name: &str = format!("OrthantMutex{kind}-{}", std::process::id()).leak();
        let identity = AppIdentity {
            display_name: name,
            win_mutex_name: name,
            ..AppIdentity::dev()
        };
        let dirs = crate::store::OsBaseDirs::Windows {
            app_data: std::env::temp_dir().join(name),
        };
        let paths = StorePaths::resolve(&identity, &Default::default(), &dirs).unwrap();
        (identity, paths)
    }

    #[test]
    fn a_mutex_that_denies_access_still_means_already_running() {
        let (identity, mut paths) = test_instance("Denied");
        let name = HSTRING::from(identity.win_mutex_name);
        #[repr(C, align(4))]
        struct AlignedAcl(ACL);
        let mut acl = AlignedAcl(ACL::default());
        let mut descriptor = SECURITY_DESCRIPTOR::default();
        let sd = PSECURITY_DESCRIPTOR((&raw mut descriptor).cast());
        const SECURITY_DESCRIPTOR_REVISION: u32 = 1;
        // SAFETY: the descriptor and its empty ACL live through creation.
        // Each successful call gives us one handle to close.
        let first = unsafe {
            InitializeSecurityDescriptor(sd, SECURITY_DESCRIPTOR_REVISION).unwrap();
            InitializeAcl(&mut acl.0, size_of::<ACL>() as u32, ACL_REVISION).unwrap();
            SetSecurityDescriptorDacl(sd, true, Some(&acl.0), false).unwrap();
            let attributes = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd.0,
                ..Default::default()
            };
            Owned::new(CreateMutexW(Some(&attributes), false, &name).unwrap())
        };
        // A null ACL would allow the second open and miss the error path.
        // SAFETY: the name is terminated and any returned handle is ours.
        let reopen = unsafe { CreateMutexW(None, false, &name).map(|h| Owned::new(h)) };
        assert_eq!(reopen.unwrap_err().code(), ERROR_ACCESS_DENIED.to_hresult());
        assert_eq!(
            SingleInstanceGuard::acquire(&identity, &mut paths).err(),
            Some(SingleInstanceError::AlreadyRunning)
        );
        assert!(
            crate::acquire_instance(identity, &mut paths)
                .unwrap()
                .is_none()
        );
        let mut lines = Vec::new();
        let code = crate::second_copy(&identity, &mut lines);
        assert_eq!(lines, ["[orthant] instance: already-running"]);
        assert_eq!(code, std::process::ExitCode::SUCCESS);
        drop(first);
        drop(SingleInstanceGuard::acquire(&identity, &mut paths).unwrap());
    }

    #[test]
    fn a_name_taken_by_an_event_is_an_io_error() {
        let (identity, mut paths) = test_instance("Event");
        let name = HSTRING::from(identity.win_mutex_name);
        // SAFETY: the name is terminated and we own the returned handle.
        let _event = unsafe { Owned::new(CreateEventW(None, false, false, &name).unwrap()) };
        assert!(matches!(
            SingleInstanceGuard::acquire(&identity, &mut paths),
            Err(SingleInstanceError::Io(_))
        ));
    }
}
