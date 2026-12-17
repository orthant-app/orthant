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
        let wide = |path: PathBuf| {
            path.as_os_str()
                .encode_wide()
                .chain([0])
                .collect::<Vec<_>>()
        };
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

    pub(crate) fn remove_temp(&self, name: &OsStr) {
        let _ = fs::remove_file(self.path.join(name));
    }
}
