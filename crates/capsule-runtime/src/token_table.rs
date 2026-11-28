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

/// Lowercase hex sha256 of `bytes`.
fn sha256_hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    ring::digest::digest(&ring::digest::SHA256, bytes)
        .as_ref()
        .iter()
        .fold(String::with_capacity(64), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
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
        // file and renames it over the path (`write_private_file`), and a rename replaces the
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
        let digest = sha256_hex(bytes);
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
    /// A file that verifies was already there; nothing was written.
    AlreadyPresent,
    /// The file was built and written, and verifies.
    Written,
}

/// Makes sure `~/.murmur/token_tables/` holds a shared table this `mur` trusts: leaves one that
/// verifies, and otherwise builds `cl100k_base`, writes the table by rename and verifies what it
/// wrote. `mur install` and `mur precompile` call it.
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
    if MappedTable::open(&path).is_ok() {
        return Ok(TableEnsured::AlreadyPresent);
    }
    let bpe = tiktoken_rs::cl100k_base()
        .map_err(|err| failed(&path.display(), format!("cl100k_base did not build: {err}")))?;
    write_shared_table(&path, &table_bytes_from(&bpe))
        .map_err(|cause| failed(&path.display(), cause))?;
    Ok(TableEnsured::Written)
}

/// Writes `bytes` to the shared table `path`, creating its `token_tables/` directory owner-only,
/// by staging a new file and renaming it over the path, and confirms the result verifies.
pub(crate) fn write_shared_table(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let dir = path
        .parent()
        .ok_or_else(|| format!("{} has no parent directory", path.display()))?;
    let murmur_home = dir
        .parent()
        .ok_or_else(|| format!("{} has no parent directory", dir.display()))?;
    let name = dir
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(TOKEN_TABLES_DIR);
    crate::murmur_home::private_subdir(murmur_home, name, true, |_| false).ok_or_else(|| {
        format!(
            "{} is not a directory of yours that can be held at mode 0700",
            dir.display()
        )
    })?;
    crate::murmur_home::write_private_file(path, bytes)?;
    MappedTable::open(path)
        .map(drop)
        .map_err(|refusal| refusal.to_string())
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
            format!("{} bytes, sha256 {}\n", bytes.len(), sha256_hex(bytes)).as_bytes(),
        );
    }

    /// Two builds of the table are byte-equal, and the digest is the pinned one.
    #[test]
    fn the_table_digest_is_pinned() {
        let again = table_bytes_from(built());
        assert!(again == table_bytes(), "two builds of the table differ");
        assert_eq!(sha256_hex(&again), CL100K_TABLE_SHA256);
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
    #[allow(unsafe_code)]
    fn thread_cpu_ms() -> f64 {
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: `ts` is a valid, exclusively borrowed timespec for the call's duration.
        unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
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
}
