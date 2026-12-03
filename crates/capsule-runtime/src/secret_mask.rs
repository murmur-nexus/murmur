//! Credential masking: every credential value `mur` knows about is replaced by [`MARKER`] in the
//! text the runtime writes or prints.
//!
//! A value is known once it is registered: each string beneath the global config's
//! `credentials:` key, each resolved `gateway.api_key`, each value a controller injects for a
//! `control.secrets` name, and the host value of each secret-shaped `capabilities.env.allow` name
//! delivered to guests. Values shorter than [`MIN_MASKED_LEN`] bytes are not registered, so a
//! short value that is also an ordinary word leaves prose alone, and masking masked text changes
//! nothing because the marker itself is shorter than any registered value.
//!
//! A registered value matches wherever its bytes occur, inside longer words and URLs included.
//! Any number of `\n` and `\r` bytes between its characters still match, and the whole span,
//! breaks included, becomes one marker; no other separator is tolerated. Overlapping values
//! resolve leftmost-longest. Every byte outside a match is written unchanged, and text holding no
//! registered value comes back borrowed.
//!
//! Masking is applied where text leaves the runtime — records, logs, printed lines, door stream
//! frames, and fenced content the model reads — and never to what is dispatched: tool inputs,
//! guest environments, gateway requests and provider requests carry real values. It is a second
//! line of defence: it does not stop a capsule reading or sending a credential it can reach.
//!
//! The process-wide functions ([`register`], [`mask_text`] and the rest) share one [`SecretMask`].
//! With nothing registered they return their input without taking the lock or scanning.

use std::{
    borrow::Cow,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        OnceLock, RwLock,
    },
};

use aho_corasick::{AhoCorasick, AhoCorasickBuilder, MatchKind};
use murmur_artifact::{is_credential_shaped_env_name, ApiKeyReference};

use crate::types::CapabilityPolicy;

/// What stands where a registered value stood.
pub const MARKER: &str = "[redacted]";

/// The shortest value, in bytes, that is registered and masked. Longer than [`MARKER`], so masking
/// is idempotent.
pub const MIN_MASKED_LEN: usize = 12;

/// The most bytes a [`StreamMasker`] holds back between pushes.
const STREAM_HOLD_CAP: usize = 64 * 1024;

fn is_break(byte: u8) -> bool {
    byte == b'\n' || byte == b'\r'
}

/// A set of registered values and the matchers built over them.
///
/// `Debug` names how many values are held and never a value.
#[derive(Clone, Default)]
pub struct SecretMask {
    /// Each value with its line breaks removed, in registration order.
    values: Vec<Vec<u8>>,
    /// Matches the values in text whose line breaks have been removed.
    plain: Option<AhoCorasick>,
    /// Matches each value's JSON-escaped form in string content whose `\n` and `\r` escapes have
    /// been removed.
    json: Option<AhoCorasick>,
    /// The length of the longest value, in bytes.
    longest: usize,
}

impl std::fmt::Debug for SecretMask {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretMask")
            .field("values", &self.values.len())
            .finish()
    }
}

impl SecretMask {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether no value is registered.
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// Registers `value` for masking. Line breaks inside it are ignored, since any run of them
    /// matches between a value's characters anyway.
    ///
    /// Returns `false` and stores nothing when the value, without its line breaks, is shorter
    /// than [`MIN_MASKED_LEN`] bytes. Registering a value already held is a no-op that returns
    /// `true`.
    pub fn register(&mut self, value: &str) -> bool {
        let stripped: Vec<u8> = value.bytes().filter(|byte| !is_break(*byte)).collect();
        if stripped.len() < MIN_MASKED_LEN {
            return false;
        }
        if self.values.contains(&stripped) {
            return true;
        }
        self.values.push(stripped);
        self.rebuild();
        true
    }

    fn rebuild(&mut self) {
        self.longest = self.values.iter().map(Vec::len).max().unwrap_or(0);
        self.plain = build_matcher(&self.values);
        let escaped: Vec<Vec<u8>> = self
            .values
            .iter()
            .map(|value| json_escaped(value))
            .collect();
        self.json = build_matcher(&escaped);
    }

