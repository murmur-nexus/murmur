//! The `cl100k_base` token table every `mur` process on a host maps instead of building.
//!
//! [`tiktoken_rs::cl100k_base`] decodes 100,256 base64 ranks into a hash map each time a process
//! builds it, tens of milliseconds of CPU, and every capsule is a process of its own. This module
//! serializes the same ranks once into `~/.murmur/token_tables/cl100k-<digest16>.bin`
//! ([`shared_table_path`]), and [`MappedTable`] maps that file read-only and counts with it.
//! tiktoken-rs stays the source of truth: the file is derived from a [`tiktoken_rs::CoreBPE`]
//! ([`table_bytes_from`]), and a file is trusted only when its sha256 equals
//! [`CL100K_TABLE_SHA256`], the digest of the bytes this build of tiktoken-rs produces.
//!
//! # File layout
//!
//! Every integer is a little-endian `u32`.
//!
//! | Offset | Field |
//! |---|---|
//! | 0 | `magic`, the 8 bytes `MURCL100` |
//! | 8 | `format_version`, [`FORMAT_VERSION`] |
//! | 12 | `entry_count`, the number of ranks; ranks are exactly `0..entry_count` |
//! | 16 | `bucket_count`, a power of two with `entry_count <= 0.8 * bucket_count` |
//! | 20 | `bytes_len`, the length of the `bytes` section |
//! | 24 | reserved, 8 bytes of zero |
//! | 32 | `offsets[entry_count + 1]`: rank `r`'s bytes are `bytes[offsets[r]..offsets[r + 1]]` |
//! | … | `buckets[bucket_count]`: `0` for an empty bucket, else `rank + 1` |
//! | … | `bytes`: every rank's bytes, in rank order |
//!
//! A rank is found by its bytes through `buckets`, an open-addressing table probed linearly from
//! the bucket [`fnv1a`] of the bytes selects.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// Lowercase hex of the sha256 of the whole table file [`table_bytes_from`] writes for
/// `tiktoken_rs::cl100k_base()`. A tiktoken-rs upgrade that changes a rank changes this digest,
/// which `the_table_digest_is_pinned` catches; run `print_table_digest` and pin the new value.
pub const CL100K_TABLE_SHA256: &str =
    "5935da441251caa2dfca57e52067197c32c71bba3360193ea40a644a0799ad40";

/// `~/.murmur/token_tables`.
pub const TOKEN_TABLES_DIR: &str = "token_tables";

/// The ranks `cl100k_base` has besides its five special tokens.
pub(crate) const CL100K_RANKS: u32 = 100_256;

/// The first eight bytes of a table file.
const MAGIC: &[u8; 8] = b"MURCL100";

/// The layout described in this module's documentation.
const FORMAT_VERSION: u32 = 1;

const HEADER_LEN: usize = 32;

/// `cl100k_base`'s split pattern, verbatim from tiktoken-rs's `openai_public.rs`.
const CL100K_PATTERN: &str = "(?i:'s|'t|'re|'ve|'m|'ll|'d)|[^\\r\\n\\p{L}\\p{N}]?\\p{L}+|\\p{N}{1,3}| ?[^\\s\\p{L}\\p{N}]+[\\r\\n]*|\\s*[\\r\\n]+|\\s+(?!\\S)|\\s+";

/// `cl100k_base`'s special tokens. A count needs only their text: each counts as one token.
const CL100K_SPECIALS: [&str; 5] = [
    tiktoken_rs::ENDOFTEXT,
    tiktoken_rs::FIM_PREFIX,
    tiktoken_rs::FIM_MIDDLE,
    tiktoken_rs::FIM_SUFFIX,
    tiktoken_rs::ENDOFPROMPT,
];

/// `<murmur_home>/token_tables/cl100k-<first 16 hex digits of CL100K_TABLE_SHA256>.bin`.
///
/// The digest in the name keeps a `mur` built against a different tiktoken-rs from reading, and
/// rewriting, another build's file: each looks for its own.
pub fn shared_table_path(murmur_home: &Path) -> PathBuf {
    murmur_home
        .join(TOKEN_TABLES_DIR)
        .join(format!("cl100k-{}.bin", &CL100K_TABLE_SHA256[..16]))
}

/// The shared table path a launch in this process reads, or `None` when `HOME` names no
/// absolute path.
///
/// In this crate's unit tests, `None` outside a `run_with_home` child, so no test reads or writes
/// the developer's own `~/.murmur`.
pub(crate) fn launch_table_path() -> Option<PathBuf> {
    #[cfg(test)]
    if !crate::murmur_home::in_scratch_home() {
        return None;
    }
    crate::state_store::murmur_home_dir()
        .ok()
        .map(|murmur_home| shared_table_path(&murmur_home))
}

/// Whether a regular file is at `path`, not through a symlink. Reads nothing: [`MappedTable::open`]
/// is what verifies it.
pub(crate) fn table_file_present(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file())
}

/// 64-bit FNV-1a of `bytes`, the bucket hash of the table file.
fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// The smallest power of two `bucket_count` with `entry_count <= 0.8 * bucket_count`.
fn bucket_count_for(entry_count: u32) -> u32 {
    let mut buckets: u64 = 1;
    while u64::from(entry_count) * 5 > buckets * 4 {
        buckets <<= 1;
    }
    u32::try_from(buckets).expect("a cl100k bucket count fits in u32")
}

/// The table file for `bpe`'s ranks `0..CL100K_RANKS`, byte for byte the same on every call.
///
/// Each rank's bytes come from [`tiktoken_rs::CoreBPE::_decode_native`], which panics on a rank
/// the encoder does not hold, so a gap in the ranks fails here. Panics too when two ranks share
/// bytes, which would make the lookup return the wrong rank: neither can happen for
/// `cl100k_base`, and `the_table_digest_is_pinned` would fail first.
pub(crate) fn table_bytes_from(bpe: &tiktoken_rs::CoreBPE) -> Vec<u8> {
    let entry_count = CL100K_RANKS;
    let bucket_count = bucket_count_for(entry_count);
    let mask = bucket_count as usize - 1;

    let mut offsets: Vec<u32> = Vec::with_capacity(entry_count as usize + 1);
    let mut bytes: Vec<u8> = Vec::with_capacity(entry_count as usize * 8);
    for rank in 0..entry_count as usize {
        offsets.push(u32::try_from(bytes.len()).expect("cl100k bytes fit in u32"));
        bytes.extend_from_slice(&bpe._decode_native(&[rank]));
    }
    offsets.push(u32::try_from(bytes.len()).expect("cl100k bytes fit in u32"));

    let token = |rank: usize| &bytes[offsets[rank] as usize..offsets[rank + 1] as usize];
    let mut buckets = vec![0u32; bucket_count as usize];
    for rank in 0..entry_count as usize {
        let piece = token(rank);
        let mut bucket = fnv1a(piece) as usize & mask;
        while buckets[bucket] != 0 {
            let held = buckets[bucket] as usize - 1;
            assert!(
                token(held) != piece,
                "cl100k ranks {held} and {rank} decode to the same bytes"
            );
            bucket = (bucket + 1) & mask;
        }
        buckets[bucket] = rank as u32 + 1;
    }

    let mut out =
        Vec::with_capacity(HEADER_LEN + 4 * offsets.len() + 4 * buckets.len() + bytes.len());
    out.extend_from_slice(MAGIC);
    for field in [
        FORMAT_VERSION,
        entry_count,
        bucket_count,
        u32::try_from(bytes.len()).expect("cl100k bytes fit in u32"),
        0,
        0,
    ] {
        out.extend_from_slice(&field.to_le_bytes());
    }
    for offset in &offsets {
        out.extend_from_slice(&offset.to_le_bytes());
    }
    for bucket in &buckets {
        out.extend_from_slice(&bucket.to_le_bytes());
    }
    out.extend_from_slice(&bytes);
    out
}

/// Why [`MappedTable::open`] did not trust a table file. Each check is made before anything past
/// it is read; a refused file is never counted with.
#[derive(Debug)]
pub(crate) enum TableRefusal {
    /// The `token_tables/` directory is not a real directory of this uid at `0700` or narrower:
    /// missing, a symlink, someone else's, or wider.
    Directory { path: PathBuf },
    /// Nothing is at the path.
    Missing { path: PathBuf },
    /// The path is a symlink.
    Link { path: PathBuf },
    /// The path is not a regular file of this uid at `0600` or narrower.
    NotPrivate { path: PathBuf },
    /// The file could not be opened, read or mapped.
    Unreadable { path: PathBuf, cause: String },
    /// The header's magic, version, counts or reserved bytes are not this format's.
    Header { path: PathBuf },
    /// The file's length is not the one its header describes.
    Length {
        path: PathBuf,
        expected: u64,
        actual: u64,
    },
    /// The file's sha256 is not [`CL100K_TABLE_SHA256`].
    Digest { path: PathBuf, actual: String },
}

impl std::fmt::Display for TableRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Directory { path } => write!(
                f,
                "{} is not a directory of yours at mode 0700 or narrower",
                path.display()
            ),
            Self::Missing { path } => write!(f, "{} does not exist", path.display()),
            Self::Link { path } => write!(f, "{} is a symlink", path.display()),
            Self::NotPrivate { path } => write!(
                f,
                "{} is not a regular file of yours at mode 0600 or narrower",
                path.display()
            ),
            Self::Unreadable { path, cause } => {
                write!(f, "{} could not be read: {cause}", path.display())
            }
            Self::Header { path } => write!(
                f,
                "{} does not start with a cl100k token table header of format {FORMAT_VERSION}",
                path.display()
            ),
            Self::Length {
                path,
                expected,
                actual,
            } => write!(
                f,
                "{} is {actual} bytes where its header describes {expected}",
                path.display()
            ),
            Self::Digest { path, actual } => write!(
                f,
                "{} has sha256 {actual}, not the {CL100K_TABLE_SHA256} this mur was built with",
                path.display()
            ),
        }
    }
}

/// A read-only private mapping of a whole file.
struct Mapping {
    ptr: std::ptr::NonNull<u8>,
    len: usize,
}

// SAFETY: the mapping is `PROT_READ` and never handed out mutably, so sharing or moving it across
// threads shares only immutable bytes.
#[allow(unsafe_code)]
unsafe impl Send for Mapping {}
// SAFETY: as for `Send`: every access is a read of memory no thread writes.
#[allow(unsafe_code)]
unsafe impl Sync for Mapping {}

impl Mapping {
    #[allow(unsafe_code)]
    fn of(file: &std::fs::File, len: usize) -> std::io::Result<Self> {
        // SAFETY: a fresh read-only private mapping at an address the kernel picks aliases no
        // Rust object. The runtime never writes a table file in place: every write stages a new
        // file and renames it over the path (`StagedRewrite`), and a rename replaces the
        // directory entry, not the inode this descriptor holds, so the mapped bytes stay the
        // ones verified below. Another process of this uid truncating the inode would raise
        // SIGBUS on a read past the new end; nothing in murmur truncates one.
        let ptr = unsafe {
            rustix::mm::mmap(
                std::ptr::null_mut(),
                len,
                rustix::mm::ProtFlags::READ,
                rustix::mm::MapFlags::PRIVATE,
                file,
                0,
            )
        }
        .map_err(std::io::Error::from)?;
        let ptr = std::ptr::NonNull::new(ptr.cast::<u8>())
            .ok_or_else(|| std::io::Error::other("mmap returned a null mapping"))?;
        Ok(Self { ptr, len })
    }

    #[allow(unsafe_code)]
    fn bytes(&self) -> &[u8] {
        // SAFETY: `ptr` is the start of a live mapping of exactly `len` readable bytes, unmapped
        // only in `drop`, which takes `&mut self` after every borrow of this slice has ended.
        unsafe { std::slice::from_raw_parts(self.ptr.as_ptr(), self.len) }
    }
}

impl Drop for Mapping {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // SAFETY: `ptr`/`len` are exactly what `mmap` returned, and no slice of the mapping
        // outlives `self`.
        let _ = unsafe { rustix::mm::munmap(self.ptr.as_ptr().cast(), self.len) };
    }
}

/// The two regexes tiktoken's `CoreBPE::new` compiles for `cl100k_base`.
struct Splitters {
    pattern: fancy_regex::Regex,
    specials: fancy_regex::Regex,
}

