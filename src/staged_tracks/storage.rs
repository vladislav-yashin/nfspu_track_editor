//! Single-component operations. Pin every ancestor against rename on Windows;
//! on Unix use directory descriptors and O_NOFOLLOW.
use super::plain;
use anyhow::{Result, ensure};
#[cfg(unix)]
use rustix::fs::{Mode, OFlags, openat};
#[cfg(windows)]
use std::fs;
#[cfg(windows)]
use std::os::windows::{
    fs::{MetadataExt, OpenOptionsExt},
    io::AsRawHandle,
};
use std::{
    fs::File,
    io,
    path::{Component, Path},
};
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::*;

pub(super) struct Dir {
    handle: File,
    #[cfg(windows)]
    path: std::path::PathBuf,
    #[cfg(windows)]
    _parents: Vec<File>,
}

pub(super) fn identity(file: &File) -> Result<String> {
    let meta = file.metadata()?;
    #[cfg(windows)]
    {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the live file handle and output buffer span this call.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error().into());
        }
        ensure!(
            meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
                && (meta.is_dir() || info.nNumberOfLinks == 1),
            "Links and reparse points are forbidden"
        );
        Ok(format!(
            "{}-{}-{}-{}",
            info.dwVolumeSerialNumber,
            info.nFileIndexHigh,
            info.nFileIndexLow,
            meta.creation_time()
        ))
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            meta.is_dir() || meta.nlink() == 1,
            "Hard links are forbidden"
        );
        Ok(format!("{}-{}", meta.dev(), meta.ino()))
    }
}

#[cfg(windows)]
fn open_dir(path: &Path) -> Result<File> {
    let file = File::options()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    identity(&file)?;
    ensure!(file.metadata()?.is_dir(), "Expected a directory");
    Ok(file)
}

impl Dir {
    pub fn ensure_dir(&self, name: &str) -> Result<Self> {
        if self.names()?.iter().any(|entry| entry == name) {
            self.child(name)
        } else {
            self.create_dir(name)
        }
    }

    /// Check the identity again at the actual rename/unlink boundary.
    fn checked(&self, name: &str, id: &str, directory: bool) -> Result<File> {
        plain(name)?;
        #[cfg(windows)]
        let file = File::options()
            .access_mode(DELETE | FILE_READ_ATTRIBUTES | if directory { 0 } else { FILE_READ_DATA })
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(self.path.join(name))?;
        #[cfg(unix)]
        let file = if directory {
            self.child(name)?.handle
        } else {
            self.file(name, false)?
        };
        ensure!(
            file.metadata()?.is_dir() == directory && identity(&file)? == id,
            "Replaced entry {name}"
        );
        Ok(file)
    }

    pub fn move_to(
        &self,
        name: &str,
        to: &Dir,
        dest: &str,
        id: &str,
        directory: bool,
    ) -> Result<()> {
        plain(dest)?;
        let _file = self.checked(name, id, directory)?;
        #[cfg(windows)]
        {
            use std::{
                mem::{offset_of, size_of},
                os::windows::ffi::OsStrExt,
            };
            let path: Vec<u16> = to.path.join(dest).as_os_str().encode_wide().collect();
            let bytes = path.len() * 2;
            let size = size_of::<FILE_RENAME_INFO>() + bytes;
            let mut buffer = vec![0u64; size.div_ceil(8)];
            let info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFO>();
            // SAFETY: aligned, zeroed FILE_RENAME_INFO followed by space for the
            // entire UTF-16 path. ReplaceIfExists stays false, handle stays live.
            let ok = unsafe {
                (*info).FileNameLength = bytes as u32;
                std::ptr::copy_nonoverlapping(
                    path.as_ptr(),
                    info.cast::<u8>()
                        .add(offset_of!(FILE_RENAME_INFO, FileName))
                        .cast(),
                    path.len(),
                );
                SetFileInformationByHandle(
                    _file.as_raw_handle(),
                    FileRenameInfo,
                    info.cast(),
                    size as u32,
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error().into());
            }
        }
        #[cfg(unix)]
        {
            rustix::fs::renameat_with(
                &self.handle,
                name,
                &to.handle,
                dest,
                rustix::fs::RenameFlags::NOREPLACE,
            )?;
            self.handle.sync_all()?;
            to.handle.sync_all()?;
        }
        Ok(())
    }

    pub fn remove(&self, name: &str, id: &str, directory: bool) -> Result<()> {
        let file = self.checked(name, id, directory)?;
        self.unlink(name, file, directory)
    }

    pub fn remove_owned(&self, name: &str, owned: &super::OwnedFile) -> Result<()> {
        let mut file = self.checked(name, &owned.identity, false)?;
        owned.verify_bytes(&mut file, name)?;
        self.unlink(name, file, false)
    }