    /// `text` with every registered value replaced by [`MARKER`].
    pub fn mask_text<'a>(&self, text: &'a str) -> Cow<'a, str> {
        match self.mask_bytes(text.as_bytes()) {
            Cow::Borrowed(_) => Cow::Borrowed(text),
            // Matches are whole UTF-8 values and line breaks are ASCII, so every replaced span
            // starts and ends on a character boundary of valid text.
            Cow::Owned(bytes) => Cow::Owned(
                String::from_utf8(bytes)
                    .unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).into_owned()),
            ),
        }
    }

    /// `bytes` with every registered value replaced by [`MARKER`].
    pub fn mask_bytes<'a>(&self, bytes: &'a [u8]) -> Cow<'a, [u8]> {
        let Some(matcher) = &self.plain else {
            return Cow::Borrowed(bytes);
        };
        let spans = find_spans(matcher, bytes);
        if spans.is_empty() {
            return Cow::Borrowed(bytes);
        }
        Cow::Owned(replace_spans(bytes, &spans))
    }

    /// A JSON line with every registered value replaced by [`MARKER`] inside its string literals
    /// and keys. Each value is searched in its JSON-escaped form, with the escapes `\n` and `\r`
    /// counted as line breaks. Numbers, booleans, `null` and structural characters are never
    /// touched, so a line that parsed before parses after, with its keys in written order.
    pub fn mask_json_line<'a>(&self, line: &'a str) -> Cow<'a, str> {
        let Some(matcher) = &self.json else {
            return Cow::Borrowed(line);
        };
        let bytes = line.as_bytes();
        let mut out: Option<Vec<u8>> = None;
        let mut copied = 0;
        let mut index = 0;
        while index < bytes.len() {
            if bytes[index] != b'"' {
                index += 1;
                continue;
            }
            let content_start = index + 1;
            let content_end = string_content_end(bytes, content_start);
            let content = &bytes[content_start..content_end];
            if let Some(masked) = self.mask_json_string_content(matcher, content) {
                let out = out.get_or_insert_with(|| Vec::with_capacity(bytes.len()));
                out.extend_from_slice(&bytes[copied..content_start]);
                out.extend_from_slice(&masked);
                copied = content_end;
            }
            // Past the closing quote, or at the end of an unterminated literal.
            index = content_end + 1;
        }
        match out {
            None => Cow::Borrowed(line),
            Some(mut out) => {
                out.extend_from_slice(&bytes[copied..]);
                Cow::Owned(
                    String::from_utf8(out)
                        .unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).into_owned()),
                )
            }
        }
    }

    /// The masked form of one string literal's escaped `content`, or `None` when it holds no
    /// registered value.
    fn mask_json_string_content(&self, matcher: &AhoCorasick, content: &[u8]) -> Option<Vec<u8>> {
        // Content without its `\n` and `\r` escapes, each kept byte's offset in `content`, and
        // whether that byte begins an escape sequence or a plain character.
        let mut stripped = Vec::with_capacity(content.len());
        let mut origin = Vec::with_capacity(content.len());
        let mut unit_start = Vec::with_capacity(content.len());
        let mut index = 0;
        while index < content.len() {
            if content[index] == b'\\' && index + 1 < content.len() {
                let escape_len = if content[index + 1] == b'u' { 6 } else { 2 };
                if matches!(content[index + 1], b'n' | b'r') {
                    index += 2;
                    continue;
                }
                let end = (index + escape_len).min(content.len());
                for (offset, byte) in content[index..end].iter().enumerate() {
                    stripped.push(*byte);
                    origin.push(index + offset);
                    unit_start.push(offset == 0);
                }
                index = end;
            } else {
                stripped.push(content[index]);
                origin.push(index);
                unit_start.push(true);
                index += 1;
            }
        }
        let mut spans = Vec::new();
        let mut misaligned = false;
        for found in matcher.find_iter(&stripped) {
            let (start, end) = (found.start(), found.end());
            let ends_on_unit = end == stripped.len() || unit_start[end];
            if !unit_start[start] || !ends_on_unit {
                misaligned = true;
                continue;
            }
            spans.push((origin[start], origin[end - 1] + 1));
        }
        if misaligned {
            // A needle matched across escape boundaries; mask the decoded text and write it back
            // escaped, so the literal stays valid.
            if let Some(masked) = self.mask_decoded_json_string(content) {
                return Some(masked);
            }
        }
        if spans.is_empty() {
            return None;
        }
        Some(replace_spans(content, &spans))
    }

    fn mask_decoded_json_string(&self, content: &[u8]) -> Option<Vec<u8>> {
        let mut literal = Vec::with_capacity(content.len() + 2);
        literal.push(b'"');
        literal.extend_from_slice(content);
        literal.push(b'"');
        let decoded: String = serde_json::from_slice(&literal).ok()?;
        let Cow::Owned(masked) = self.mask_text(&decoded) else {
            return None;
        };
        let encoded = serde_json::to_string(&masked).ok()?;
        Some(encoded.as_bytes()[1..encoded.len() - 1].to_vec())
    }

    /// The bytes after the last `self.longest - 1` non-line-break bytes of `bytes`, as an offset:
    /// everything before it is decided, since any value starting there ends inside `bytes`.
    fn decided_prefix(&self, bytes: &[u8]) -> usize {
        let hold = self.longest.saturating_sub(1);
        if hold == 0 {
            return bytes.len();
        }
        let mut seen = 0;
        for (index, byte) in bytes.iter().enumerate().rev() {
            if is_break(*byte) {
                continue;
            }
            seen += 1;
            if seen == hold {
                return index;
            }
        }
        0
    }
}