impl Splitters {
    fn compile() -> Option<Self> {
        let specials = CL100K_SPECIALS
            .iter()
            .map(|special| fancy_regex::escape(special))
            .collect::<Vec<_>>()
            .join("|");
        Some(Self {
            pattern: fancy_regex::Regex::new(CL100K_PATTERN).ok()?,
            specials: fancy_regex::Regex::new(&specials).ok()?,
        })
    }
}

/// A verified table file, mapped read-only, that counts tokens as
/// `tiktoken_rs::cl100k_base()`'s `encode_with_special_tokens(text).len()` does.
pub(crate) struct MappedTable {
    map: Mapping,
    bucket_mask: usize,
    buckets_at: usize,
    bytes_at: usize,
    /// Compiled on the first count. `None` inside when a pattern does not compile, which
    /// tiktoken-rs reports as a failed `cl100k_base()`; the count then falls back as
    /// `count_tokens` does without tables.
    splitters: OnceLock<Option<Splitters>>,
}

impl MappedTable {
    /// Maps the table file at `path` once every check passes, in this order: `path`'s directory
    /// is a real directory of this uid at `0700` or narrower; `path` is a regular file of this
    /// uid at `0600` or narrower, opened without following a symlink; the header is this
    /// format's; the length is the one the header describes; the sha256 of the whole mapping is
    /// [`CL100K_TABLE_SHA256`].
    pub(crate) fn open(path: &Path) -> Result<Self, TableRefusal> {
        let at = || path.to_path_buf();
        let dir = path.parent().unwrap_or(Path::new("/"));
        if !crate::murmur_home::held_private(dir) {
            return Err(TableRefusal::Directory {
                path: dir.to_path_buf(),
            });
        }
        match std::fs::symlink_metadata(path) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(TableRefusal::Link { path: at() })
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(TableRefusal::Missing { path: at() })
            }
            Err(err) => {
                return Err(TableRefusal::Unreadable {
                    path: at(),
                    cause: err.to_string(),
                })
            }
        }
        let (file, metadata) = crate::murmur_home::open_private(path)
            .ok_or(TableRefusal::NotPrivate { path: at() })?;
        let actual = metadata.len();
        if actual < HEADER_LEN as u64 {
            return Err(TableRefusal::Length {
                path: at(),
                expected: HEADER_LEN as u64,
                actual,
            });
        }
        let len = usize::try_from(actual).map_err(|_| TableRefusal::Length {
            path: at(),
            expected: 0,
            actual,
        })?;
        let map = Mapping::of(&file, len).map_err(|err| TableRefusal::Unreadable {
            path: at(),
            cause: err.to_string(),
        })?;
        let bytes = map.bytes();
        let field = |index: usize| read_u32(bytes, 8 + 4 * index) as usize;
        let (version, entry_count, bucket_count, bytes_len) =
            (field(0), field(1), field(2), field(3));
        if &bytes[..8] != MAGIC
            || version != FORMAT_VERSION as usize
            || entry_count != CL100K_RANKS as usize
            || bucket_count != bucket_count_for(CL100K_RANKS) as usize
            || field(4) != 0
            || field(5) != 0
        {
            return Err(TableRefusal::Header { path: at() });
        }
        let buckets_at = HEADER_LEN + 4 * (entry_count + 1);
        let bytes_at = buckets_at + 4 * bucket_count;
        let expected = (bytes_at + bytes_len) as u64;
        if expected != actual {
            return Err(TableRefusal::Length {
                path: at(),
                expected,
                actual,
            });
        }
        let digest = murmur_artifact::sha256_hex(bytes);
        if digest != CL100K_TABLE_SHA256 {
            return Err(TableRefusal::Digest {
                path: at(),
                actual: digest,
            });
        }
        Ok(Self {
            map,
            bucket_mask: bucket_count - 1,
            buckets_at,
            bytes_at,
            splitters: OnceLock::new(),
        })
    }

    /// The token count of `text`, equal to
    /// `tiktoken_rs::cl100k_base().unwrap().encode_with_special_tokens(text).len()`.
    ///
    /// The loop is tiktoken-rs 0.5.9's `CoreBPE::_encode_native` with every special allowed,
    /// counting where it collects ranks. Like it, this unwraps the `Result` each `fancy_regex`
    /// match returns, which is an error only when a match exceeds `fancy_regex`'s backtrack
    /// limit; tiktoken-rs panics on the same text.
    pub(crate) fn count(&self, text: &str) -> u32 {
        let Some(splitters) = self.splitters.get_or_init(Splitters::compile) else {
            return (text.len() / 4) as u32;
        };
        let mut tokens = 0usize;
        let mut start = 0;
        loop {
            let next_special = splitters.specials.find_from_pos(text, start).unwrap();
            let end = next_special.as_ref().map_or(text.len(), |m| m.start());
            for piece in splitters.pattern.find_iter(&text[start..end]) {
                tokens += self.piece_tokens(piece.unwrap().as_str().as_bytes());
            }
            match next_special {
                Some(special) => {
                    tokens += 1;
                    start = special.end();
                }
                None => break,
            }
        }
        tokens as u32
    }

    /// How many tokens one regex piece encodes to: one when the piece is a rank, else the parts
    /// left after tiktoken's `_byte_pair_merge`.
    fn piece_tokens(&self, piece: &[u8]) -> usize {
        if piece.len() < 2 || self.rank(piece).is_some() {
            return 1;
        }
        self.merged_parts(piece)
    }

    /// tiktoken-rs 0.5.9's `_byte_pair_merge`, returning the number of parts it leaves.
    ///
    /// `parts` holds `(start, rank of the pair starting there)`. Each round merges at the first
    /// lowest rank, recomputes the ranks of the merged part and the one before it, and removes
    /// the part after, until no adjacent pair is a rank.
    fn merged_parts(&self, piece: &[u8]) -> usize {
        let mut parts: Vec<(usize, usize)> = (0..=piece.len()).map(|i| (i, usize::MAX)).collect();
        let rank_at = |parts: &[(usize, usize)], start: usize, skip: usize| -> Option<usize> {
            (start + skip + 2 < parts.len())
                .then(|| self.rank(&piece[parts[start].0..parts[start + skip + 2].0]))
                .flatten()
        };
        for i in 0..parts.len() - 2 {
            if let Some(rank) = rank_at(&parts, i, 0) {
                parts[i].1 = rank;
            }
        }
        while parts.len() > 1 {
            let mut min_rank = (usize::MAX, 0);
            for (i, &(_, rank)) in parts[..parts.len() - 1].iter().enumerate() {
                if rank < min_rank.0 {
                    min_rank = (rank, i);
                }
            }
            if min_rank.0 == usize::MAX {
                break;
            }
            let i = min_rank.1;
            parts[i].1 = rank_at(&parts, i, 1).unwrap_or(usize::MAX);
            if i > 0 {
                parts[i - 1].1 = rank_at(&parts, i - 1, 1).unwrap_or(usize::MAX);
            }
            parts.remove(i + 1);
        }
        parts.len() - 1
    }

    /// The rank whose bytes are `piece`.
    fn rank(&self, piece: &[u8]) -> Option<usize> {
        let mut bucket = fnv1a(piece) as usize & self.bucket_mask;
        loop {
            let held = self.bucket(bucket);
            if held == 0 {
                return None;
            }
            let rank = held as usize - 1;
            if self.token(rank) == piece {
                return Some(rank);
            }
            bucket = (bucket + 1) & self.bucket_mask;
        }
    }

    fn bucket(&self, index: usize) -> u32 {
        read_u32(self.map.bytes(), self.buckets_at + 4 * index)
    }

    /// Rank `rank`'s bytes.
    fn token(&self, rank: usize) -> &[u8] {
        let offset = |rank: usize| read_u32(self.map.bytes(), HEADER_LEN + 4 * rank) as usize;
        &self.map.bytes()[self.bytes_at + offset(rank)..self.bytes_at + offset(rank + 1)]
    }

    /// The header's `entry_count`.
    #[cfg(test)]
    fn entry_count(&self) -> usize {
        read_u32(self.map.bytes(), 12) as usize
    }
}

/// The little-endian `u32` at `at`. Every `at` passed is inside a file whose length was checked
/// against its header.
fn read_u32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

/// Which counter a process counts tokens with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableSource {
    /// The shared table file, mapped.
    Mapped,
    /// The `cl100k_base` tables, built in the process.
    Built,
    /// Neither: `cl100k_base()` failed, and every count is `text.len() / 4`.
    Unavailable,
}

/// What this process has done toward counting tokens. For tests of the runtime from outside
/// this crate, which launch sessions in their own process.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CounterProbe {
    /// The counter the process holds, `None` while nothing has counted or prepared one.
    pub source: Option<TableSource>,
    /// How many `cl100k-build` threads staging started: `0` or `1`.
    pub build_spawns: usize,
}

#[doc(hidden)]
pub fn counter_probe() -> CounterProbe {
    CounterProbe {
        source: crate::agent::token_table_source(),
        build_spawns: crate::agent::token_table_build_spawns(),
    }
}

/// What [`ensure_shared_table`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableEnsured {
    /// A file that verifies was already there, or another process wrote one while this one
    /// waited; this process wrote nothing.
    AlreadyPresent,
    /// The file was built and written, and verifies.
    Written,
}

/// Makes sure `~/.murmur/token_tables/` holds a shared table this `mur` trusts: leaves one that
/// verifies, and otherwise builds `cl100k_base`, writes the table by rename under the write claim
/// ([`write_shared_table_once`]) and verifies what it wrote. `mur install` and `mur precompile`
/// call it. Whenever it finds a table that verifies, it also removes the stale staged files a
/// killed writer left ([`remove_orphan_staged_files`]).
///
/// While another live process holds the claim, polls every 100 ms until that process's file
/// verifies or the claim can be taken, for at most [`LOCK_EXPIRY`] plus 10 seconds: a claim older
/// than [`LOCK_EXPIRY`] is taken over, so the wait ends by then unless claims keep being renewed.
///
/// The `Err` is one line naming the path and the cause, which the caller prints as is.
pub fn ensure_shared_table() -> Result<TableEnsured, String> {
    let failed = |path: &dyn std::fmt::Display, cause: String| {
        format!(
            "could not write the shared token table at {path}: {cause}; each launch builds the \
             tables in process instead"
        )
    };
    let murmur_home = crate::murmur_home::ensure_murmur_home().map_err(|cause| {
        failed(
            &format!(
                "~/.murmur/{TOKEN_TABLES_DIR}/cl100k-{}.bin",
                &CL100K_TABLE_SHA256[..16]
            ),
            cause,
        )
    })?;
    let path = shared_table_path(&murmur_home);
    let already_present = || {
        remove_orphan_staged_files(&path);
        Ok(TableEnsured::AlreadyPresent)
    };
    if MappedTable::open(&path).is_ok() {
        return already_present();
    }
    let bpe = tiktoken_rs::cl100k_base()
        .map_err(|err| failed(&path.display(), format!("cl100k_base did not build: {err}")))?;
    let deadline = Instant::now() + LOCK_EXPIRY + Duration::from_secs(10);
    loop {
        match write_shared_table_once(&path, || table_bytes_from(&bpe)) {
            Ok(SharedWrite::Written) => return Ok(TableEnsured::Written),
            Ok(SharedWrite::AlreadyPresent) => return already_present(),
            Ok(SharedWrite::LeftToOwner { pid }) => {
                if Instant::now() >= deadline {
                    return Err(failed(
                        &path.display(),
                        format!(
                            "another process (pid {pid}) holds {}",
                            lock_path(&path).display()
                        ),
                    ));
                }
                std::thread::sleep(Duration::from_millis(100));
                if MappedTable::open(&path).is_ok() {
                    return already_present();
                }
            }
            Err(cause) => return Err(failed(&path.display(), cause)),
        }
    }
}

