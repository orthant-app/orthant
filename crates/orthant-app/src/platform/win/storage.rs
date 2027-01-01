//! Pin the resolved directory chain while operating on a Windows path.
use std::{
    ffi::OsStr,
    fs::{self, File},
    io,
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
};
use windows::{
    Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_LIST_DIRECTORY, FILE_SHARE_READ, FILE_SHARE_WRITE, MOVE_FILE_FLAGS, MoveFileExW,
        REPLACE_FILE_FLAGS, ReplaceFileW,
    },
    core::PCWSTR,
};

pub(crate) fn same_file(first: &File, second: &File) -> io::Result<bool> {
    let key = |file: &File| -> io::Result<_> {
        let info = winapi_util::file::information(file)?;
        Ok((info.volume_serial_number(), info.file_index()))
    };
    Ok(key(first)? == key(second)?)
}

// ReplaceFile opens its replacement without sharing. Retain only identity
// while the name changes, including when undoing a raced replacement.
pub(crate) fn identity_handle(path: &Path, file: &File) -> io::Result<File> {
    let pin = File::options()
        .access_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)?;
    if !same_file(&pin, file)? {
        return Err(io::Error::other("file changed while pinning"));
    }
    Ok(pin)
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

const DIRECTORY_FLAGS: u32 = FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0;

pub(crate) struct Directory {
    path: PathBuf,
    _parents: Vec<File>,
}

impl Directory {
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        // Exclude delete sharing on every component for the operation. This
        // prevents a parent rename while the ordinary Win32 paths are in use.
        let mut parents = Vec::new();
        for dir in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
            let file = File::options()
                .access_mode(FILE_LIST_DIRECTORY.0)
                .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
                .custom_flags(DIRECTORY_FLAGS)
                .open(dir)?;
            let meta = file.metadata()?;
            if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
                return Err(io::Error::other("unexpected directory or reparse point"));
            }
            parents.push(file);
        }
        Ok(Self {
            path: path.to_owned(),
            _parents: parents,
        })
    }

    pub(crate) fn pin(&self) -> io::Result<File> {
        // Retain identity across operations without locking ancestors for the
        // lifetime of the application.
        File::options()
            .access_mode(0)
            .custom_flags(DIRECTORY_FLAGS)
            .open(&self.path)
    }

    pub(crate) fn create_dir(&self, name: &OsStr) -> io::Result<Self> {
        let path = self.path.join(name);
        fs::create_dir(&path)?;
        Self::open(&path)
    }

    pub(crate) fn read(&self, name: &OsStr) -> io::Result<File> {
        File::options()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(self.path.join(name))
    }

    pub(crate) fn create_temp(&self, name: &OsStr) -> io::Result<File> {
        File::create_new(self.path.join(name))
    }

    pub(crate) fn commit(&self, temp: &OsStr, replace: bool) -> io::Result<()> {
        let from = self.path.join(temp);
        let to = self.path.join("state.json");
        if replace {
            return fs::rename(from, to);
        }
        move_new(&from, &to)
    }

    // Reserve a private namespace for the backup. ReplaceFile may overwrite
    // an existing backup, so never pass it an unreserved sibling name.
    pub(crate) fn exchange(&self, temp: &OsStr) -> io::Result<()> {
        let state = self.path.join("state.json");
        let replacement = self.path.join(temp);
        let scratch = replacement.with_extension("swap");
        fs::create_dir(&scratch)?;
        let result = (|| {
            let _guard = Self::open(&scratch)?;
            let backup = scratch.join("previous");
            let to = wide(&state);
            let from = wide(&replacement);
            let old = wide(&backup);
            // SAFETY: All three buffers are NUL-terminated and their
            // directories stay pinned during the call.
            let replaced = unsafe {
                ReplaceFileW(
                    PCWSTR(to.as_ptr()),
                    PCWSTR(from.as_ptr()),
                    PCWSTR(old.as_ptr()),
                    REPLACE_FILE_FLAGS(0),
                    None,
                    None,
                )
            };
            if let Err(error) = replaced {
                // A partial failure can leave the original at the backup
                // path. Never overwrite a newly arrived file to restore it.
                if error.code()
                    == windows::Win32::Foundation::ERROR_UNABLE_TO_MOVE_REPLACEMENT_2.to_hresult()
                {
                    let _ = move_new(&backup, &state);
                }
                return Err(io::Error::other(error));
            }
            move_new(&backup, &replacement)
        })();
        // A nonempty scratch directory holds the only displaced file.
        let _ = fs::remove_dir(scratch);
        result
    }

    pub(crate) fn remove_temp(&self, name: &OsStr) {
        let _ = fs::remove_file(self.path.join(name));
    }
}

fn move_new(from: &Path, to: &Path) -> io::Result<()> {
    let from = wide(from);
    let to = wide(to);
    // SAFETY: These paths were validated by Win32 on open. Both owned,
    // NUL-terminated buffers outlive this non-replacing move.
    unsafe {
        MoveFileExW(
            PCWSTR(from.as_ptr()),
            PCWSTR(to.as_ptr()),
            MOVE_FILE_FLAGS(0),
        )
    }
    .map_err(io::Error::other)
}
