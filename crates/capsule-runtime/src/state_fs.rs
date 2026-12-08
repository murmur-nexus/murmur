//! Owner-only modes for the files and folders a guest creates under a state store.
//!
//! A guest writes into `~/.murmur/state/<store>/` through its [`STATE_PREOPEN_NAME`] preopen, and
//! `wasmtime-wasi`'s `wasi:filesystem` host creates entries with no mode, so the process umask
//! decides. [`add_wasi_to_linker`] links WASI and then redefines two functions of
//! [`FILESYSTEM_TYPES`] so a creation under a store lands owner-only, inside the same host call
//! and before the guest holds the descriptor:
//!
//! | Function | Under a store | Elsewhere |
//! |---|---|---|
//! | `[method]descriptor.open-at` with `create` | a file it created is `fchmod`-ed to [`PRIVATE_FILE_MODE`] | unchanged |
//! | `[method]descriptor.create-directory-at` | the new folder is `fchmod`-ed to [`MURMUR_HOME_DIR_MODE`] | unchanged |
//!
//! An entry that already existed keeps its mode, and every other function, and every call outside
//! a store, is `wasmtime-wasi`'s own.
//!
//! # Under a store
//!
//! [`register_store`] records the `(st_dev, st_ino)` of every store directory a WASI context
//! preopens, in this process: the supervisor for an in-process guest, the guest worker for a
//! worker's. A creation is under a store when walking up from the directory that will hold the new
//! entry, through `..`, reaches a registered identity before reaching a directory that is its own
//! parent. The holding directory is the descriptor the guest passed when the path has one
//! component, and the path's parent resolved beneath that descriptor otherwise, so a work-folder
//! or `murmur-host…` descriptor counts only when the path leads into a store. The walk opens each
//! step by descriptor and never reads `/proc` or `HOME`.
//!
//! # Newly created
//!
//! `open-at` with `exclusive` always creates. Without it, the call is first made with `exclusive`
//! added: success means this call created the file; any failure (the file exists, or anything
//! else) falls back to the guest's own call, whose result is returned untouched.
//!
//! An entry renamed or hard-linked into a store keeps the mode it was created with, as does a file
//! created through a symbolic link that `open-at` follows.

use std::collections::HashSet;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::Path;
use std::sync::{OnceLock, RwLock};

use rustix::fs::{Mode, OFlags};
use wasmtime::component::{Linker, Resource};
use wasmtime::StoreContextMut;
use wasmtime_wasi::filesystem::{Descriptor, WasiFilesystemCtxView, WasiFilesystemView};
use wasmtime_wasi::p2::bindings::filesystem::types::{
    DescriptorFlags, ErrorCode, HostDescriptor, OpenFlags, PathFlags,
};
use wasmtime_wasi::p2::FsResult;
use wasmtime_wasi::WasiView;

use crate::murmur_home::{MURMUR_HOME_DIR_MODE, PRIVATE_FILE_MODE};
#[cfg(doc)]
use crate::state_store::STATE_PREOPEN_NAME;
use crate::workdir_fs::fd_identity;

/// The `wasi:filesystem` interface `wasmtime_wasi::p2::add_to_linker_async` defines. A guest
/// importing any `0.2.x` resolves to it by semver, so the redefinitions reach every such guest.
pub(crate) const FILESYSTEM_TYPES: &str = "wasi:filesystem/types@0.2.12";

/// Flags for each step of the walk up: a handle that names the directory and reads nothing, so
/// Landlock does not mediate it.
#[cfg(any(target_os = "linux", target_os = "android"))]
const WALK_FLAGS: OFlags = OFlags::PATH.union(OFlags::DIRECTORY).union(OFlags::CLOEXEC);
#[cfg(not(any(target_os = "linux", target_os = "android")))]
const WALK_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC);

/// More `..` steps than any real directory depth; a walk this long ends as "not under a store".
const MAX_WALK_DEPTH: usize = 4096;