/// Makes `table`'s `token_tables/` directory usable for a write without changing it: creates it
/// at `0700` when it is missing, and otherwise requires a real directory of this euid with no
/// permission bit beyond `0700` that this process can create entries in. Never changes the mode
/// of a directory that exists, never empties one and never follows a symlink: a directory it
/// refuses is left exactly as it is, and the caller counts with tables built in process.
///
/// Only the last level is created: `~/.murmur` exists on every caller's path. The mode is given
/// to `mkdir`, which the umask can only narrow. As root, `access(2)` reports a `0500` directory
/// writable, so root writes the table into it, still without changing its mode.
pub(crate) fn prepare_table_dir(table: &Path) -> Result<(), String> {
    use std::os::unix::fs::DirBuilderExt;

    let dir = table
        .parent()
        .ok_or_else(|| format!("{} has no parent directory", table.display()))?;
    match std::fs::symlink_metadata(dir) {
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            match std::fs::DirBuilder::new()
                .mode(crate::murmur_home::MURMUR_HOME_DIR_MODE)
                .create(dir)
            {
                Ok(()) => {}
                // A concurrent creator made it first; it is judged below like any other.
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(err) => return Err(format!("{}: {err}", dir.display())),
            }
        }
        Err(err) => return Err(format!("{}: {err}", dir.display())),
    }
    if !crate::murmur_home::held_private(dir) {
        return Err(format!(
            "{} is not a directory of yours at mode 0700 or narrower; it is left as it is",
            dir.display()
        ));
    }
    rustix::fs::access(
        dir,
        rustix::fs::Access::WRITE_OK | rustix::fs::Access::EXEC_OK,
    )
    .map_err(|errno| {
        format!(
            "{} cannot be written ({}); it is left as it is",
            dir.display(),
            std::io::Error::from(errno)
        )
    })
}

/// The first shared-table write this process could not make, until [`take_write_failure`] hands
/// it out. `noted` stays set once anything was noted, so a later failure is never reported.
struct WriteFailure {
    noted: bool,
    failure: Option<(PathBuf, String)>,
}

static WRITE_FAILURE: std::sync::Mutex<WriteFailure> = std::sync::Mutex::new(WriteFailure {
    noted: false,
    failure: None,
});

/// Notes that this process could not write the shared table at `path`, for `cause`, a line naming
/// the path. Only the first failure a process notes is kept; the session's trace reports it as
/// `token_table_unwritten` ([`take_write_failure`]). Prints nothing.
pub(crate) fn note_write_failure(path: &Path, cause: String) {
    let mut slot = WRITE_FAILURE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !slot.noted {
        slot.noted = true;
        slot.failure = Some((path.to_path_buf(), cause.replace(['\r', '\n'], " ")));
    }
}

/// The failure [`note_write_failure`] kept, the first time it is asked for after the note; `None`
/// on every other call, so a process reports it at most once.
pub(crate) fn take_write_failure() -> Option<(PathBuf, String)> {
    WRITE_FAILURE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .failure
        .take()
}

/// The staged file this process's [`write_shared_table_once`] is writing, between its creation
/// and its rename, for [`remove_unfinished_staged_table`].
static STAGED_TABLE: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

/// Registers a staged table file in [`STAGED_TABLE`] and clears the registration on drop, while it
/// still names that file.
struct RegisteredStage(PathBuf);

impl RegisteredStage {
    fn new(temp: &Path) -> Self {
        *STAGED_TABLE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(temp.to_path_buf());
        Self(temp.to_path_buf())
    }
}

impl Drop for RegisteredStage {
    fn drop(&mut self) {
        let mut registered = STAGED_TABLE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if registered.as_deref() == Some(self.0.as_path()) {
            *registered = None;
        }
    }
}

/// Removes the staged table file this process is still writing or has not yet renamed, if any,
/// so a process that returns while its `cl100k-write` thread is mid-write leaves no staged file.
/// That write's rename then fails, which is harmless in a process about to exit, and its lock is
/// left for the next claimer to take over ([`TableWriteLock::claim`]). Never touches the table or
/// the lock.
pub(crate) fn remove_unfinished_staged_table() {
    let registered = STAGED_TABLE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    if let Some(temp) = registered {
        // `NotFound` means the rename or the guard got there first.
        let _ = std::fs::remove_file(temp);
    }
}

/// Writes `bytes` to the shared table `path` without the write claim, creating its
/// `token_tables/` directory at `0700` when missing ([`prepare_table_dir`]), by staging a new file and renaming it over the path, and
/// confirms the result verifies. Tests use it to stand in for another process's write; the
/// runtime writes only through [`write_shared_table_once`].
#[cfg(test)]
pub(crate) fn write_shared_table(path: &Path, bytes: &[u8]) -> Result<(), String> {
    prepare_table_dir(path)?;
    crate::murmur_home::write_private_file(path, bytes)?;
    MappedTable::open(path)
        .map(drop)
        .map_err(|refusal| refusal.to_string())
}

/// What [`write_shared_table_once`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SharedWrite {
    /// This process held the claim, wrote the file by rename, and the file verifies.
    Written,
    /// This process held the claim and found a file that verifies: another process wrote it
    /// between this process's first look and its claim. Nothing was written.
    AlreadyPresent,
    /// Another live process holds the claim; this process wrote nothing. `pid` is the one the
    /// lock names, `0` while its holder has not finished writing it.
    LeftToOwner { pid: u32 },
}

/// Writes the shared table at `path` from `bytes()` unless another process is writing it, so
/// that any number of processes starting at once on a host without the file write it once.
///
/// In order: prepares `token_tables/` without changing an existing one ([`prepare_table_dir`]);
/// claims [`lock_path`] ([`TableWriteLock::claim`]),
/// returning [`SharedWrite::LeftToOwner`] when a live process holds it; with the claim, returns
/// [`SharedWrite::AlreadyPresent`] when the file now verifies; removes staged files a killed
/// writer left ([`remove_orphan_staged_files`]); calls `bytes()`, stages the result at `0600`
/// beside `path`, renames it over `path`, and verifies the file. The claim is released on every
/// return. `bytes` is called only by the claim's holder.
///
/// The staged file is removed on every return before its rename, a panic included, and is
/// registered for [`remove_unfinished_staged_table`] while it exists.
pub(crate) fn write_shared_table_once(
    path: &Path,
    bytes: impl FnOnce() -> Vec<u8>,
) -> Result<SharedWrite, String> {
    prepare_table_dir(path)?;
    let _claim = match TableWriteLock::claim(path) {
        WriteClaim::Owned(lock) => lock,
        WriteClaim::HeldBy { pid } => return Ok(SharedWrite::LeftToOwner { pid }),
        WriteClaim::Unavailable(cause) => return Err(cause),
    };
    if MappedTable::open(path).is_ok() {
        return Ok(SharedWrite::AlreadyPresent);
    }
    remove_orphan_staged_files(path);
    let bytes = bytes();
    let mode = Some(crate::murmur_home::PRIVATE_FILE_MODE);
    let (staged, mut file) = crate::retention::StagedRewrite::create(path, mode)?;
    let _registered = RegisteredStage::new(staged.temp_path());
    std::io::Write::write_all(&mut file, &bytes)
        .map_err(|err| format!("{}: {err}", staged.temp_path().display()))?;
    staged.finish(&file, mode, crate::retention::Durability::Synced)?;
    drop(file);
    #[cfg(test)]
    panic_before_commit();
    #[cfg(test)]
    pause_before_commit();
    staged.commit()?;
    MappedTable::open(path)
        .map(|_| SharedWrite::Written)
        .map_err(|refusal| refusal.to_string())
}

/// How old a staged table file must be, by mtime in either direction from now, to be removed
/// whatever its pid ([`remove_orphan_staged_files`]): no write takes this long, and a pid that
/// was reused since its writer was killed would otherwise keep the file forever.
pub(crate) const STAGED_ORPHAN_AGE: Duration = Duration::from_secs(3600);

/// Removes the staged files a writer that died between staging and renaming left beside `path`:
/// regular files of this euid named `.<table file name>.<pid>.<nonce>.tmp`, as
/// [`crate::retention::StagedRewrite`] names them, whose `<pid>` is not this process and no
/// longer runs, or whose mtime is more than [`STAGED_ORPHAN_AGE`] from now. A fresh staged file
/// of a live process is never removed, so this is safe without the claim too. Called by the
/// claim's holder before it writes, and by [`ensure_shared_table`] whenever it finds a table that
/// verifies.
fn remove_orphan_staged_files(path: &Path) {
    use std::os::unix::fs::MetadataExt;

    let (Some(dir), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str())) else {
        return;
    };
    let prefix = format!(".{name}.");
    let euid = crate::murmur_home::current_euid();
    let now = std::time::SystemTime::now();
    for (file, metadata) in crate::murmur_home::direct_files(dir) {
        if !metadata.is_file() || metadata.uid() != euid {
            continue;
        }
        let pid = file
            .file_name()
            .and_then(|entry| entry.to_str())
            .and_then(|entry| entry.strip_prefix(&prefix))
            .and_then(|rest| rest.strip_suffix(".tmp"))
            .and_then(|rest| rest.split_once('.'))
            .filter(|(_, nonce)| !nonce.is_empty() && !nonce.contains('.'))
            .and_then(|(pid, _)| pid.parse::<u32>().ok());
        let Some(pid) = pid else {
            continue;
        };
        let dead = pid != std::process::id() && !crate::running::pid_is_alive(pid);
        let aged = metadata.modified().is_ok_and(|mtime| {
            now.duration_since(mtime)
                .unwrap_or_else(|ahead| ahead.duration())
                > STAGED_ORPHAN_AGE
        });
        if dead || aged {
            let _ = std::fs::remove_file(&file);
        }
    }
}

/// How long a write claim holds against other claimers whatever its owner: a lock whose mtime is
/// further than this from now, in either direction, is taken over even when its process runs.
pub(crate) const LOCK_EXPIRY: Duration = Duration::from_secs(60);

/// The write claim for the table at `table`: the same path with `.lock` appended, in the same
/// owner-only `token_tables/`.
pub(crate) fn lock_path(table: &Path) -> PathBuf {
    let mut name = table.as_os_str().to_owned();
    name.push(".lock");
    PathBuf::from(name)
}

/// The claim to write the shared table, held as the lock file this process created.
///
/// The lock is created with `O_CREAT | O_EXCL | O_NOFOLLOW` at mode `0600` and holds two lines,
/// `pid <pid>\nstart <token>\n`, where `<token>` is [`crate::running::process_start_token`] of
/// that pid, or `-` when it could not be read. Dropping the claim removes the lock, but only
/// while the path still names the file this process created.
///
/// Another claimer takes the lock over when it is stale ([`TableWriteLock::claim`]). Two
/// processes judging the same stale lock in the same instant can both take it: one removes it
/// and creates its own, the other then finds that new lock's inode where it judged the old one,
/// unless it removed the old one first, in which case both create and one of the creates fails.
/// The remaining case, both removing in turn before either creates, makes two writers; each
/// stages its own file and renames it over the table, so the cost is a second atomic rename of a
/// file that verifies, never a corrupt table.
pub(crate) struct TableWriteLock {
    path: PathBuf,
    file: std::fs::File,
}

/// What [`TableWriteLock::claim`] got.
pub(crate) enum WriteClaim {
    /// This process holds the claim until the lock is dropped.
    Owned(TableWriteLock),
    /// A live process holds the claim. `pid` is the one its lock names, `0` while the lock's
    /// contents are not complete.
    HeldBy { pid: u32 },
    /// The lock could not be created or judged; the message names the path.
    Unavailable(String),
}

/// What an existing lock is, as [`judge_lock`] reads it.
enum Judged {
    /// A live claim: its holder is still writing.
    Live { pid: u32, complete: bool },
    /// Anything else, identified by the `(dev, ino)` it was judged by.
    Stale { dev: u64, ino: u64 },
    /// Nothing is at the path any more.
    Gone,
    /// A private regular file is at the path but could not be opened.
    Unreadable(String),
}