    fn unlink(&self, _name: &str, _file: File, _directory: bool) -> Result<()> {
        #[cfg(windows)]
        {
            let info = FILE_DISPOSITION_INFO { DeleteFile: true };
            // SAFETY: mark only the checked handle for deletion on close.
            if unsafe {
                SetFileInformationByHandle(
                    _file.as_raw_handle(),
                    FileDispositionInfo,
                    std::ptr::from_ref(&info).cast(),
                    std::mem::size_of_val(&info) as u32,
                )
            } == 0
            {
                return Err(io::Error::last_os_error().into());
            }
        }
        #[cfg(unix)]
        {
            use rustix::fs::AtFlags;
            let current = rustix::fs::statat(&self.handle, _name, AtFlags::SYMLINK_NOFOLLOW)?;
            let checked = rustix::fs::fstat(&_file)?;
            ensure!(
                current.st_dev == checked.st_dev && current.st_ino == checked.st_ino,
                "Replaced entry {_name}"
            );
            rustix::fs::unlinkat(
                &self.handle,
                _name,
                if _directory {
                    AtFlags::REMOVEDIR
                } else {
                    AtFlags::empty()
                },
            )?;
            self.handle.sync_all()?;
        }
        Ok(())
    }

    pub fn open(path: &Path) -> Result<Self> {
        ensure!(
            path.is_absolute()
                && path.parent().is_some()
                && !path.components().any(|c| matches!(c, Component::ParentDir)),
            "Use an absolute directory path without traversal"
        );
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            let mut parents = Vec::new();
            for ancestor in path
                .ancestors()
                .skip(1)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
            {
                parents.push(open_dir(ancestor)?);
            }
            ensure!(
                !path.as_os_str().encode_wide().any(|c| c == 0),
                "Invalid root"
            );
            let handle = open_dir(path)?;
            Ok(Self {
                handle,
                path: path.canonicalize()?,
                _parents: parents,
            })
        }
        #[cfg(unix)]
        {
            let mut dir = Self {
                handle: File::open("/")?,
            };
            for component in path.components() {
                if let Component::Normal(name) = component {
                    dir = Self {
                        handle: openat(
                            &dir.handle,
                            name,
                            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                            Mode::empty(),
                        )?
                        .into(),
                    };
                }
            }
            Ok(dir)
        }
    }

    pub fn id(&self) -> Result<String> {
        identity(&self.handle)
    }

    pub fn child(&self, name: &str) -> Result<Self> {
        plain(name)?;
        #[cfg(windows)]
        {
            let path = self.path.join(name);
            Ok(Self {
                handle: open_dir(&path)?,
                path,
                _parents: Vec::new(),
            })
        }
        #[cfg(unix)]
        {
            Ok(Self {
                handle: openat(
                    &self.handle,
                    name,
                    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                    Mode::empty(),
                )?
                .into(),
            })
        }
    }

    pub fn create_dir(&self, name: &str) -> Result<Self> {
        plain(name)?;
        #[cfg(windows)]
        fs::create_dir(self.path.join(name))?;
        #[cfg(unix)]
        rustix::fs::mkdirat(&self.handle, name, Mode::RWXU)?;
        self.child(name)
    }

    pub fn file(&self, name: &str, create: bool) -> Result<File> {
        plain(name)?;
        #[cfg(windows)]
        let file = File::options()
            .read(true)
            .write(create)
            .create_new(create)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(self.path.join(name))?;
        #[cfg(unix)]
        let file: File = openat(
            &self.handle,
            name,
            OFlags::NOFOLLOW
                | OFlags::NONBLOCK
                | OFlags::CLOEXEC
                | if create {
                    OFlags::CREATE | OFlags::EXCL | OFlags::RDWR
                } else {
                    OFlags::RDONLY
                },
            Mode::RUSR | Mode::WUSR,
        )?
        .into();
        ensure!(file.metadata()?.is_file(), "Expected a regular file");
        identity(&file)?;
        Ok(file)
    }

    pub fn names(&self) -> Result<Vec<String>> {
        #[cfg(windows)]
        let entries = fs::read_dir(&self.path)?.map(|e| Ok(e?.file_name()));
        #[cfg(unix)]
        let entries = rustix::fs::Dir::read_from(&self.handle)?.map(|e| {
            use std::os::unix::ffi::OsStrExt;
            Ok(std::ffi::OsStr::from_bytes(e?.file_name().to_bytes()).to_owned())
        });
        let mut result = Vec::new();
        for entry in entries {
            let name: io::Result<std::ffi::OsString> = entry;
            let name = name?
                .into_string()
                .map_err(|_| anyhow::anyhow!("Invalid directory entry"))?;
            if !matches!(name.as_str(), "." | "..") {
                ensure!(result.len() < 8192, "Directory entry limit exceeded");
                result.push(name);
            }
        }
        Ok(result)
    }
}