/// Identities of the store directories this process has preopened. Never pruned: a session adds
/// one entry per store, and a stale entry can only narrow a later creation.
fn stores() -> &'static RwLock<HashSet<(u64, u64)>> {
    static STORES: OnceLock<RwLock<HashSet<(u64, u64)>>> = OnceLock::new();
    STORES.get_or_init(|| RwLock::new(HashSet::new()))
}

/// Record the store directory at `host_path`, so creations beneath it in this process are
/// owner-only. Called for every store preopen a WASI context is built with.
pub(crate) fn register_store(host_path: &Path) -> std::io::Result<()> {
    let fd = rustix::fs::open(host_path, WALK_FLAGS, Mode::empty())?;
    let identity = fd_identity(&fd)?;
    stores()
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(identity);
    Ok(())
}

/// Link WASI preview 2 into `linker`, with the store-creation functions of [`FILESYSTEM_TYPES`]
/// redefined as this module describes. Every guest linker calls this in place of
/// `wasmtime_wasi::p2::add_to_linker_async`.
pub(crate) fn add_wasi_to_linker<T: WasiView + 'static>(
    linker: &mut Linker<T>,
) -> wasmtime::Result<()> {
    wasmtime_wasi::p2::add_to_linker_async(linker)?;
    linker.allow_shadowing(true);
    let redefined = redefine_creates(linker);
    linker.allow_shadowing(false);
    redefined
}

type OpenAtParams = (
    Resource<Descriptor>,
    PathFlags,
    String,
    OpenFlags,
    DescriptorFlags,
);

fn redefine_creates<T: WasiView + 'static>(linker: &mut Linker<T>) -> wasmtime::Result<()> {
    let mut types = linker.instance(FILESYSTEM_TYPES)?;
    types.func_wrap_async(
        "[method]descriptor.open-at",
        |mut store: StoreContextMut<'_, T>, (fd, path_flags, path, oflags, flags): OpenAtParams| {
            Box::new(async move {
                let mut view = store.data_mut().filesystem();
                let result = open_at(&mut view, fd, path_flags, path, oflags, flags).await;
                Ok((into_wit(result)?,))
            })
        },
    )?;
    types.func_wrap_async(
        "[method]descriptor.create-directory-at",
        |mut store: StoreContextMut<'_, T>, (fd, path): (Resource<Descriptor>, String)| {
            Box::new(async move {
                let mut view = store.data_mut().filesystem();
                let result = create_directory_at(&mut view, fd, path).await;
                Ok((into_wit(result)?,))
            })
        },
    )?;
    Ok(())
}

/// A filesystem result as the generated binding hands it to the guest: an [`ErrorCode`] is the
/// call's error, anything else traps.
fn into_wit<V>(result: FsResult<V>) -> wasmtime::Result<Result<V, ErrorCode>> {
    match result {
        Ok(value) => Ok(Ok(value)),
        Err(err) => Ok(Err(err.downcast()?)),
    }
}

async fn open_at(
    view: &mut WasiFilesystemCtxView<'_>,
    fd: Resource<Descriptor>,
    path_flags: PathFlags,
    path: String,
    oflags: OpenFlags,
    flags: DescriptorFlags,
) -> FsResult<Resource<Descriptor>> {
    if !oflags.contains(OpenFlags::CREATE) || !creates_under_store(view, &fd, &path) {
        return HostDescriptor::open_at(view, fd, path_flags, path, oflags, flags).await;
    }
    if oflags.contains(OpenFlags::EXCLUSIVE) {
        let created = HostDescriptor::open_at(view, fd, path_flags, path, oflags, flags).await?;
        return narrow_created_file(view, created);
    }
    let parent = Resource::new_borrow(fd.rep());
    let exclusive = oflags | OpenFlags::EXCLUSIVE;
    match HostDescriptor::open_at(view, parent, path_flags, path.clone(), exclusive, flags).await {
        Ok(created) => narrow_created_file(view, created),
        Err(_) => HostDescriptor::open_at(view, fd, path_flags, path, oflags, flags).await,
    }
}