impl TableWriteLock {
    /// Claims the right to write the table at `table` by creating [`lock_path`] exclusively.
    ///
    /// When the lock exists, it is live, and left to its holder, while all of these hold: it is a
    /// regular file of this uid at `0600` or narrower, read without following a symlink; its
    /// mtime is within [`LOCK_EXPIRY`] of now; and either its `pid` line names a process that
    /// runs and, unless the recorded token is `-`, whose start token equals the recorded one, or
    /// its contents are not yet complete (a claimer between creating and writing it). A lock
    /// read as incomplete is read again for up to 10 ms before it is reported.
    ///
    /// Any other lock is stale: it is checked again by `lstat`, removed only when its
    /// `(dev, ino)` is still the one judged, without following it, and the create is retried
    /// once. A lock that disappears between the create and the judgement is retried the same
    /// way. Never waits on a live holder.
    pub(crate) fn claim(table: &Path) -> WriteClaim {
        use rustix::fs::{Mode, OFlags};

        let path = lock_path(table);
        let unavailable = |cause: &dyn std::fmt::Display| {
            WriteClaim::Unavailable(format!("{}: {cause}", path.display()))
        };
        let (Some(dir_path), Some(name)) = (path.parent(), path.file_name()) else {
            return unavailable(&"has no parent directory");
        };
        let dir = match rustix::fs::open(
            dir_path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Ok(dir) => dir,
            Err(errno) => return unavailable(&std::io::Error::from(errno)),
        };
        let mut took_over = false;
        for _ in 0..3 {
            match rustix::fs::openat(
                &dir,
                name,
                OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::from_raw_mode(0o600),
            ) {
                Ok(fd) => {
                    let lock = Self {
                        path: path.clone(),
                        file: std::fs::File::from(fd),
                    };
                    let pid = std::process::id();
                    let start =
                        crate::running::process_start_token(pid).unwrap_or_else(|| "-".into());
                    // On a failed write the lock is dropped, which removes it: a lock left
                    // incomplete would read as live until it expired.
                    return match std::io::Write::write_all(
                        &mut &lock.file,
                        format!("pid {pid}\nstart {start}\n").as_bytes(),
                    ) {
                        Ok(()) => WriteClaim::Owned(lock),
                        Err(err) => unavailable(&err),
                    };
                }
                Err(rustix::io::Errno::EXIST) => {}
                Err(errno) => return unavailable(&std::io::Error::from(errno)),
            }
            match judge_settled(&dir, name, &path) {
                Judged::Live { pid, .. } => return WriteClaim::HeldBy { pid },
                Judged::Unreadable(cause) => return unavailable(&cause),
                Judged::Gone => {}
                Judged::Stale { dev, ino } => {
                    if took_over {
                        return unavailable(&"was found stale again after a takeover");
                    }
                    took_over = true;
                    if file_identity_at(&dir, name) == Some((dev, ino)) {
                        let _ = rustix::fs::unlinkat(&dir, name, rustix::fs::AtFlags::empty());
                    }
                }
            }
        }
        unavailable(&"changed under every attempt to claim it")
    }
}

impl Drop for TableWriteLock {
    fn drop(&mut self) {
        use std::os::unix::fs::MetadataExt;

        let held = self.file.metadata().map(|m| (m.dev(), m.ino()));
        let named = std::fs::symlink_metadata(&self.path).map(|m| (m.dev(), m.ino()));
        if let (Ok(held), Ok(named)) = (held, named) {
            if held == named {
                let _ = std::fs::remove_file(&self.path);
            }
        }
    }
}

/// `(dev, ino)` of the entry `name` in `dir`, not following a symlink.
#[allow(clippy::unnecessary_cast)] // `st_dev` is `i32` on macOS.
fn file_identity_at(dir: &impl std::os::fd::AsFd, name: &std::ffi::OsStr) -> Option<(u64, u64)> {
    rustix::fs::statat(dir, name, rustix::fs::AtFlags::SYMLINK_NOFOLLOW)
        .ok()
        .map(|stat| (stat.st_dev as u64, stat.st_ino as u64))
}

