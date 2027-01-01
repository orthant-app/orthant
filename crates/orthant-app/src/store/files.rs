//! Keep an open handle to the validated parent, even across a lazy first save.
use super::{check_file, confirmed_missing, folded, invalid, is_link};
use crate::platform::storage::{Directory, same_file};
use std::{
    ffi::OsStr,
    fs::{self, File},
    io::{self, ErrorKind, Read, Write},
    path::{Path, PathBuf},
};

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Step {
    Create,
    Write,
    Sync,
    Read,
    Compare,
    Check,
    Replace,
}

#[cfg(test)]
type Fault = (Step, fn(&Path) -> io::Result<()>);

#[derive(Debug)]
pub(super) struct GuardedFile {
    path: PathBuf,
    anchor: PathBuf,
    handle: File,
    #[cfg(test)]
    pub(super) fault: Option<Fault>,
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
                        #[cfg(test)]
                        fault: None,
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
        #[cfg(windows)]
        let file = crate::platform::storage::identity_handle(&self.path, &file)?;
        Ok(Some(Snapshot { file, bytes }))
    }

    fn check_destination(&self, previous: Option<&Snapshot>) -> Result<(), WriteError> {
        let unchanged = match (previous, self.open().map_err(WriteError::Read)?) {
            (None, None) => true,
            (Some(previous), Some(file)) => previous.matches(file).map_err(WriteError::Read)?,
            _ => false,
        };
        if !unchanged {
            return Err(WriteError::Changed);
        }
        Ok(())
    }

    #[cfg(test)]
    fn inject(&self, step: Step) -> io::Result<()> {
        if let Some((at, fault)) = self.fault
            && at == step
        {
            fault(&self.path)?;
        }
        Ok(())
    }

    pub(super) fn keep(
        &mut self,
        bytes: Vec<u8>,
        sequence: u64,
        reserved: &[PathBuf],
    ) -> Result<(Snapshot, Option<String>), WriteError> {
        let Some(old) = self.read_state().map_err(WriteError::Read)? else {
            return self.atomic_write(bytes, None, sequence).map(|s| (s, None));
        };
        let dir = self.directory().map_err(WriteError::Read)?;
        #[cfg(test)]
        self.inject(Step::Create)?;
        let mut n = 1;
        let (name, mut copy) = loop {
            let name = if n == 1 {
                "state.old.json".into()
            } else {
                format!("state.old-{n}.json")
            };
            if reserved.contains(&folded(&self.path.with_file_name(&name))?) {
                n += 1;
                continue;
            }
            match dir.create_temp(OsStr::new(&name)) {
                Ok(file) => break (name, file),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => n += 1,
                Err(e) => return Err(e.into()),
            }
        };
        let leaf = OsStr::new(&name);
        let result = (|| {
            #[cfg(test)]
            self.inject(Step::Write)?;
            copy.write_all(&old.bytes)?;
            #[cfg(test)]
            self.inject(Step::Sync)?;
            copy.sync_all()?;
            #[cfg(test)]
            self.inject(Step::Read)?;
            let check = dir.read(leaf)?;
            #[cfg(test)]
            self.inject(Step::Compare)?;
            verify_copy(check, &copy, &old.bytes)?;
            self.write(&dir, bytes, Some(&old), sequence, Some((leaf, &copy)))
        })();
        if result.is_err() {
            remove_ours(&dir, leaf, &copy);
        }
        result.map(|snapshot| (snapshot, Some(name)))
    }

    pub(super) fn atomic_write(
        &mut self,
        bytes: Vec<u8>,
        previous: Option<&Snapshot>,
        sequence: u64,
    ) -> Result<Snapshot, WriteError> {
        let dir = self.ensure_parent()?;
        self.check_destination(previous)?;
        self.write(&dir, bytes, previous, sequence, None)
    }

    fn write(
        &self,
        dir: &Directory,
        bytes: Vec<u8>,
        previous: Option<&Snapshot>,
        sequence: u64,
        backup: Option<(&OsStr, &File)>,
    ) -> Result<Snapshot, WriteError> {
        let name = format!("state.json.tmp.{}.{sequence}", std::process::id());
        let temp = OsStr::new(&name);
        let mut file = dir.create_temp(temp)?;
        let stage = (|| {
            file.write_all(&bytes)?;
            file.flush()?;
            file.sync_all()?;
            let candidate = dir.read(temp)?;
            check_open_file(&candidate)?;
            if !same_file(&file, &candidate)? {
                return Err(invalid("temporary state file changed"));
            }
            #[cfg(windows)]
            let candidate = crate::platform::storage::identity_handle(
                &self.path.with_file_name(temp),
                &candidate,
            )?;
            Ok(Snapshot {
                file: candidate,
                bytes,
            })
        })();
        let candidate = stage.inspect_err(|_| remove_ours(dir, temp, &file))?;
        drop(file);
        let result = (|| {
            #[cfg(test)]
            self.inject(Step::Check)?;
            self.check_destination(previous)?;
            #[cfg(test)]
            self.inject(Step::Replace)?;
            if let (Some(old), Some((leaf, copy))) = (previous, backup) {
                dir.exchange(temp).map_err(|error| {
                    self.check_destination(previous)
                        .err()
                        .unwrap_or(WriteError::Write(error))
                })?;
                // There is no conditional rename. Inspect what was actually
                // displaced before discarding it, even on a byte-for-byte swap.
                let checked = match dir.read(temp).and_then(|file| old.matches(file)) {
                    Ok(true) => dir
                        .read(leaf)
                        .and_then(|file| verify_copy(file, copy, &old.bytes))
                        .map_err(WriteError::Write),
                    Ok(false) => Err(WriteError::Changed),
                    Err(error) => Err(WriteError::Read(error)),
                };
                if let Err(error) = checked {
                    if self.check_destination(Some(&candidate)).is_ok() {
                        dir.exchange(temp)?;
                    }
                    return Err(error);
                }
                remove_ours(dir, temp, &old.file);
            } else if let Err(error) = dir.commit(temp, previous.is_some()) {
                self.check_destination(previous)?;
                return Err(error.into());
            }
            Ok(())
        })();
        result.inspect_err(|_| remove_ours(dir, temp, &candidate.file))?;
        Ok(candidate)
    }
}

fn verify_copy(mut file: File, copy: &File, expected: &[u8]) -> io::Result<()> {
    check_open_file(&file)?;
    let mut contents = Vec::new();
    file.read_to_end(&mut contents)?;
    if !same_file(&file, copy)? || contents != expected {
        return Err(invalid("settings copy changed"));
    }
    Ok(())
}

fn remove_ours(dir: &Directory, name: &OsStr, file: &File) {
    if dir
        .read(name)
        .and_then(|current| same_file(file, &current))
        .unwrap_or(false)
    {
        dir.remove_temp(name);
    }
}

pub(super) enum WriteError {
    Changed,
    Read(io::Error),
    Write(io::Error),
}

impl From<io::Error> for WriteError {
    fn from(error: io::Error) -> Self {
        Self::Write(error)
    }
}

impl std::fmt::Display for WriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Changed => f.write_str("state.json changed since load"),
            Self::Read(error) | Self::Write(error) => error.fmt(f),
        }
    }
}

impl Snapshot {
    fn matches(&self, mut file: File) -> io::Result<bool> {
        check_open_file(&file)?;
        if !same_file(&self.file, &file)? {
            return Ok(false);
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        Ok(bytes == self.bytes)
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