fn build_matcher(needles: &[Vec<u8>]) -> Option<AhoCorasick> {
    if needles.is_empty() {
        return None;
    }
    // Building over byte strings this short cannot exceed the automaton's limits; a failure
    // would leave nothing registered rather than fail a write.
    AhoCorasickBuilder::new()
        .match_kind(MatchKind::LeftmostLongest)
        .build(needles)
        .ok()
}

/// `value`'s JSON string-literal form without the quotes, as `serde_json` writes it.
fn json_escaped(value: &[u8]) -> Vec<u8> {
    let text = String::from_utf8_lossy(value);
    let encoded = serde_json::to_string(text.as_ref()).unwrap_or_default();
    if encoded.len() < 2 {
        return value.to_vec();
    }
    encoded.as_bytes()[1..encoded.len() - 1].to_vec()
}

/// The offset of the unescaped `"` closing the string literal whose content starts at `start`, or
/// `bytes.len()` when it is unterminated.
fn string_content_end(bytes: &[u8], start: usize) -> usize {
    let mut index = start;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index += 2,
            b'"' => return index,
            _ => index += 1,
        }
    }
    bytes.len()
}

/// The non-overlapping leftmost-longest spans of `bytes` that hold a value, each running from the
/// value's first byte to its last with any line breaks between them.
fn find_spans(matcher: &AhoCorasick, bytes: &[u8]) -> Vec<(usize, usize)> {
    if !bytes.iter().copied().any(is_break) {
        return matcher
            .find_iter(bytes)
            .map(|found| (found.start(), found.end()))
            .collect();
    }
    let mut stripped = Vec::with_capacity(bytes.len());
    let mut origin = Vec::with_capacity(bytes.len());
    for (index, byte) in bytes.iter().enumerate() {
        if !is_break(*byte) {
            stripped.push(*byte);
            origin.push(index);
        }
    }
    matcher
        .find_iter(&stripped)
        .map(|found| (origin[found.start()], origin[found.end() - 1] + 1))
        .collect()
}