/// [`judge_lock`], read again every millisecond for up to 10 ms while the lock is a live one
/// with incomplete contents or cannot be opened, so a claimer caught between creating and
/// writing its lock is reported with its pid.
fn judge_settled(dir: &impl std::os::fd::AsFd, name: &std::ffi::OsStr, path: &Path) -> Judged {
    let mut judged = judge_lock(dir, name, path);
    for _ in 0..10 {
        if !matches!(
            judged,
            Judged::Live {
                complete: false,
                ..
            } | Judged::Unreadable(_)
        ) {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
        judged = judge_lock(dir, name, path);
    }
    judged
}

/// Judges the existing lock at `path` (entry `name` of `dir`) as [`TableWriteLock::claim`]
/// describes.
#[allow(clippy::unnecessary_cast)] // `st_dev` is `i32` and `st_mode` `u16` on macOS.
fn judge_lock(dir: &impl std::os::fd::AsFd, name: &std::ffi::OsStr, path: &Path) -> Judged {
    use std::io::Read;
    use std::os::unix::fs::MetadataExt;

    let Some((file, metadata)) = crate::murmur_home::open_private(path) else {
        return match rustix::fs::statat(dir, name, rustix::fs::AtFlags::SYMLINK_NOFOLLOW) {
            Err(rustix::io::Errno::NOENT) => Judged::Gone,
            Err(errno) => Judged::Unreadable(std::io::Error::from(errno).to_string()),
            Ok(stat)
                if rustix::fs::FileType::from_raw_mode(stat.st_mode).is_file()
                    && stat.st_uid == crate::murmur_home::current_euid()
                    && !crate::murmur_home::is_wider_than(
                        stat.st_mode as u32,
                        crate::murmur_home::PRIVATE_FILE_MODE,
                    ) =>
            {
                Judged::Unreadable("could not be opened".to_string())
            }
            Ok(stat) => Judged::Stale {
                dev: stat.st_dev as u64,
                ino: stat.st_ino as u64,
            },
        };
    };
    let stale = Judged::Stale {
        dev: metadata.dev(),
        ino: metadata.ino(),
    };
    let now = std::time::SystemTime::now();
    let age = match metadata.modified() {
        Ok(mtime) => now
            .duration_since(mtime)
            .unwrap_or_else(|ahead| ahead.duration()),
        Err(_) => return stale,
    };
    if age > LOCK_EXPIRY {
        return stale;
    }
    let mut contents = Vec::new();
    if file.take(256).read_to_end(&mut contents).is_err() {
        return stale;
    }
    match LockContents::parse(&String::from_utf8_lossy(&contents)) {
        LockContents::Complete { pid, start } if owner_runs(pid, &start) => Judged::Live {
            pid,
            complete: true,
        },
        LockContents::Incomplete { pid } => Judged::Live {
            pid: pid.unwrap_or(0),
            complete: false,
        },
        LockContents::Complete { .. } | LockContents::Malformed => stale,
    }
}

/// Whether the process a lock names still runs, as [`crate::running::process_state_of`] judges a
/// running record: `pid` is alive and its start token equals `start`, which tells it from a later
/// process that reuses the pid. A pid whose token cannot be read now counts as gone. A `start` of
/// `-`, written by a holder that could not read its own token, is judged by the pid alone.
fn owner_runs(pid: u32, start: &str) -> bool {
    if start == "-" {
        return crate::running::pid_is_alive(pid);
    }
    crate::running::process_state_of(pid, start) == crate::running::ProcessState::Alive
}

/// A lock file's contents.
#[derive(Debug, PartialEq, Eq)]
enum LockContents {
    /// `pid <pid>\nstart <token>\n`.
    Complete { pid: u32, start: String },
    /// No `start` line ending in a newline yet; `pid` when the `pid` line is complete.
    Incomplete { pid: Option<u32> },
    /// A complete `start` line, but not the two-line format.
    Malformed,
}

impl LockContents {
    fn parse(text: &str) -> Self {
        let pid_line = text
            .split_once('\n')
            .and_then(|(line, _)| line.strip_prefix("pid "))
            .and_then(|pid| pid.parse::<u32>().ok());
        let Some(rest) = text.split_once('\n').map(|(_, rest)| rest) else {
            return Self::Incomplete { pid: None };
        };
        let Some((start_line, after)) = rest.split_once('\n') else {
            return Self::Incomplete { pid: pid_line };
        };
        match (pid_line, start_line.strip_prefix("start ")) {
            (Some(pid), Some(start)) if !start.is_empty() && after.is_empty() => Self::Complete {
                pid,
                start: start.to_string(),
            },
            _ => Self::Malformed,
        }
    }
}

/// `MURMUR_TEST_TABLE_WRITE_GATE=<file>`: the launch's `cl100k-write` thread creates
/// `<file>.ready.<pid>` once its counter is built and waits, for up to 60 s, until `<file>`
/// exists before claiming, so a test can make several processes claim in the same instant.
#[cfg(test)]
pub(crate) const WRITE_GATE_ENV: &str = "MURMUR_TEST_TABLE_WRITE_GATE";

/// `MURMUR_TEST_TABLE_WRITE_PAUSE=<file>`: [`write_shared_table_once`] creates `<file>` once its
/// staged file is written and then sleeps forever before the rename, so a test can kill a writer
/// mid-write.
#[cfg(test)]
pub(crate) const WRITE_PAUSE_ENV: &str = "MURMUR_TEST_TABLE_WRITE_PAUSE";

/// `MURMUR_TEST_TABLE_WRITE_PANIC=1`: [`write_shared_table_once`] panics once its staged file is
/// written, before the rename, so a test can unwind through a writer.
#[cfg(test)]
pub(crate) const WRITE_PANIC_ENV: &str = "MURMUR_TEST_TABLE_WRITE_PANIC";

/// The [`WRITE_PANIC_ENV`] seam.
#[cfg(test)]
fn panic_before_commit() {
    if std::env::var_os(WRITE_PANIC_ENV).is_some() {
        panic!("{WRITE_PANIC_ENV} is set: panicking before the rename");
    }
}

/// The [`WRITE_GATE_ENV`] seam.
#[cfg(test)]
pub(crate) fn wait_at_write_gate() {
    let Some(gate) = std::env::var_os(WRITE_GATE_ENV).map(PathBuf::from) else {
        return;
    };
    let mut ready = gate.clone().into_os_string();
    ready.push(format!(".ready.{}", std::process::id()));
    std::fs::write(&ready, b"").expect("create the gate's ready file");
    let deadline = Instant::now() + Duration::from_secs(60);
    while !gate.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The [`WRITE_PAUSE_ENV`] seam.
#[cfg(test)]
fn pause_before_commit() {
    if let Some(marker) = std::env::var_os(WRITE_PAUSE_ENV) {
        std::fs::write(&marker, b"").expect("create the pause marker");
        loop {
            std::thread::sleep(Duration::from_secs(3600));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn built() -> &'static tiktoken_rs::CoreBPE {
        static BPE: std::sync::LazyLock<tiktoken_rs::CoreBPE> =
            std::sync::LazyLock::new(|| tiktoken_rs::cl100k_base().unwrap());
        &BPE
    }

    fn table_bytes() -> &'static [u8] {
        static BYTES: std::sync::LazyLock<Vec<u8>> =
            std::sync::LazyLock::new(|| table_bytes_from(built()));
        &BYTES
    }

    /// A tempdir holding a verified table at `token_tables/<name>`, and that path.
    fn written_table() -> (tempfile::TempDir, PathBuf) {
        let home = tempfile::tempdir().unwrap();
        let path = shared_table_path(home.path());
        write_shared_table(&path, table_bytes()).unwrap();
        (home, path)
    }

    fn tiktoken_count(text: &str) -> u32 {
        built().encode_with_special_tokens(text).len() as u32
    }

    #[test]
    #[ignore = "prints the digest to pin after a tiktoken-rs upgrade"]
    fn print_table_digest() {
        let bytes = table_bytes();
        let _ = std::io::Write::write_all(
            &mut std::io::stdout(),
            format!(
                "{} bytes, sha256 {}\n",
                bytes.len(),
                murmur_artifact::sha256_hex(bytes)
            )
            .as_bytes(),
        );
    }

    /// Two builds of the table are byte-equal, and the digest is the pinned one.
    #[test]
    fn the_table_digest_is_pinned() {
        let again = table_bytes_from(built());
        assert!(again == table_bytes(), "two builds of the table differ");
        assert_eq!(murmur_artifact::sha256_hex(&again), CL100K_TABLE_SHA256);
        assert_eq!(
            shared_table_path(Path::new("/h/.murmur")),
            PathBuf::from(format!(
                "/h/.murmur/token_tables/cl100k-{}.bin",
                &CL100K_TABLE_SHA256[..16]
            ))
        );
    }

    /// Every rank's bytes look up to that rank.
    #[test]
    fn every_rank_round_trips() {
        let (_home, path) = written_table();
        let table = MappedTable::open(&path).unwrap();
        assert_eq!(table.entry_count(), 100_256);
        for rank in 0..CL100K_RANKS as usize {
            let bytes = built()._decode_native(&[rank]);
            assert_eq!(table.token(rank), bytes.as_slice(), "rank {rank}'s bytes");
            assert_eq!(table.rank(&bytes), Some(rank), "rank {rank}'s lookup");
        }
        assert_eq!(table.rank(b"\xff\xfe\xfd\xfc not a token"), None);
    }

    /// xorshift64*, so the generated strings are the same on every run.
    struct Seeded(u64);

    impl Seeded {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    fn cases() -> Vec<String> {
        let mut cases: Vec<String> = [
            "",
            " ",
            "   ",
            "\t\t",
            "\n",
            "\r\n",
            "a\r\n\r\nb",
            "trailing spaces   ",
            "  leading",
            "line one\nline two  \n\n  line three\r\n",
            "mixed \t\n \r\n\t  whitespace \n",
            "hello world",
            "Hello, World! How's it going?",
            "x".repeat(3).as_str(),
            "naïve café résumé",
            "e\u{301}\u{302}\u{303} combining",
            "日本語のテキストです。中文文本。한국어 텍스트",
            "emoji 👋🏽 family 👨‍👩‍👧‍👦 flags 🇳🇱🇺🇸",
            "עברית ومرحبا بالعالم RTL mixed",
            "fn main() { println!(\"{}\", 1 + 2); }",
            "<|endoftext|>",
            "<|fim_prefix|>",
            "<|fim_middle|>",
            "<|fim_suffix|>",
            "<|endofprompt|>",
            "<|endoftext|><|endoftext|><|fim_prefix|>",
            "mid<|endoftext|>word",
            "start <|endofprompt|> end <|fim_suffix|>",
            "<|endoftext",
            "<|endoftext|",
            "endoftext|>",
            "<|unknown|>",
            "<|endoftext|>\n\n  <|endoftext|>",
        ]
        .iter()
        .map(|case| case.to_string())
        .collect();
        for contraction in ["'s", "'t", "'re", "'ve", "'m", "'ll", "'d"] {
            for word in [
                contraction.to_string(),
                contraction.to_uppercase(),
                contraction
                    .char_indices()
                    .map(|(i, c)| {
                        if i % 2 == 0 {
                            c.to_ascii_uppercase()
                        } else {
                            c
                        }
                    })
                    .collect(),
            ] {
                cases.push(format!("it{word}"));
                cases.push(format!("THEY{word} here"));
                cases.push(word);
            }
        }
        for len in 1..=10 {
            let digits: String = (0..len)
                .map(|i| char::from(b'0' + (i % 10) as u8))
                .collect();
            cases.push(digits.clone());
            cases.push(format!("v{digits}x {digits}."));
        }
        let payload = crate::agent::build_driver_payload(
            "claude-test",
            1024,
            &[
                serde_json::json!({"role": "user", "content": "Count the tokens in this, please."}),
                serde_json::json!({"role": "assistant", "content": [{"type": "text", "text": "Sure — 42.\n"}]}),
            ],
            &[serde_json::json!({
                "name": "read_file",
                "description": "Read a file from the work folder.",
                "input_schema": {"type": "object", "properties": {"path": {"type": "string"}}}
            })],
            "You are a careful assistant.\n\nAnswer briefly.",
            None,
            Some("cache-key-1"),
        );
        cases.push(serde_json::to_string(&payload).unwrap());
        cases.push(serde_json::to_string_pretty(&payload).unwrap());
        cases.push("a".repeat(20_000));

        let alphabet: Vec<&str> = vec![
            "a",
            "b",
            "e",
            "t",
            "Z",
            "Q",
            "0",
            "7",
            " ",
            " ",
            "  ",
            "\n",
            "\r\n",
            "\t",
            "'",
            "'s",
            "'LL",
            ".",
            ",",
            "!",
            "?",
            "-",
            "_",
            "{",
            "}",
            "\"",
            "\\",
            "/",
            "é",
            "ß",
            "ø",
            "日",
            "本",
            "語",
            "👋",
            "🏽",
            "\u{301}",
            "ש",
            "م",
            "<|",
            "|>",
            "endoftext",
            "<|endoftext|>",
            "<|fim_middle|>",
            "ing",
            "tion",
            " the",
            "http://",
            "%",
            "$",
            "€",
            "١٢٣",
            "Ⅻ",
        ];
        let mut rng = Seeded(0x9e37_79b9_7f4a_7c15);
        for _ in 0..2_500 {
            let pieces = 1 + rng.below(40);
            let mut text = String::new();
            for _ in 0..pieces {
                text.push_str(alphabet[rng.below(alphabet.len())]);
            }
            cases.push(text);
        }
        cases
    }

    /// A table written to a tempdir and opened through [`MappedTable::open`] counts exactly what
    /// tiktoken counts.
    #[test]
    fn mapped_counts_equal_the_tiktoken_build() {
        let (_home, path) = written_table();
        let table = MappedTable::open(&path).unwrap();
        let cases = cases();
        assert!(cases.len() > 2_000);
        for text in &cases {
            assert_eq!(
                table.count(text),
                tiktoken_count(text),
                "count of {:?}",
                text.chars().take(200).collect::<String>()
            );
        }
    }

    /// Overwrites the byte at `at` of the file at `path` in place, mode kept.
    fn flip_byte(path: &Path, at: usize) {
        let mut bytes = std::fs::read(path).unwrap();
        bytes[at] ^= 0x5a;
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn refuses_a_flipped_byte_in_bytes() {
        let (_home, path) = written_table();
        let len = std::fs::metadata(&path).unwrap().len() as usize;
        flip_byte(&path, len - 10);
        assert!(matches!(
            MappedTable::open(&path),
            Err(TableRefusal::Digest { .. })
        ));
    }

    #[test]
    fn refuses_a_flipped_byte_in_buckets() {
        let (_home, path) = written_table();
        flip_byte(
            &path,
            HEADER_LEN + 4 * (CL100K_RANKS as usize + 1) + 4 * 1000,
        );
        assert!(matches!(
            MappedTable::open(&path),
            Err(TableRefusal::Digest { .. })
        ));
    }

    #[test]
    fn refuses_a_file_truncated_by_one_byte() {
        let (_home, path) = written_table();
        let bytes = std::fs::read(&path).unwrap();
        std::fs::write(&path, &bytes[..bytes.len() - 1]).unwrap();
        let refusal = MappedTable::open(&path).err().unwrap();
        assert!(matches!(refusal, TableRefusal::Length { .. }), "{refusal}");
        assert!(refusal.to_string().contains("where its header describes"));
    }

    #[test]
    fn refuses_a_header_with_one_entry_more() {
        let (_home, path) = written_table();
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[12..16].copy_from_slice(&(CL100K_RANKS + 1).to_le_bytes());
        std::fs::write(&path, bytes).unwrap();
        assert!(matches!(
            MappedTable::open(&path),
            Err(TableRefusal::Header { .. })
        ));
    }

    #[test]
    fn refuses_a_group_readable_file() {
        let (_home, path) = written_table();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let refusal = MappedTable::open(&path).err().unwrap();
        assert!(
            matches!(refusal, TableRefusal::NotPrivate { .. }),
            "{refusal}"
        );
    }

    #[test]
    fn refuses_a_symlink_to_a_valid_table() {
        let (_home, path) = written_table();
        let real = path.with_file_name("real.bin");
        std::fs::rename(&path, &real).unwrap();
        assert!(MappedTable::open(&real).is_ok());
        std::os::unix::fs::symlink(&real, &path).unwrap();
        let refusal = MappedTable::open(&path).err().unwrap();
        assert!(matches!(refusal, TableRefusal::Link { .. }), "{refusal}");
    }

    #[test]
    fn refuses_a_symlinked_token_tables_directory() {
        let (home, path) = written_table();
        let dir = path.parent().unwrap();
        let elsewhere = home.path().join("elsewhere");
        std::fs::rename(dir, &elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, dir).unwrap();
        assert!(MappedTable::open(&elsewhere.join(path.file_name().unwrap())).is_ok());
        let refusal = MappedTable::open(&path).err().unwrap();
        assert!(
            matches!(refusal, TableRefusal::Directory { .. }),
            "{refusal}"
        );
    }

    #[test]
    fn refuses_a_missing_file() {
        let home = tempfile::tempdir().unwrap();
        let path = shared_table_path(home.path());
        std::fs::create_dir(path.parent().unwrap()).unwrap();
        std::fs::set_permissions(
            path.parent().unwrap(),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        assert!(matches!(
            MappedTable::open(&path),
            Err(TableRefusal::Missing { .. })
        ));
    }

    /// A rewrite replaces a corrupt file by rename: the inode changes and the result verifies.
    #[test]
    fn a_rewrite_replaces_a_corrupt_file_by_rename() {
        use std::os::unix::fs::MetadataExt;
        let (_home, path) = written_table();
        flip_byte(&path, 100);
        let before = std::fs::metadata(&path).unwrap().ino();
        assert!(MappedTable::open(&path).is_err());
        write_shared_table(&path, table_bytes()).unwrap();
        assert_ne!(std::fs::metadata(&path).unwrap().ino(), before);
        assert!(MappedTable::open(&path).is_ok());
    }

    /// CPU of the calling thread, in milliseconds.
    fn thread_cpu_ms() -> f64 {
        let ts = rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
        ts.tv_sec as f64 * 1e3 + ts.tv_nsec as f64 / 1e6
    }

    /// Thread CPU to build a `Built` counter and count once, against opening, verifying and
    /// counting once with a `Mapped` one.
    #[test]
    #[ignore = "a measurement; run with --run-ignored only --no-capture"]
    fn print_preparation_cpu() {
        let (_home, path) = written_table();
        let text = "The quick brown fox jumps over the lazy dog, again and again.";
        let rounds = 7;
        let mut built_ms = Vec::new();
        let mut mapped_ms = Vec::new();
        let mut verify_ms = Vec::new();
        for _ in 0..rounds {
            let start = thread_cpu_ms();
            let bpe = tiktoken_rs::cl100k_base().unwrap();
            let built_count = bpe.encode_with_special_tokens(text).len() as u32;
            built_ms.push(thread_cpu_ms() - start);
            drop(bpe);

            let start = thread_cpu_ms();
            let table = MappedTable::open(&path).unwrap();
            verify_ms.push(thread_cpu_ms() - start);
            let mapped_count = table.count(text);
            mapped_ms.push(thread_cpu_ms() - start);
            assert_eq!(built_count, mapped_count);
        }
        let median = |values: &mut Vec<f64>| {
            values.sort_by(f64::total_cmp);
            values[values.len() / 2]
        };
        let _ = std::io::Write::write_all(
            &mut std::io::stdout(),
            format!(
                "thread CPU, median of {rounds}: Built (cl100k_base + first count) {:.2} ms; \
                 Mapped (open + verify) {:.2} ms, (open + verify + first count) {:.2} ms\n",
                median(&mut built_ms),
                median(&mut verify_ms),
                median(&mut mapped_ms),
            )
            .as_bytes(),
        );
    }

    // ── The write claim ──────────────────────────────────────────────────────────────────────

    /// `println!` for the evidence lines these tests print, which the crate's `print_stdout` lint
    /// otherwise refuses.
    macro_rules! say {
        ($($arg:tt)*) => {{
            #[allow(clippy::print_stdout)]
            {
                println!($($arg)*);
            }
        }};
    }

    const PROBE: &str = "Count me: <|endoftext|> it's 12345 tokens? 日本語 👋🏽 \r\n  trailing  ";

    const LAUNCH: &str = "token_table::tests::a_launch_writes_the_table_inner";

    /// `<home>/.murmur/token_tables/cl100k-<digest16>.bin` of a scratch `HOME`.
    fn scratch_table(home: &Path) -> PathBuf {
        shared_table_path(&home.join(".murmur"))
    }

    /// Creates `<home>/.murmur/token_tables/` at mode `0700`, as staging would, and returns it.
    fn token_tables_dir(home: &Path) -> PathBuf {
        let dir = scratch_table(home).parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&dir).unwrap();
        for held in [dir.parent().unwrap(), dir.as_path()] {
            std::fs::set_permissions(held, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        dir
    }

    /// Counts the renames onto one name in a directory, from an inotify watch made before the
    /// writers start.
    ///
    /// The kernel merges an event identical to the last unread one, cookie aside, so unread
    /// `IN_MOVED_TO` events of the same name collapse into one. Watching `IN_MOVED_FROM` too puts
    /// each staged file's own name between them: every rename queues its `FROM` and `TO` under
    /// the directory's lock, so no two `TO` events are adjacent.
    #[cfg(target_os = "linux")]
    struct RenameWatch {
        fd: std::os::fd::OwnedFd,
    }

    #[cfg(target_os = "linux")]
    impl RenameWatch {
        fn on(dir: &Path) -> Self {
            use rustix::fs::inotify;
            let fd = inotify::init(inotify::CreateFlags::NONBLOCK | inotify::CreateFlags::CLOEXEC)
                .unwrap();
            inotify::add_watch(
                &fd,
                dir,
                inotify::WatchFlags::MOVED_FROM | inotify::WatchFlags::MOVED_TO,
            )
            .unwrap();
            Self { fd }
        }

        /// How many `IN_MOVED_TO` events named `name` arrived since the watch was made, or
        /// since the last call.
        fn renames_onto(&self, name: &std::ffi::OsStr) -> usize {
            use std::os::unix::ffi::OsStrExt;
            let mut buf = [std::mem::MaybeUninit::<u8>::uninit(); 4096];
            let mut reader = rustix::fs::inotify::Reader::new(&self.fd, &mut buf);
            let mut renames = 0;
            loop {
                match reader.next() {
                    Ok(event) => {
                        if event
                            .events()
                            .contains(rustix::fs::inotify::ReadFlags::MOVED_TO)
                            && event
                                .file_name()
                                .is_some_and(|file| file.to_bytes() == name.as_bytes())
                        {
                            renames += 1;
                        }
                    }
                    Err(rustix::io::Errno::AGAIN) => return renames,
                    Err(errno) => panic!("reading inotify events: {errno}"),
                }
            }
        }
    }

    /// Runs `test` in a scratch-HOME child to the end and returns its stdout.
    fn run_child(test: &str, home: &Path) -> String {
        crate::murmur_home::finish_with_home(
            test,
            crate::murmur_home::spawn_with_home(test, home, &[]),
        )
    }

    /// What follows `table write outcome: ` in a launch child's stdout; the test harness may print
    /// the test's name before it on the same line.
    fn outcome_line(stdout: &str) -> &str {
        stdout
            .lines()
            .find_map(|line| {
                line.split_once("table write outcome: ")
                    .map(|(_, rest)| rest)
            })
            .unwrap_or_else(|| panic!("no outcome line in\n{stdout}"))
    }

    /// What follows `table source: ` in a launch child's stdout.
    fn source_line(stdout: &str) -> &str {
        stdout
            .lines()
            .find_map(|line| line.split_once("table source: ").map(|(_, rest)| rest))
            .unwrap_or_else(|| panic!("no source line in\n{stdout}"))
    }

    /// Waits up to 60 s for `path` to exist.
    fn wait_for_file(path: &Path) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !path.exists() {
            assert!(
                Instant::now() < deadline,
                "{} did not appear within 60 s",
                path.display()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The entries of `dir` other than the table, which a finished write leaves none of.
    #[cfg(target_os = "linux")]
    fn leftovers(dir: &Path) -> Vec<String> {
        let table = scratch_table(Path::new("/"));
        let table_name = table.file_name().unwrap();
        std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .filter(|name| name != table_name)
            .map(|name| name.to_string_lossy().into_owned())
            .collect()
    }

    /// The table at `path` verifies, has the pinned digest, is `0600` in a `0700` directory.
    fn assert_verified(path: &Path) {
        assert!(
            MappedTable::open(path).is_ok(),
            "{} does not verify",
            path.display()
        );
        assert_eq!(
            murmur_artifact::sha256_hex(&std::fs::read(path).unwrap()),
            CL100K_TABLE_SHA256
        );
        assert_eq!(crate::murmur_home::mode_of(path), 0o600);
        assert_eq!(crate::murmur_home::mode_of(path.parent().unwrap()), 0o700);
    }

    /// Writes a lock naming this test process, which is live while the test runs.
    fn write_own_lock(table: &Path) -> PathBuf {
        use std::os::unix::fs::OpenOptionsExt;
        let lock = lock_path(table);
        let pid = std::process::id();
        let start = crate::running::process_start_token(pid).unwrap();
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&lock)
            .unwrap();
        std::io::Write::write_all(&mut file, format!("pid {pid}\nstart {start}\n").as_bytes())
            .unwrap();
        lock
    }

    /// One launch that needs counts: staging's background build, an exact first count, then the
    /// `cl100k-write` thread's outcome and the counter's source, printed for the parent. Under
    /// [`WRITE_GATE_ENV`], starts only once `$HOME/go` exists.
    #[test]
    #[ignore = "run by the write-claim tests under a scratch HOME"]
    fn a_launch_writes_the_table_inner() {
        if !crate::murmur_home::in_scratch_home() {
            return;
        }
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        if std::env::var_os(WRITE_GATE_ENV).is_some() {
            wait_for_file(&home.join("go"));
        }
        crate::agent::build_token_tables_in_background();
        assert_eq!(crate::agent::count_tokens(PROBE), tiktoken_count(PROBE));
        crate::agent::join_table_write();
        say!(
            "table write outcome: {:?}",
            crate::agent::table_write_outcome()
        );
        say!("table source: {:?}", crate::agent::token_table_source());
    }

    /// Five launches on a host with no table, each built in process and released to claim in the
    /// same instant, rename the table into place exactly once.
    #[cfg(target_os = "linux")]
    #[test]
    fn simultaneous_launches_write_the_table_once() {
        let home = tempfile::tempdir().unwrap();
        let table = scratch_table(home.path());
        let dir = token_tables_dir(home.path());
        let watch = RenameWatch::on(&dir);
        let gate = home.path().join("gate");
        let children: Vec<_> = (0..5)
            .map(|_| {
                crate::murmur_home::spawn_with_home(
                    LAUNCH,
                    home.path(),
                    &[(WRITE_GATE_ENV, gate.as_os_str())],
                )
            })
            .collect();
        std::fs::write(home.path().join("go"), b"").unwrap();
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            let ready = std::fs::read_dir(home.path())
                .unwrap()
                .filter(|entry| {
                    entry
                        .as_ref()
                        .unwrap()
                        .file_name()
                        .to_string_lossy()
                        .starts_with("gate.ready.")
                })
                .count();
            if ready == 5 {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "only {ready} of 5 launches reached the gate"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        std::fs::write(&gate, b"").unwrap();
        let outcomes: Vec<(u32, String)> = children
            .into_iter()
            .map(|child| {
                let pid = child.id();
                let stdout = crate::murmur_home::finish_with_home(LAUNCH, child);
                (pid, outcome_line(&stdout).to_string())
            })
            .collect();
        let renames = watch.renames_onto(table.file_name().unwrap());
        say!("renames onto {}: {renames}", table.display());
        for (pid, outcome) in &outcomes {
            say!("child {pid}: table write outcome: {outcome}");
        }
        assert_eq!(
            renames, 1,
            "the table was renamed into place {renames} times"
        );
        let writers: Vec<u32> = outcomes
            .iter()
            .filter(|(_, outcome)| outcome == "Some(Ok(Written))")
            .map(|(pid, _)| *pid)
            .collect();
        assert_eq!(writers.len(), 1, "{outcomes:?}");
        let left_to_writer = format!("Some(Ok(LeftToOwner {{ pid: {} }}))", writers[0]);
        for (_, outcome) in &outcomes {
            assert!(
                outcome == "Some(Ok(Written))"
                    || *outcome == left_to_writer
                    || outcome == "Some(Ok(AlreadyPresent))",
                "{outcomes:?}"
            );
        }
        for (program, argument) in [("ls", dir.as_path()), ("sha256sum", table.as_path())] {
            let listed = std::process::Command::new(program)
                .args((program == "ls").then_some("-la"))
                .arg(argument)
                .output()
                .unwrap();
            say!(
                "$ {program} {}\n{}",
                argument.display(),
                String::from_utf8_lossy(&listed.stdout)
            );
        }
        assert_verified(&table);
        assert_eq!(leftovers(&dir), Vec::<String>::new());
    }

    /// A writer killed between staging and renaming leaves its lock and staged file; the next
    /// launch takes the lock over, removes the staged file and writes the table once.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_writer_killed_mid_write_is_recovered() {
        let home = tempfile::tempdir().unwrap();
        let table = scratch_table(home.path());
        let dir = token_tables_dir(home.path());
        let watch = RenameWatch::on(&dir);
        let paused = home.path().join("paused");
        let mut writer = crate::murmur_home::spawn_with_home(
            LAUNCH,
            home.path(),
            &[(WRITE_PAUSE_ENV, paused.as_os_str())],
        );
        wait_for_file(&paused);
        let lock = std::fs::read_to_string(lock_path(&table)).unwrap();
        assert_eq!(
            lock.lines().next(),
            Some(format!("pid {}", writer.id()).as_str()),
            "{lock}"
        );
        let staged = format!(
            ".{}.{}.",
            table.file_name().unwrap().to_string_lossy(),
            writer.id()
        );
        let staged_files: Vec<String> = leftovers(&dir)
            .into_iter()
            .filter(|name| name.starts_with(&staged) && name.ends_with(".tmp"))
            .collect();
        assert_eq!(staged_files.len(), 1, "{:?}", leftovers(&dir));
        assert!(!table.exists());
        writer.kill().unwrap();
        writer.wait().unwrap();

        let stdout = run_child(LAUNCH, home.path());
        let renames = watch.renames_onto(table.file_name().unwrap());
        say!("renames onto {}: {renames}", table.display());
        say!(
            "second launch: table write outcome: {}",
            outcome_line(&stdout)
        );
        assert_eq!(outcome_line(&stdout), "Some(Ok(Written))");
        assert_eq!(renames, 1);
        assert_verified(&table);
        assert_eq!(leftovers(&dir), Vec::<String>::new());
    }

    /// A lock a live process holds, fresh, is left alone: the launch counts with its own tables
    /// and writes nothing.
    #[test]
    fn a_live_claim_is_left_to_its_owner() {
        use std::os::unix::fs::MetadataExt;
        let home = tempfile::tempdir().unwrap();
        let table = scratch_table(home.path());
        token_tables_dir(home.path());
        let lock = write_own_lock(&table);
        let (bytes, ino) = (
            std::fs::read(&lock).unwrap(),
            std::fs::metadata(&lock).unwrap().ino(),
        );
        let stdout = run_child(LAUNCH, home.path());
        say!("table write outcome: {}", outcome_line(&stdout));
        assert_eq!(
            outcome_line(&stdout),
            format!("Some(Ok(LeftToOwner {{ pid: {} }}))", std::process::id())
        );
        assert_eq!(source_line(&stdout), "Some(Built)");
        assert!(!table.exists());
        assert_eq!(std::fs::read(&lock).unwrap(), bytes);
        assert_eq!(std::fs::metadata(&lock).unwrap().ino(), ino);
    }

    /// A lock older than [`LOCK_EXPIRY`] is taken over whatever its owner.
    #[test]
    fn an_expired_claim_is_taken_over() {
        let home = tempfile::tempdir().unwrap();
        let table = scratch_table(home.path());
        token_tables_dir(home.path());
        let lock = write_own_lock(&table);
        std::fs::OpenOptions::new()
            .write(true)
            .open(&lock)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - Duration::from_secs(61))
            .unwrap();
        let stdout = run_child(LAUNCH, home.path());
        say!("table write outcome: {}", outcome_line(&stdout));
        assert_eq!(outcome_line(&stdout), "Some(Ok(Written))");
        assert_verified(&table);
        assert!(std::fs::symlink_metadata(&lock).is_err());
    }

    /// A symlink at the lock path is never followed: it is removed as stale and the file it
    /// points at keeps its bytes, mode and inode.
    #[test]
    fn a_symlinked_claim_is_never_followed() {
        use std::os::unix::fs::MetadataExt;
        let home = tempfile::tempdir().unwrap();
        let table = scratch_table(home.path());
        token_tables_dir(home.path());
        let outside = home.path().join("outside.txt");
        std::fs::write(&outside, b"not a lock\n").unwrap();
        std::fs::set_permissions(&outside, std::fs::Permissions::from_mode(0o644)).unwrap();
        let ino = std::fs::metadata(&outside).unwrap().ino();
        let lock = lock_path(&table);
        std::os::unix::fs::symlink(&outside, &lock).unwrap();

        let stdout = run_child(LAUNCH, home.path());
        say!("table write outcome: {}", outcome_line(&stdout));
        assert_eq!(outcome_line(&stdout), "Some(Ok(Written))");
        assert_eq!(std::fs::read(&outside).unwrap(), b"not a lock\n");
        assert_eq!(crate::murmur_home::mode_of(&outside), 0o644);
        assert_eq!(std::fs::metadata(&outside).unwrap().ino(), ino);
        assert!(std::fs::symlink_metadata(&lock).is_err());
        assert_verified(&table);
    }

    /// `ensure_shared_table`, as `mur install` and `mur precompile` call it, waits for the file
    /// another live claim holder writes instead of writing a second one.
    #[cfg(target_os = "linux")]
    #[test]
    fn ensure_waits_for_another_writer() {
        let home = tempfile::tempdir().unwrap();
        let table = scratch_table(home.path());
        let dir = token_tables_dir(home.path());
        let watch = RenameWatch::on(&dir);
        write_own_lock(&table);
        let stdout = run_child(
            "token_table::tests::ensure_waits_for_another_writer_inner",
            home.path(),
        );
        say!("{stdout}");
        let renames = watch.renames_onto(table.file_name().unwrap());
        say!("renames onto {}: {renames}", table.display());
        assert_eq!(renames, 1);
        assert_verified(&table);
        assert_eq!(leftovers(&dir), Vec::<String>::new());
    }

    #[test]
    #[ignore = "run by ensure_waits_for_another_writer under a scratch HOME"]
    fn ensure_waits_for_another_writer_inner() {
        if !crate::murmur_home::in_scratch_home() {
            return;
        }
        let table = launch_table_path().unwrap();
        let stand_in = {
            let table = table.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                write_shared_table(
                    &table,
                    &table_bytes_from(&tiktoken_rs::cl100k_base().unwrap()),
                )
                .unwrap();
                std::fs::remove_file(lock_path(&table)).unwrap();
            })
        };
        let started = Instant::now();
        assert_eq!(ensure_shared_table(), Ok(TableEnsured::AlreadyPresent));
        say!(
            "ensure_shared_table returned AlreadyPresent after {:?}",
            started.elapsed()
        );
        stand_in.join().unwrap();
    }

    /// A launch that left the write to another process keeps counting with its own tables after
    /// that process's file appears: a process never swaps its counter.
    #[test]
    fn a_loser_keeps_its_built_counter() {
        let home = tempfile::tempdir().unwrap();
        let table = scratch_table(home.path());
        token_tables_dir(home.path());
        let lock = write_own_lock(&table);
        let test = "token_table::tests::a_loser_keeps_its_built_counter_inner";
        let child = crate::murmur_home::spawn_with_home(test, home.path(), &[]);
        wait_for_file(&home.path().join("lost"));
        write_shared_table(&table, table_bytes()).unwrap();
        std::fs::remove_file(&lock).unwrap();
        std::fs::write(home.path().join("written"), b"").unwrap();
        let stdout = crate::murmur_home::finish_with_home(test, child);
        say!("{stdout}");
        assert_eq!(
            outcome_line(&stdout),
            format!("Some(Ok(LeftToOwner {{ pid: {} }}))", std::process::id())
        );
    }

    #[test]
    #[ignore = "run by a_loser_keeps_its_built_counter under a scratch HOME"]
    fn a_loser_keeps_its_built_counter_inner() {
        use crate::token_table::TableSource;
        if !crate::murmur_home::in_scratch_home() {
            return;
        }
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        crate::agent::build_token_tables_in_background();
        assert_eq!(crate::agent::count_tokens(PROBE), tiktoken_count(PROBE));
        // A loser's session end waits only for its own claim attempt, never for the owner.
        let started = Instant::now();
        crate::agent::finish_owned_table_write(crate::agent::TABLE_WRITE_FINISH_BOUND);
        let waited = started.elapsed();
        say!("a loser's finish_owned_table_write returned after {waited:?}");
        assert!(waited < Duration::from_millis(500), "{waited:?}");
        say!(
            "table write outcome: {:?}",
            crate::agent::table_write_outcome()
        );
        crate::agent::join_table_write();
        std::fs::write(home.join("lost"), b"").unwrap();
        wait_for_file(&home.join("written"));
        assert!(MappedTable::open(&launch_table_path().unwrap()).is_ok());
        for text in [PROBE, "after the file appeared", "<|endoftext|> again"] {
            assert_eq!(crate::agent::count_tokens(text), tiktoken_count(text));
        }
        assert_eq!(crate::agent::token_table_source(), Some(TableSource::Built));
        say!("table source after the file appeared: Some(Built)");
    }

    /// The process that holds the claim does not return from the end of its session until its
    /// write is done: the table is in place and the lock gone the moment
    /// [`crate::agent::finish_owned_table_write`] returns, with no join of the write thread.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_owned_write_is_finished_before_the_session_returns() {
        let home = tempfile::tempdir().unwrap();
        let table = scratch_table(home.path());
        let dir = token_tables_dir(home.path());
        let watch = RenameWatch::on(&dir);
        let gate = home.path().join("gate");
        let test =
            "token_table::tests::an_owned_write_is_finished_before_the_session_returns_inner";
        let stdout = crate::murmur_home::finish_with_home(
            test,
            crate::murmur_home::spawn_with_home(
                test,
                home.path(),
                &[(WRITE_GATE_ENV, gate.as_os_str())],
            ),
        );
        say!("{stdout}");
        assert_eq!(outcome_line(&stdout), "Some(Ok(Written))");
        let renames = watch.renames_onto(table.file_name().unwrap());
        say!("renames onto {}: {renames}", table.display());
        assert_eq!(renames, 1);
        assert_verified(&table);
        assert_eq!(leftovers(&dir), Vec::<String>::new());
    }

    /// Holds the write thread at [`WRITE_GATE_ENV`] for 300 ms after the count, so the session's
    /// end finds it before its claim, then checks the table and lock as soon as the wait returns.
    #[test]
    #[ignore = "run by an_owned_write_is_finished_before_the_session_returns under a scratch HOME"]
    fn an_owned_write_is_finished_before_the_session_returns_inner() {
        if !crate::murmur_home::in_scratch_home() {
            return;
        }
        let table = launch_table_path().unwrap();
        let gate = PathBuf::from(std::env::var_os(WRITE_GATE_ENV).unwrap());
        crate::agent::build_token_tables_in_background();
        assert_eq!(crate::agent::count_tokens(PROBE), tiktoken_count(PROBE));
        let opener = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            std::fs::write(gate, b"").unwrap();
        });
        let started = Instant::now();
        crate::agent::finish_owned_table_write(crate::agent::TABLE_WRITE_FINISH_BOUND);
        let waited = started.elapsed();
        say!("the owner's finish_owned_table_write returned after {waited:?}");
        assert!(waited >= Duration::from_millis(300), "{waited:?}");
        assert!(
            waited < crate::agent::TABLE_WRITE_FINISH_BOUND,
            "{waited:?}"
        );
        assert!(MappedTable::open(&table).is_ok());
        assert!(std::fs::symlink_metadata(lock_path(&table)).is_err());
        say!(
            "table write outcome: {:?}",
            crate::agent::table_write_outcome()
        );
        opener.join().unwrap();
        crate::agent::join_table_write();
    }

    #[test]
    fn lock_contents_parse() {
        assert_eq!(
            LockContents::parse("pid 12\nstart 345\n"),
            LockContents::Complete {
                pid: 12,
                start: "345".to_string()
            }
        );
        assert_eq!(
            LockContents::parse(""),
            LockContents::Incomplete { pid: None }
        );
        assert_eq!(
            LockContents::parse("pid 1"),
            LockContents::Incomplete { pid: None }
        );
        assert_eq!(
            LockContents::parse("pid 12\nstart 3"),
            LockContents::Incomplete { pid: Some(12) }
        );
        assert_eq!(
            LockContents::parse("pid x\nstart 3\n"),
            LockContents::Malformed
        );
        assert_eq!(
            LockContents::parse("pid 1\nstart 3\nmore"),
            LockContents::Malformed
        );
        assert_eq!(
            LockContents::parse("pid 1\nstart \n"),
            LockContents::Malformed
        );
        assert_eq!(
            lock_path(Path::new("/h/token_tables/cl100k-5935da441251caa2.bin")),
            PathBuf::from("/h/token_tables/cl100k-5935da441251caa2.bin.lock")
        );
    }

    /// Every entry of `dir`, with its size, sorted by name: no exception for the table.
    fn entries_with_sizes(dir: &Path) -> Vec<(String, u64)> {
        let mut entries: Vec<(String, u64)> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                (entry.file_name().to_string_lossy().into_owned(), size)
            })
            .collect();
        entries.sort();
        entries
    }

    /// What follows `prefix` in a child's stdout.
    fn line_after<'a>(stdout: &'a str, prefix: &str) -> &'a str {
        stdout
            .lines()
            .find_map(|line| line.split_once(prefix).map(|(_, rest)| rest))
            .unwrap_or_else(|| panic!("no `{prefix}` line in\n{stdout}"))
    }

    /// A staged file name for the table at `table`, as `StagedRewrite` names one for `pid`.
    fn staged_name(table: &Path, pid: u32) -> String {
        format!(
            ".{}.{pid}.{}.tmp",
            table.file_name().unwrap().to_string_lossy(),
            uuid::Uuid::now_v7().simple()
        )
    }

    /// The pid of a process that has exited and been reaped.
    fn dead_pid() -> u32 {
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        pid
    }

    /// A `sleep 60` child, killed on drop.
    struct Sleeper(std::process::Child);

    impl Drop for Sleeper {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// Whether this test runs as root, for which `access(2)` reports a `0500` directory writable.
    fn as_root(test: &str) -> bool {
        let root = crate::murmur_home::current_euid() == 0;
        if root {
            say!("{test}: skipped, euid 0 can write a 0500 directory");
        }
        root
    }

    /// A write that fails partway, here at a 1 MiB file size limit, removes its staged file: the
    /// table write, `ensure_shared_table` and `write_private_file` all leave nothing behind.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_failed_write_leaves_no_staged_file() {
        let home = tempfile::tempdir().unwrap();
        let dir = token_tables_dir(home.path());
        let stdout = run_child(
            "token_table::tests::a_failed_write_leaves_no_staged_file_inner",
            home.path(),
        );
        for prefix in [
            "write_shared_table_once: ",
            "ensure_shared_table: ",
            "write_private_file: ",
            "token_tables/ after three failed writes: ",
        ] {
            say!("{prefix}{}", line_after(&stdout, prefix));
        }
        assert_eq!(entries_with_sizes(&dir), Vec::<(String, u64)>::new());
    }

    /// Caps this process's file size at 1 MiB, with `SIGXFSZ` ignored so a write past it fails
    /// with `EFBIG`; process-wide, which is why it runs only in this re-executed child.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "run by a_failed_write_leaves_no_staged_file under a scratch HOME"]
    #[allow(unsafe_code)]
    fn a_failed_write_leaves_no_staged_file_inner() {
        if !crate::murmur_home::in_scratch_home() {
            return;
        }
        // SAFETY: `SIG_IGN` installs no handler code, and this child runs only this test.
        unsafe {
            libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
        }
        rustix::process::setrlimit(
            rustix::process::Resource::Fsize,
            rustix::process::Rlimit {
                current: Some(1 << 20),
                maximum: Some(1 << 20),
            },
        )
        .unwrap();
        let path = launch_table_path().unwrap();
        let dir = path.parent().unwrap().to_path_buf();
        let none = Vec::<(String, u64)>::new();

        let err = write_shared_table_once(&path, || table_bytes().to_vec()).unwrap_err();
        say!("write_shared_table_once: Err({err})");
        assert!(err.contains("File too large"), "{err}");
        assert_eq!(
            entries_with_sizes(&dir),
            none,
            "after write_shared_table_once"
        );

        let err = ensure_shared_table().unwrap_err();
        say!("ensure_shared_table: Err({err})");
        assert!(
            err.starts_with("could not write the shared token table at"),
            "{err}"
        );
        assert_eq!(entries_with_sizes(&dir), none, "after ensure_shared_table");

        let err = crate::murmur_home::write_private_file(&dir.join("big"), &vec![0u8; 2 << 20])
            .unwrap_err();
        say!("write_private_file: Err({err})");
        assert_eq!(entries_with_sizes(&dir), none, "after write_private_file");
        say!(
            "token_tables/ after three failed writes: {:?}",
            entries_with_sizes(&dir)
        );
    }

    /// A panic between staging and renaming unwinds through the writer's guards: no staged file,
    /// no lock and no table remain.
    #[test]
    fn a_panicking_writer_leaves_no_staged_file() {
        let home = tempfile::tempdir().unwrap();
        let dir = token_tables_dir(home.path());
        let test = "token_table::tests::a_panicking_writer_leaves_no_staged_file_inner";
        let stdout = crate::murmur_home::finish_with_home(
            test,
            crate::murmur_home::spawn_with_home(
                test,
                home.path(),
                &[(WRITE_PANIC_ENV, std::ffi::OsStr::new("1"))],
            ),
        );
        say!(
            "writer unwound: {}",
            line_after(&stdout, "writer unwound: ")
        );
        let left = entries_with_sizes(&dir);
        say!("token_tables/ after the panic: {left:?}");
        assert_eq!(left, Vec::<(String, u64)>::new());
    }

    #[test]
    #[ignore = "run by a_panicking_writer_leaves_no_staged_file under a scratch HOME"]
    fn a_panicking_writer_leaves_no_staged_file_inner() {
        if !crate::murmur_home::in_scratch_home() {
            return;
        }
        let path = launch_table_path().unwrap();
        let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            write_shared_table_once(&path, || table_bytes().to_vec())
        }));
        let message = unwound
            .as_ref()
            .err()
            .and_then(|payload| payload.downcast_ref::<String>().cloned());
        say!("writer unwound: {message:?}");
        assert!(unwound.is_err(), "the writer returned {unwound:?}");
    }

    /// A process that returns while its `cl100k-write` thread is between staging and renaming
    /// removes the staged file on the way out, as `launch_session_handling_sigterm` does; the
    /// lock it leaves is taken over by the next launch, which writes the table.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_exit_mid_write_removes_the_staged_table() {
        let home = tempfile::tempdir().unwrap();
        let table = scratch_table(home.path());
        let dir = token_tables_dir(home.path());
        let paused = home.path().join("paused");
        let test = "token_table::tests::an_exit_mid_write_removes_the_staged_table_inner";
        let child = crate::murmur_home::spawn_with_home(
            test,
            home.path(),
            &[(WRITE_PAUSE_ENV, paused.as_os_str())],
        );
        wait_for_file(&paused);
        let staged_prefix = format!(
            ".{}.{}.",
            table.file_name().unwrap().to_string_lossy(),
            child.id()
        );
        let staged_while_paused: Vec<String> = leftovers(&dir)
            .into_iter()
            .filter(|name| name.starts_with(&staged_prefix) && name.ends_with(".tmp"))
            .collect();
        say!("staged while paused: {staged_while_paused:?}");
        assert_eq!(staged_while_paused.len(), 1, "{:?}", leftovers(&dir));
        std::fs::write(home.path().join("go"), b"").unwrap();
        let stdout = crate::murmur_home::finish_with_home(test, child);
        say!(
            "{}",
            line_after(&stdout, "removed the unfinished staged table")
        );
        let after_exit = leftovers(&dir);
        say!("token_tables/ after the exit: {after_exit:?}");
        assert!(
            after_exit.iter().all(|name| !name.ends_with(".tmp")),
            "{after_exit:?}"
        );
        assert!(!table.exists());

        let stdout = run_child(LAUNCH, home.path());
        say!(
            "next launch: table write outcome: {}",
            outcome_line(&stdout)
        );
        assert_eq!(outcome_line(&stdout), "Some(Ok(Written))");
        assert_verified(&table);
        assert_eq!(leftovers(&dir), Vec::<String>::new());
    }

    /// Counts, waits for the write to pause before its rename and for the parent's `go`, then
    /// removes the unfinished staged file from the main thread and returns with the write thread
    /// still asleep.
    #[test]
    #[ignore = "run by an_exit_mid_write_removes_the_staged_table under a scratch HOME"]
    fn an_exit_mid_write_removes_the_staged_table_inner() {
        if !crate::murmur_home::in_scratch_home() {
            return;
        }
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        let paused = PathBuf::from(std::env::var_os(WRITE_PAUSE_ENV).unwrap());
        crate::agent::build_token_tables_in_background();
        assert_eq!(crate::agent::count_tokens(PROBE), tiktoken_count(PROBE));
        wait_for_file(&paused);
        wait_for_file(&home.join("go"));
        remove_unfinished_staged_table();
        let table = launch_table_path().unwrap();
        let staged: Vec<String> = std::fs::read_dir(table.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".tmp"))
            .collect();
        say!("removed the unfinished staged table; staged files left: {staged:?}");
        assert!(staged.is_empty(), "{staged:?}");
    }

    /// A staged file whose process is gone, or which is more than an hour old, is removed by the
    /// next write and by `ensure_shared_table` finding the table present; a fresh staged file of
    /// a live process and an unrelated file are kept.
    #[test]
    fn stale_staged_files_are_removed_and_live_ones_kept() {
        use std::os::unix::fs::OpenOptionsExt;
        let home = tempfile::tempdir().unwrap();
        let table = scratch_table(home.path());
        let dir = token_tables_dir(home.path());
        let plant = |name: &str| {
            let path = dir.join(name);
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)
                .unwrap();
            path
        };
        let sleeper = Sleeper(
            std::process::Command::new("sleep")
                .arg("60")
                .spawn()
                .unwrap(),
        );
        let live = sleeper.0.id();
        let dead_file = plant(&staged_name(&table, dead_pid()));
        let live_file = plant(&staged_name(&table, live));
        let aged_file = plant(&staged_name(&table, live));
        std::fs::OpenOptions::new()
            .write(true)
            .open(&aged_file)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - Duration::from_secs(2 * 3600))
            .unwrap();
        let notes = plant("notes.txt");

        assert_eq!(
            write_shared_table_once(&table, || table_bytes().to_vec()),
            Ok(SharedWrite::Written)
        );
        say!(
            "after the write: {:?}",
            entries_with_sizes(&dir)
                .into_iter()
                .map(|(name, _)| name)
                .collect::<Vec<_>>()
        );
        assert!(!dead_file.exists(), "a dead writer's staged file was kept");
        assert!(!aged_file.exists(), "a two-hour-old staged file was kept");
        assert!(
            live_file.exists(),
            "a live writer's staged file was removed"
        );
        assert!(notes.exists());
        assert_verified(&table);

        std::fs::remove_file(&table).unwrap();
        let first_dead = plant(&staged_name(&table, dead_pid()));
        let stdout = run_child(
            "token_table::tests::stale_staged_files_are_removed_and_live_ones_kept_inner",
            home.path(),
        );
        say!("first ensure: {}", line_after(&stdout, "first ensure: "));
        say!("second ensure: {}", line_after(&stdout, "second ensure: "));
        assert!(!first_dead.exists());
        assert!(
            live_file.exists(),
            "a live writer's staged file was removed"
        );
        assert!(notes.exists());
        assert_verified(&table);
        drop(sleeper);
    }

    /// The first `ensure_shared_table` writes the table; a dead writer's staged file planted
    /// after it is removed by the second, which finds the table present.
    #[test]
    #[ignore = "run by stale_staged_files_are_removed_and_live_ones_kept under a scratch HOME"]
    fn stale_staged_files_are_removed_and_live_ones_kept_inner() {
        if !crate::murmur_home::in_scratch_home() {
            return;
        }
        let table = launch_table_path().unwrap();
        let first = ensure_shared_table();
        say!("first ensure: {first:?}");
        assert_eq!(first, Ok(TableEnsured::Written));
        let planted = table
            .parent()
            .unwrap()
            .join(staged_name(&table, dead_pid()));
        std::fs::write(&planted, b"partial").unwrap();
        std::fs::set_permissions(&planted, std::fs::Permissions::from_mode(0o600)).unwrap();
        let second = ensure_shared_table();
        say!(
            "second ensure: {second:?}, dead writer's staged file planted after the write \
             still there: {}",
            planted.exists()
        );
        assert_eq!(second, Ok(TableEnsured::AlreadyPresent));
        assert!(!planted.exists());
    }

    /// A launch whose `token_tables/` is `0500` counts with tables it builds, writes nothing,
    /// notes the failure once, and leaves the directory `0500` and empty.
    #[test]
    fn a_read_only_token_tables_directory_is_left_read_only() {
        let test = "a_read_only_token_tables_directory_is_left_read_only";
        if as_root(test) {
            return;
        }
        let home = tempfile::tempdir().unwrap();
        let dir = token_tables_dir(home.path());
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        let result = std::panic::catch_unwind(|| {
            run_child(
                "token_table::tests::a_read_only_token_tables_directory_is_left_read_only_inner",
                home.path(),
            )
        });
        let mode = crate::murmur_home::mode_of(&dir);
        let left = entries_with_sizes(&dir);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let stdout = result.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        let (outcome, source) = (outcome_line(&stdout), source_line(&stdout));
        let (first, second) = (
            line_after(&stdout, "first take: "),
            line_after(&stdout, "second take: "),
        );
        say!("table write outcome: {outcome}");
        say!("table source: {source}");
        say!("first take: {first}");
        say!("second take: {second}");
        say!("token_tables/ mode {mode:o}, entries {left:?}");
        assert_eq!(outcome, "None");
        assert_eq!(source, "Some(Built)");
        assert!(first.starts_with("Some("), "{first}");
        assert!(first.contains("cannot be written"), "{first}");
        assert!(first.contains("left as it is"), "{first}");
        assert_eq!(second, "None");
        assert_eq!(mode, 0o500);
        assert_eq!(left, Vec::<(String, u64)>::new());
    }

    #[test]
    #[ignore = "run by a_read_only_token_tables_directory_is_left_read_only under a scratch HOME"]
    fn a_read_only_token_tables_directory_is_left_read_only_inner() {
        if !crate::murmur_home::in_scratch_home() {
            return;
        }
        crate::agent::build_token_tables_in_background();
        assert_eq!(crate::agent::count_tokens(PROBE), tiktoken_count(PROBE));
        crate::agent::join_table_write();
        say!(
            "table write outcome: {:?}",
            crate::agent::table_write_outcome()
        );
        say!("table source: {:?}", crate::agent::token_table_source());
        say!("first take: {:?}", take_write_failure());
        say!("second take: {:?}", take_write_failure());
    }

    /// `prepare_table_dir`, through the table write, creates a missing `token_tables/` at `0700`
    /// and never changes the mode of one that exists: a `0700` one is written into, a `0750` one
    /// and a symlinked one are refused and left exactly as they were.
    #[test]
    fn an_existing_token_tables_mode_is_never_changed() {
        let write = |table: &Path| write_shared_table_once(table, || table_bytes().to_vec());

        // Missing: created at 0700 under umask 022, and written.
        let home = tempfile::tempdir().unwrap();
        let table = shared_table_path(home.path());
        let previous = rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o022));
        let written = write(&table);
        rustix::process::umask(previous);
        say!(
            "missing: {written:?}, created at {:o}",
            crate::murmur_home::mode_of(table.parent().unwrap())
        );
        assert_eq!(written, Ok(SharedWrite::Written));
        assert_verified(&table);

        // 0700: stays 0700, and written.
        let home = tempfile::tempdir().unwrap();
        let table = shared_table_path(home.path());
        crate::murmur_home::wide_dir(table.parent().unwrap(), 0o700);
        let written = write(&table);
        say!(
            "0700: {written:?}, mode after {:o}",
            crate::murmur_home::mode_of(table.parent().unwrap())
        );
        assert_eq!(written, Ok(SharedWrite::Written));
        assert_verified(&table);

        // 0750 with a planted file: refused, mode and contents unchanged.
        let home = tempfile::tempdir().unwrap();
        let table = shared_table_path(home.path());
        let dir = table.parent().unwrap();
        std::fs::create_dir(dir).unwrap();
        std::fs::write(dir.join("planted"), b"planted").unwrap();
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o750)).unwrap();
        let refused = write(&table);
        say!("0750: {refused:?}");
        let cause = refused.unwrap_err();
        assert!(cause.contains("left as it is"), "{cause}");
        assert_eq!(crate::murmur_home::mode_of(dir), 0o750);
        assert_eq!(
            entries_with_sizes(dir),
            vec![("planted".to_string(), 7)],
            "the directory was changed"
        );

        // A symlink to a 0700 directory: refused, nothing written through it.
        let home = tempfile::tempdir().unwrap();
        let table = shared_table_path(home.path());
        let real = home.path().join("real");
        crate::murmur_home::wide_dir(&real, 0o700);
        std::os::unix::fs::symlink(&real, table.parent().unwrap()).unwrap();
        let refused = write(&table);
        say!("symlink: {refused:?}");
        assert!(refused.is_err(), "{refused:?}");
        assert!(std::fs::symlink_metadata(table.parent().unwrap())
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(crate::murmur_home::mode_of(&real), 0o700);
        assert_eq!(entries_with_sizes(&real), Vec::<(String, u64)>::new());
    }
}
