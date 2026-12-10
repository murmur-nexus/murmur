//! A secret kept in a file only its owner may use: [`open`] refuses anything else, and
//! [`create`] writes one whole without ever replacing a file.

use std::fs::File;
use std::io::Write as _;
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::path::Path;

/// The permission bits [`create`] leaves on its file.
pub(crate) const MODE: u32 = 0o600;

/// Why [`open`] will not read what is at a path.
#[derive(Debug)]
pub(crate) enum Unusable {
    SymbolicLink,
    NotRegular,
    ForeignOwner {
        owner: u32,
        euid: u32,
    },
    /// The permission bits give group or others access.
    OpenMode(u32),
    Io(std::io::Error),
}

/// The file at `path`, opened for reading; `None` when nothing is there. It must be a regular
/// file owned by this process's effective user, with no group or other permission bit.
pub(crate) fn open(path: &Path) -> Result<Option<File>, Unusable> {
    // `O_NONBLOCK`: opening a FIFO nobody writes to would otherwise never return.
    let file = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) if error.raw_os_error() == Some(libc::ELOOP) => {
            return Err(Unusable::SymbolicLink)
        }
        Err(error) => return Err(Unusable::Io(error)),
    };
    let metadata = file.metadata().map_err(Unusable::Io)?;
    if !metadata.is_file() {
        return Err(Unusable::NotRegular);
    }
    let euid = crate::murmur_home::current_euid();
    if metadata.uid() != euid {
        return Err(Unusable::ForeignOwner {
            owner: metadata.uid(),
            euid,
        });
    }
    let mode = metadata.mode() & 0o7777;
    if mode & 0o077 != 0 {
        return Err(Unusable::OpenMode(mode));
    }
    Ok(Some(file))
}

/// Creates `path` at mode [`MODE`] holding `bytes`, whole or not at all: they are written and
/// synced under a temporary name beside it, which is then linked into place. `Ok(false)` when
/// something is already at `path`, which is left as it is, so of two racing creators one wins.
/// The parent directory is not created.
pub(crate) fn create(path: &Path, bytes: &[u8]) -> std::io::Result<bool> {
    let name = path
        .file_name()
        .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    let mut nonce = [0u8; 8];
    // The pid already separates processes; a refused draw only loses the second separator.
    let _ = getrandom::fill(&mut nonce);
    let temp = path.with_file_name(format!(
        ".{}.{}.{:016x}",
        name.to_string_lossy(),
        std::process::id(),
        u64::from_ne_bytes(nonce)
    ));
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(MODE)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&temp)
        .and_then(|mut file| {
            // The umask may have narrowed the mode asked for at creation.
            file.set_permissions(std::fs::Permissions::from_mode(MODE))?;
            file.write_all(bytes)?;
            file.sync_all()
        });
    if let Err(error) = written {
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    let linked = std::fs::hard_link(&temp, path);
    let _ = std::fs::remove_file(&temp);
    match linked {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(error),
    }
}