fn replace_spans(bytes: &[u8], spans: &[(usize, usize)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut copied = 0;
    for &(start, end) in spans {
        out.extend_from_slice(&bytes[copied..start]);
        out.extend_from_slice(MARKER.as_bytes());
        copied = end;
    }
    out.extend_from_slice(&bytes[copied..]);
    out
}

/// Masks a stream written in chunks, such as a command's output appended to a log as it runs, so
/// a value split across two chunks is still masked.
///
/// [`StreamMasker::push`] returns what is safe to write now and holds back the undecided tail: the
/// suffix holding the last `longest value − 1` non-line-break bytes, never more than 64 KiB.
/// [`StreamMasker::finish`] returns the rest.
#[derive(Debug)]
pub struct StreamMasker {
    source: StreamSource,
    held: Vec<u8>,
}

#[derive(Debug)]
enum StreamSource {
    /// The process-wide mask, read on every push, so a value registered mid-stream applies.
    Process,
    Fixed(SecretMask),
}

impl StreamMasker {
    /// A stream masker over `mask` alone.
    pub fn over(mask: SecretMask) -> Self {
        Self {
            source: StreamSource::Fixed(mask),
            held: Vec::new(),
        }
    }

    fn with_mask<T>(&self, f: impl FnOnce(&SecretMask) -> T) -> T {
        match &self.source {
            StreamSource::Fixed(mask) => f(mask),
            StreamSource::Process => {
                let mask = process_mask().read().unwrap_or_else(|e| e.into_inner());
                f(&mask)
            }
        }
    }

    /// Takes `chunk` and returns the masked bytes that can be written now.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<u8> {
        if self.held.is_empty()
            && matches!(self.source, StreamSource::Process)
            && !ANY_REGISTERED.load(Ordering::Acquire)
        {
            return chunk.to_vec();
        }
        let mut buffer = std::mem::take(&mut self.held);
        buffer.extend_from_slice(chunk);
        let (out, held) = self.with_mask(|mask| {
            let Some(matcher) = &mask.plain else {
                return (std::mem::take(&mut buffer), Vec::new());
            };
            let spans = find_spans(matcher, &buffer);
            let mut cut = mask.decided_prefix(&buffer);
            if buffer.len() - cut > STREAM_HOLD_CAP {
                cut = buffer.len() - STREAM_HOLD_CAP;
            }
            // A match starting before the cut is decided whole; one starting at or after it waits.
            let mut emitted = Vec::new();
            for &(start, end) in &spans {
                if start < cut {
                    cut = cut.max(end);
                    emitted.push((start, end));
                }
            }
            let out = replace_spans(&buffer[..cut], &emitted);
            (out, buffer[cut..].to_vec())
        });
        self.held = held;
        out
    }

    /// The held tail, masked.
    pub fn finish(self) -> Vec<u8> {
        if self.held.is_empty() {
            return Vec::new();
        }
        self.with_mask(|mask| mask.mask_bytes(&self.held).into_owned())
    }

    #[cfg(test)]
    fn held_len(&self) -> usize {
        self.held.len()
    }
}

// ── The process-wide mask ─────────────────────────────────────────────────────

static ANY_REGISTERED: AtomicBool = AtomicBool::new(false);

fn process_mask() -> &'static RwLock<SecretMask> {
    static MASK: OnceLock<RwLock<SecretMask>> = OnceLock::new();
    MASK.get_or_init(|| RwLock::new(SecretMask::new()))
}

/// Registers `value` with the process-wide mask. See [`SecretMask::register`].
pub fn register(value: &str) -> bool {
    let registered = process_mask()
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .register(value);
    if registered {
        ANY_REGISTERED.store(true, Ordering::Release);
    }
    registered
}

/// Registers every string beneath the top-level `credentials` key of the YAML file at `path`,
/// whatever its shape: map values, a lone scalar, list items, nested values. A missing,
/// unreadable or unparseable file registers nothing, silently.
pub fn register_config_credentials(path: &Path) {
    let Some(text) = crate::gateway_credential::read_config_text(path) else {
        return;
    };
    let Ok(document) = serde_norway::from_str::<serde_norway::Value>(&text) else {
        return;
    };
    let Some(credentials) = document.get("credentials") else {
        return;
    };
    register_yaml_scalars(credentials);
}

