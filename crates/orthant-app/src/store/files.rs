//! Keep an open handle to the validated parent, even across a lazy first save.
use super::{check_file, confirmed_missing, folded, invalid, is_link};
use crate::platform::storage::{Directory, same_file};
use orthant_core::log::Sink;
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
    MoveOut,
    SwapBack,
    NameDisplaced,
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
    #[cfg(test)]
    pub(super) failures: Vec<Step>,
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
                        #[cfg(test)]
                        failures: Vec::new(),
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
        if self.failures.contains(&step) {
            return Err(io::Error::other("injected"));
        }
        Ok(())
    }

    fn claim_backup<T>(
        &self,
        reserved: &[PathBuf],
        mut claim: impl FnMut(&OsStr) -> io::Result<T>,
    ) -> io::Result<(String, T)> {
        let mut n = 1;
        loop {
            let name = if n == 1 {
                "state.old.json".into()
            } else {
                format!("state.old-{n}.json")
            };
            if reserved.contains(&folded(&self.path.with_file_name(&name))?) {
                n += 1;
                continue;
            }
            match claim(OsStr::new(&name)) {
                Ok(file) => return Ok((name, file)),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => n += 1,
                Err(e) => return Err(e),
            }
        }
    }

    pub(super) fn keep(
        &mut self,
        bytes: Vec<u8>,
        sequence: u64,
        reserved: &[PathBuf],
        sink: &mut dyn Sink,
    ) -> Result<Snapshot, WriteError> {
        let Some(old) = self.read_state().map_err(WriteError::Read)? else {
            return self.atomic_write(bytes, None, sequence);
        };
        let dir = self.directory().map_err(WriteError::Read)?;
        #[cfg(test)]
        self.inject(Step::Create)?;
        let (name, mut writer) = self.claim_backup(reserved, |leaf| dir.create_temp(leaf))?;
        let leaf = OsStr::new(&name);
        let copy = (|| -> io::Result<File> {
            #[cfg(test)]
            self.inject(Step::Write)?;
            writer.write_all(&old.bytes)?;
            #[cfg(test)]
            self.inject(Step::Sync)?;
            writer.sync_all()?;
            #[cfg(test)]
            self.inject(Step::Read)?;
            let check = dir.read(leaf)?;
            #[cfg(test)]
            self.inject(Step::Compare)?;
            verify_copy(&check, &writer, &old.bytes)?;
            Ok(check)
        })()
        .inspect_err(|_| remove_ours(&dir, leaf, &writer))?;
        drop(writer);

        let temp = temp_name(sequence);
        let staged = OsStr::new(&temp);
        let candidate = self
            .stage(&dir, bytes, Some(&old), &temp)
            .inspect_err(|_| remove_ours(&dir, leaf, &copy))?;
        let exchange = self.exchange(&dir, &temp).map_err(|error| {
            remove_ours(&dir, staged, &candidate.file);
            remove_ours(&dir, leaf, &copy);
            self.check_destination(Some(&old))
                .err()
                .unwrap_or(WriteError::Write(error))
        })?;

        let displaced = if let Some(stuck) = exchange {
            // Windows may have moved the old file without installing ours.
            if !stuck.installed() {
                remove_ours(&dir, staged, &candidate.file);
            }
            stuck
        } else {
            // There is no conditional rename. Inspect what was actually
            // displaced before discarding it, even on a byte-for-byte swap.
            let check_displaced = |expected: &Snapshot| match dir
                .read(staged)
                .and_then(|file| expected.matches(file))
            {
                Ok(true) => Ok(()),
                Ok(false) => Err(WriteError::Changed),
                Err(error) => Err(WriteError::Read(error)),
            };
            let checked = check_displaced(&old).and_then(|()| {
                verify_copy(&dir.read(leaf)?, &copy, &old.bytes).map_err(WriteError::Write)
            });
            let Err(error) = checked else {
                remove_ours(&dir, staged, &old.file);
                log_kept(sink, name);
                return Ok(candidate);
            };

            let undo = (|| {
                #[cfg(test)]
                self.inject(Step::SwapBack)?;
                self.check_destination(Some(&candidate))?;
                self.exchange(&dir, &temp).map_err(WriteError::Write)
            })();
            match undo {
                Ok(None) if check_displaced(&candidate).is_ok() => {
                    remove_ours(&dir, staged, &candidate.file);
                    remove_ours(&dir, leaf, &copy);
                    return Err(error);
                }
                Ok(Some(stuck)) => {
                    // A second interrupted replacement can leave both files out of place.
                    if !stuck.installed() {
                        self.preserve(&dir, &temp, Displaced::Temp, reserved, sink);
                    }
                    stuck
                }
                Ok(None) | Err(_) => Displaced::Temp,
            }
        };

        // The original could not be put back. Keep both versions and
        // report the outcome the next save will actually see.
        log_kept(sink, name);
        self.preserve(&dir, &temp, displaced, reserved, sink);
        self.check_destination(Some(&candidate))?;
        Ok(candidate)
    }

    // A failed exchange leaves both names intact. A stranded file needs
    // recovery even when state.json already contains the new settings.
    fn exchange(&self, dir: &Directory, temp: &str) -> io::Result<Option<Displaced>> {
        #[cfg(windows)]
        {
            let scratch = scratch_name(temp);
            let stuck = dir.exchange(
                OsStr::new(temp),
                OsStr::new(&scratch),
                #[cfg(test)]
                || self.inject(Step::MoveOut),
            )?;
            Ok(stuck.map(Displaced::Scratch))
        }
        #[cfg(target_os = "macos")]
        {
            dir.exchange(OsStr::new(temp))?;
            #[cfg(test)]
            if self.inject(Step::MoveOut).is_err() {
                return Ok(Some(Displaced::Temp));
            }
            Ok(None)
        }
    }

    fn preserve(
        &self,
        dir: &Directory,
        temp: &str,
        displaced: Displaced,
        reserved: &[PathBuf],
        sink: &mut dyn Sink,
    ) {
        let result = self.claim_backup(reserved, |to| {
            #[cfg(test)]
            self.inject(Step::NameDisplaced)?;
            match &displaced {
                Displaced::Temp => dir.move_new(OsStr::new(temp), to),
                #[cfg(windows)]
                Displaced::Scratch(stuck) => stuck.move_new(dir, to),
            }
        });
        let name = match result {
            Ok((name, ())) => name,
            Err(_) => match &displaced {
                Displaced::Temp => temp.to_owned(),
                #[cfg(windows)]
                Displaced::Scratch(stuck) => stuck.previous.display().to_string(),
            },
        };
        #[cfg(windows)]
        if let Displaced::Scratch(stuck) = displaced {
            stuck.finish();
        }
        log_kept(sink, name);
    }

    pub(super) fn atomic_write(
        &mut self,
        bytes: Vec<u8>,
        previous: Option<&Snapshot>,
        sequence: u64,
    ) -> Result<Snapshot, WriteError> {
        let dir = self.ensure_parent()?;
        self.check_destination(previous)?;
        let name = temp_name(sequence);
        let candidate = self.stage(&dir, bytes, previous, &name)?;
        let temp = OsStr::new(&name);
        if let Err(error) = dir.commit(temp, previous.is_some()) {
            remove_ours(&dir, temp, &candidate.file);
            self.check_destination(previous)?;
            return Err(error.into());
        }
        Ok(candidate)
    }

    fn stage(
        &self,
        dir: &Directory,
        bytes: Vec<u8>,
        previous: Option<&Snapshot>,
        name: &str,
    ) -> Result<Snapshot, WriteError> {
        let temp = OsStr::new(name);
        let mut file = dir.create_temp(temp)?;
        let stage = (|| -> Result<Snapshot, WriteError> {
            file.write_all(&bytes)?;
            file.flush()?;
            file.sync_all()?;
            let candidate = dir.read(temp)?;
            check_open_file(&candidate)?;
            if !same_file(&file, &candidate)? {
                return Err(invalid("temporary state file changed").into());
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
        // Closing the writer can trigger another open on Windows.
        drop(file);
        let checked: Result<(), WriteError> = (|| {
            #[cfg(test)]
            self.inject(Step::Check)?;
            self.check_destination(previous)?;
            #[cfg(test)]
            self.inject(Step::Replace)?;
            Ok(())
        })();
        checked.inspect_err(|_| remove_ours(dir, temp, &candidate.file))?;
        Ok(candidate)
    }
}

enum Displaced {
    Temp,
    #[cfg(windows)]
    Scratch(crate::platform::storage::Stranded),
}

impl Displaced {
    fn installed(&self) -> bool {
        match self {
            Self::Temp => true,
            #[cfg(windows)]
            Self::Scratch(stuck) => stuck.installed,
        }
    }
}

fn log_kept(sink: &mut dyn Sink, name: String) {
    sink.line("store: kept", &[("file", name)]);
}

fn temp_name(sequence: u64) -> String {
    format!("state.json.tmp.{}.{sequence}", std::process::id())
}

#[cfg(any(windows, test))]
pub(super) fn scratch_name(temp: &str) -> String {
    format!("{temp}.swap")
}

fn verify_copy(mut file: &File, copy: &File, expected: &[u8]) -> io::Result<()> {
    check_open_file(file)?;
    let mut contents = Vec::new();
    file.read_to_end(&mut contents)?;
    if !same_file(file, copy)? || contents != expected {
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
