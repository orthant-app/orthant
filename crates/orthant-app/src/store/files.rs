//! Keep an open handle to the validated parent, even across a lazy first save.
use super::{check_file, confirmed_missing, invalid, is_link};
use crate::platform::storage::{Directory, same_file};
use std::{
    ffi::OsStr,
    fs::{self, File},
    io::{self, ErrorKind, Read, Write},
    path::{Path, PathBuf},
};

#[derive(Debug)]
pub(super) struct GuardedFile {
    path: PathBuf,
    anchor: PathBuf,
    handle: File,
}

impl GuardedFile {
    pub(super) fn new(path: PathBuf) -> io::Result<Self> {
        for ancestor in path.ancestors().skip(1) {
            match Directory::open(ancestor) {
                Ok(dir) => {
                    return Ok(Self {
                        anchor: ancestor.to_owned(),
                        handle: dir.pin()?,
                        path,
                    });
                }
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            }
        }
        Err(invalid("missing storage root"))
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    fn parent(&self) -> &Path {
        self.path.parent().expect("validated parent")
    }

    fn directory(&self) -> io::Result<Directory> {
        let dir = Directory::open(&self.anchor)?;
        if !same_file(&dir.pin()?, &self.handle)? {
            return Err(invalid("storage directory changed"));
        }
        Ok(dir)
    }

    fn ensure_parent(&mut self) -> io::Result<Directory> {
        let mut dir = self.directory()?;
        let missing = self.parent().strip_prefix(&self.anchor).unwrap().to_owned();
        for name in &missing {
            // Exclusive creation: an unexpected existing child could now
            // be a link, or a replacement directory with different data.
            dir = dir.create_dir(name)?;
            self.handle = dir.pin()?;
            self.anchor.push(name);
        }
        Ok(dir)
    }

    /// Only a missing leaf in the pinned tree counts as confirmed absence.
    pub(super) fn open(&self) -> io::Result<Option<File>> {
        let dir = self.directory()?;
        if let Some(next) = self
            .parent()
            .strip_prefix(&self.anchor)
            .unwrap()
            .iter()
            .next()
        {
            return match fs::symlink_metadata(self.anchor.join(next)) {
                Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e),
                Ok(_) => Err(invalid("storage directory appeared after validation")),
            };
        }
        check_file(&self.path)?;
        match dir.read(self.path.file_name().unwrap()) {
            Ok(file) => {
                check_open_file(&file)?;
                Ok(Some(file))
            }
            Err(e) if confirmed_missing(&self.path, &e) => Ok(None),
            Err(e) => Err(e),
        }
    }

    #[cfg(target_os = "macos")]
    pub(super) fn open_lock(&mut self, lock: &Path) -> io::Result<File> {
        let dir = self.ensure_parent()?;
        check_file(lock)?;
        let file = dir.lock_file()?;
        check_open_file(&file)?;
        Ok(file)
    }

    pub(super) fn read_state(&self) -> io::Result<Option<Snapshot>> {
        let Some(mut file) = self.open()? else {
            return Ok(None);
        };
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        Ok(Some(Snapshot { file, bytes }))
    }

    fn check_destination(&self, previous: Option<&Snapshot>) -> io::Result<()> {
        let unchanged = match (previous, self.open()?) {
            (None, None) => true,
            (Some(previous), Some(mut file)) if same_file(&file, &previous.file)? => {
                let mut bytes = Vec::new();
                file.read_to_end(&mut bytes)?;
                bytes == previous.bytes
            }
            _ => false,
        };
        if !unchanged {
            return Err(invalid("state.json changed since load"));
        }
        Ok(())
    }

    pub(super) fn atomic_write(
        &mut self,
        bytes: Vec<u8>,
        previous: Option<&Snapshot>,
        sequence: u64,
    ) -> io::Result<Snapshot> {
        let dir = self.ensure_parent()?;
        self.check_destination(previous)?;
        let name = format!("state.json.tmp.{}.{sequence}", std::process::id());
        let temp = OsStr::new(&name);
        let mut file = dir.create_temp(temp)?;
        let result = (|| {
            file.write_all(&bytes)?;
            file.flush()?;
            file.sync_all()?;
            self.check_destination(previous)?;
            let candidate = dir.read(temp)?;
            check_open_file(&candidate)?;
            if !same_file(&file, &candidate)? {
                return Err(invalid("temporary state file changed"));
            }
            dir.commit(temp, previous.is_some())?;
            // Keep the verified reader. Retaining the writer would block
            // Windows readers that share only read access.
            Ok(Snapshot {
                file: candidate,
                bytes,
            })
        })();
        if result.is_err()
            && dir
                .read(temp)
                .and_then(|current| same_file(&file, &current))
                .unwrap_or(false)
        {
            dir.remove_temp(temp);
        }
        result
    }
}

/// Keeping the handle alive prevents ID reuse. The original bytes also catch
/// changes made in place without replacing the file.
pub(super) struct Snapshot {
    file: File,
    pub(super) bytes: Vec<u8>,
}

fn check_open_file(file: &File) -> io::Result<()> {
    let meta = file.metadata()?;
    #[cfg(unix)]
    let links = std::os::unix::fs::MetadataExt::nlink(&meta);
    #[cfg(windows)]
    let links = winapi_util::file::information(file)?.number_of_links();
    if is_link(&meta) || !meta.is_file() || links != 1 {
        return Err(invalid("expected a regular, unaliased file"));
    }
    Ok(())
}