fn register_yaml_scalars(value: &serde_norway::Value) {
    match value {
        serde_norway::Value::String(text) => {
            register(text);
        }
        serde_norway::Value::Number(number) if number.is_u64() || number.is_i64() => {
            register(&number.to_string());
        }
        serde_norway::Value::Sequence(items) => items.iter().for_each(register_yaml_scalars),
        serde_norway::Value::Mapping(map) => map.values().for_each(register_yaml_scalars),
        serde_norway::Value::Tagged(tagged) => register_yaml_scalars(&tagged.value),
        _ => {}
    }
}

/// Registers what a session's manifest makes known: every literal `gateway.api_key` in
/// `api_keys`, the environment value of every `${NAME}` reference, and the host value of every
/// `capabilities.env.allow` name that is credential-shaped and that the credential backstop keeps,
/// which is delivered to every guest.
pub fn register_manifest_secrets<'a>(
    policy: &CapabilityPolicy,
    api_keys: impl IntoIterator<Item = &'a ApiKeyReference>,
) {
    for reference in api_keys {
        match reference {
            ApiKeyReference::Literal(value) => {
                register(value);
            }
            ApiKeyReference::Environment(name) => {
                if let Ok(value) = std::env::var(name) {
                    register(&value);
                }
            }
        }
    }
    for name in &policy.env_allow {
        if crate::shell::credential_backstop_drops(name, &policy.shell_strip_env)
            || !is_credential_shaped_env_name(name)
        {
            continue;
        }
        if let Ok(value) = std::env::var(name) {
            register(&value);
        }
    }
}

/// [`SecretMask::mask_text`] over the process-wide mask.
pub fn mask_text(text: &str) -> Cow<'_, str> {
    if !ANY_REGISTERED.load(Ordering::Acquire) {
        return Cow::Borrowed(text);
    }
    let mask = process_mask().read().unwrap_or_else(|e| e.into_inner());
    match mask.mask_text(text) {
        Cow::Borrowed(_) => Cow::Borrowed(text),
        Cow::Owned(masked) => Cow::Owned(masked),
    }
}

/// [`SecretMask::mask_bytes`] over the process-wide mask.
pub fn mask_bytes(bytes: &[u8]) -> Cow<'_, [u8]> {
    if !ANY_REGISTERED.load(Ordering::Acquire) {
        return Cow::Borrowed(bytes);
    }
    let mask = process_mask().read().unwrap_or_else(|e| e.into_inner());
    match mask.mask_bytes(bytes) {
        Cow::Borrowed(_) => Cow::Borrowed(bytes),
        Cow::Owned(masked) => Cow::Owned(masked),
    }
}

/// [`SecretMask::mask_json_line`] over the process-wide mask.
pub fn mask_json_line(line: &str) -> Cow<'_, str> {
    if !ANY_REGISTERED.load(Ordering::Acquire) {
        return Cow::Borrowed(line);
    }
    let mask = process_mask().read().unwrap_or_else(|e| e.into_inner());
    match mask.mask_json_line(line) {
        Cow::Borrowed(_) => Cow::Borrowed(line),
        Cow::Owned(masked) => Cow::Owned(masked),
    }
}

/// A [`StreamMasker`] over the process-wide mask.
pub fn stream_masker() -> StreamMasker {
    StreamMasker {
        source: StreamSource::Process,
        held: Vec::new(),
    }
}

/// A fake credential value starting with `tag`, assembled at run time and registered with the
/// process-wide mask, for other modules' sink tests.
#[cfg(test)]
pub(crate) fn registered_test_value(tag: &str) -> String {
    let value = format!("{tag}-{}", "m".repeat(MIN_MASKED_LEN));
    assert!(register(&value));
    value
}

#[cfg(test)]
mod tests;