/// Set [`PRIVATE_FILE_MODE`] on the file `open-at` just created. On failure the descriptor is
/// closed and the error is the call's, so the guest never holds a file it created there at a
/// wider mode. The file itself stays where it was created.
fn narrow_created_file(
    view: &mut WasiFilesystemCtxView<'_>,
    created: Resource<Descriptor>,
) -> FsResult<Resource<Descriptor>> {
    let file = match view.table.get(&created)? {
        Descriptor::File(file) => file.file.clone(),
        Descriptor::Dir(dir) => dir.dir.clone(),
    };
    match rustix::fs::fchmod(&*file, Mode::from_raw_mode(PRIVATE_FILE_MODE)) {
        Ok(()) => Ok(created),
        Err(errno) => {
            view.table.delete(created)?;
            Err(ErrorCode::from(&std::io::Error::from(errno)).into())
        }
    }
}

async fn create_directory_at(
    view: &mut WasiFilesystemCtxView<'_>,
    fd: Resource<Descriptor>,
    path: String,
) -> FsResult<()> {
    let Some(holder) = store_holder(view, &fd, &path) else {
        return HostDescriptor::create_directory_at(view, fd, path).await;
    };
    HostDescriptor::create_directory_at(view, fd, path.clone()).await?;
    let name = trim_trailing(&path).rsplit('/').next().unwrap_or_default();
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    rustix::fs::openat(&holder, name, flags, Mode::empty())
        .and_then(|created| rustix::fs::fchmod(&created, Mode::from_raw_mode(MURMUR_HOME_DIR_MODE)))
        .map_err(|errno| ErrorCode::from(&std::io::Error::from(errno)).into())
}

/// Whether an entry created at `path` beneath the directory descriptor `fd` lands under a
/// registered store.
fn creates_under_store(
    view: &mut WasiFilesystemCtxView<'_>,
    fd: &Resource<Descriptor>,
    path: &str,
) -> bool {
    store_holder(view, fd, path).is_some()
}

/// The directory that will hold an entry created at `path` beneath the directory descriptor
/// `fd`, when that directory is under a registered store. `None` when no store is registered,
/// when `fd` is not a directory, when the holding directory cannot be opened (the creation then
/// fails on its own), or when it is not under a store.
///
/// A multi-component path's parent is resolved beneath `fd` the way `wasmtime-wasi` resolves it,
/// so it never leaves the descriptor's directory.
fn store_holder(
    view: &mut WasiFilesystemCtxView<'_>,
    fd: &Resource<Descriptor>,
    path: &str,
) -> Option<OwnedFd> {
    let stores = stores()
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if stores.is_empty() {
        return None;
    }
    let Ok(Descriptor::Dir(dir)) = view.table.get(fd) else {
        return None;
    };
    let holder = match parent_of(path) {
        None => dir.dir.as_fd().try_clone_to_owned().ok()?,
        Some(parent) => {
            OwnedFd::from(cap_primitives::fs::open_dir(&dir.dir, Path::new(parent)).ok()?)
        }
    };
    under_store(holder.as_fd(), &stores).then_some(holder)
}

/// `path` without its trailing `/`s.
fn trim_trailing(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        path
    } else {
        trimmed
    }
}

/// The directory part of a relative `path`, or `None` when the entry sits directly in the
/// descriptor's directory.
fn parent_of(path: &str) -> Option<&str> {
    match trim_trailing(path).rsplit_once('/') {
        Some((parent, _)) if !parent.is_empty() => Some(parent),
        _ => None,
    }
}

/// Whether `dir` is, or lies beneath, a directory whose identity is in `stores`.
fn under_store(dir: BorrowedFd<'_>, stores: &HashSet<(u64, u64)>) -> bool {
    let Ok(mut identity) = fd_identity(dir) else {
        return false;
    };
    let mut current: Option<OwnedFd> = None;
    for _ in 0..MAX_WALK_DEPTH {
        if stores.contains(&identity) {
            return true;
        }
        let from = current.as_ref().map_or(dir, |fd| fd.as_fd());
        let Ok(up) = rustix::fs::openat(from, "..", WALK_FLAGS, Mode::empty()) else {
            return false;
        };
        let Ok(up_identity) = fd_identity(&up) else {
            return false;
        };
        if up_identity == identity {
            return false;
        }
        identity = up_identity;
        current = Some(up);
    }
    false
}
