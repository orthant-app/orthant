//! Account and directory operations for the persistent store.
use std::{
    ffi::{CStr, CString, OsStr},
    fs::File,
    io,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{
            ffi::OsStrExt,
            fs::{MetadataExt, OpenOptionsExt},
        },
    },
    path::{Path, PathBuf},
};

/// Resolve the account independently of the process's HOME override.
pub(crate) fn account_home() -> io::Result<PathBuf> {
    let mut entry = std::mem::MaybeUninit::<libc::passwd>::uninit();
    let mut result = std::ptr::null_mut();
    let mut buffer = vec![0u8; 16 * 1024];
    // SAFETY: Both output slots and the scratch buffer remain live for the
    // lookup. A successful non-null result points into these allocations.
    let code = unsafe {
        libc::getpwuid_r(
            libc::getuid(),
            entry.as_mut_ptr(),
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            &mut result,
        )
    };
    if code != 0 {
        return Err(io::Error::from_raw_os_error(code));
    }
    if result.is_null() {
        return Err(io::Error::other("cannot locate account"));
    }
    // SAFETY: getpwuid_r initialized the returned record on success.
    let home = unsafe { (*result).pw_dir };
    if home.is_null() {
        return Err(io::Error::other("cannot locate account home"));
    }
    // SAFETY: The NUL-terminated home string is copied while the buffer lives.
    let bytes = unsafe { CStr::from_ptr(home) }.to_bytes();
    Ok(PathBuf::from(OsStr::from_bytes(bytes)))
}

pub(crate) fn same_file(first: &File, second: &File) -> io::Result<bool> {
    let a = first.metadata()?;
    let b = second.metadata()?;
    Ok((a.dev(), a.ino()) == (b.dev(), b.ino()))
}

fn component(name: &OsStr) -> io::Result<CString> {
    if Path::new(name).file_name() != Some(name) {
        return Err(io::Error::other("expected a single file name"));
    }
    Ok(CString::new(name.as_bytes())?)
}

/// Perform every operation relative to the open directory, including cleanup.
pub(crate) struct Directory(File);

impl Directory {
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        File::options()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW_ANY)
            .open(path)
            .map(Self)
    }

    pub(crate) fn pin(&self) -> io::Result<File> {
        self.0.try_clone()
    }

    fn open_child(&self, name: &CStr, flags: i32) -> io::Result<File> {
        let flags = flags | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
        // SAFETY: Borrowed directory and NUL-terminated leaf are live for
        // openat. The creation mode is promoted to int for the variadic call.
        let fd = unsafe { libc::openat(self.0.as_raw_fd(), name.as_ptr(), flags, 0o666_i32) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: openat returned a new descriptor owned by this call.
        Ok(unsafe { File::from_raw_fd(fd) })
    }

    pub(crate) fn create_dir(&self, name: &OsStr) -> io::Result<Self> {
        let name = component(name)?;
        // SAFETY: The descriptor and single NUL-terminated leaf outlive mkdirat.
        if unsafe { libc::mkdirat(self.0.as_raw_fd(), name.as_ptr(), 0o777) } != 0 {
            return Err(io::Error::last_os_error());
        }
        self.open_child(&name, libc::O_RDONLY | libc::O_DIRECTORY)
            .map(Self)
    }

    pub(crate) fn read(&self, name: &OsStr) -> io::Result<File> {
        self.open_child(&component(name)?, libc::O_RDONLY)
    }

    pub(crate) fn lock_file(&self) -> io::Result<File> {
        self.open_child(c"instance.lock", libc::O_WRONLY | libc::O_CREAT)
    }

    pub(crate) fn create_temp(&self, name: &OsStr) -> io::Result<File> {
        self.open_child(
            &component(name)?,
            libc::O_RDWR | libc::O_CREAT | libc::O_EXCL,
        )
    }

    pub(crate) fn commit(&self, temp: &OsStr, replace: bool) -> io::Result<()> {
        let flags = if replace { 0 } else { libc::RENAME_EXCL };
        self.rename(temp, OsStr::new("state.json"), flags)
    }

    // Volumes without VOL_CAP_INT_RENAME_SWAP refuse Keep before either file moves.
    pub(crate) fn exchange(&self, temp: &OsStr) -> io::Result<()> {
        self.rename(temp, OsStr::new("state.json"), libc::RENAME_SWAP)
    }

    pub(crate) fn move_new(&self, from: &OsStr, to: &OsStr) -> io::Result<()> {
        self.rename(from, to, libc::RENAME_EXCL)
    }

    fn rename(&self, temp: &OsStr, to: &OsStr, flags: u32) -> io::Result<()> {
        let temp = component(temp)?;
        let to = component(to)?;
        let dir = self.0.as_raw_fd();
        // SAFETY: Both NUL-terminated leaves and the borrowed directory
        // descriptor stay alive for this same-directory rename.
        if unsafe { libc::renameatx_np(dir, temp.as_ptr(), dir, to.as_ptr(), flags) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub(crate) fn remove_temp(&self, name: &OsStr) {
        if let Ok(name) = component(name) {
            // SAFETY: The descriptor and validated leaf outlive unlinkat.
            unsafe { libc::unlinkat(self.0.as_raw_fd(), name.as_ptr(), 0) };
        }
    }
}
