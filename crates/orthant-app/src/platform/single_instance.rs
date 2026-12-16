//! Keep the instance marker alive for as long as the process owns the shell.

use orthant_core::identity::AppIdentity;
use std::path::Path;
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
    pub(crate) fn acquire(_: &AppIdentity, lock_file: &Path) -> Result<Self, SingleInstanceError> {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::OpenOptionsExt;

        let io = |error: std::io::Error| SingleInstanceError::Io(error.to_string());
        if let Some(parent) = lock_file.parent() {
            std::fs::create_dir_all(parent).map_err(io)?;
        }
        let file = std::fs::File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .custom_flags(libc::O_NOFOLLOW)
            .open(lock_file)
            .map_err(io)?;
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
    pub(crate) fn acquire(identity: &AppIdentity, _: &Path) -> Result<Self, SingleInstanceError> {
        use windows::Win32::System::Threading::CreateMutexW;
        use windows::core::PCWSTR;

        let name: Vec<u16> = identity.win_mutex_name.encode_utf16().chain([0]).collect();
        // SAFETY: name is a live, nul-terminated buffer. Check this thread's
        // last error before any other OS calls can change it.
        let (handle, status) = unsafe {
            let handle = CreateMutexW(None, false, PCWSTR(name.as_ptr()))
                .map_err(|error| SingleInstanceError::Io(error.to_string()))?;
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

        let first = SingleInstanceGuard::acquire(&identity, &lock).unwrap();
        assert!(matches!(
            SingleInstanceGuard::acquire(&identity, &lock),
            Err(SingleInstanceError::AlreadyRunning)
        ));
        drop(first);
        drop(SingleInstanceGuard::acquire(&identity, &lock).unwrap());

        #[cfg(target_os = "macos")]
        {
            std::fs::remove_file(&lock).unwrap();
            std::fs::remove_dir(lock.parent().unwrap()).unwrap();
        }
    }
}
