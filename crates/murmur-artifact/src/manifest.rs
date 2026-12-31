use std::{collections::BTreeMap, fs, path::Path};

use serde_norway::Value;
use thiserror::Error;

use crate::manifest_path::MANIFEST_FILENAME;
use crate::program_download::{parse_remote_url, RemoteUrlFault};
use crate::program_needs::key_text;
use crate::RuntimeType;
use crate::ThinkingMode;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub name: String,
    pub version: String,
    pub runtime: String,
    /// Declared packaging type, from `execution:` (`wasm` | `static`). When present it is
    /// authoritative for [`Manifest::registry_runtime`]; when absent that method derives the type
    /// from `runtime:`.
    pub execution: Option<RuntimeType>,
    /// Companion files that must sit beside this manifest for `build_artifact` to succeed.
    /// Declared via `requires_files:`; empty when absent.
    pub requires_files: Vec<String>,
    /// The packed `description:` text as written, block scalars included; `None` when the
    /// manifest has no string `description:`.
    pub description: Option<String>,
    /// `requires:`, the lowest releases the artifact needs; empty when absent.
    pub requires: Requires,
}

/// The top-level `requires:` key: the lowest release of each program the artifact needs, each an
/// exact semantic version. `mur` holds an artifact to `mur` only; `nexus` is recorded and never
/// compared by `mur`.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Requires {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mur: Option<semver::Version>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nexus: Option<semver::Version>,
}

impl Requires {
    /// The keys `requires:` accepts, in the order they are written.
    pub const KEYS: [&'static str; 2] = ["mur", "nexus"];

    /// Whether no key is declared.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.mur.is_none() && self.nexus.is_none()
    }

    /// The `requires` key of a parsed `murmur.yaml`, or empty when it is absent or the document
    /// is not a mapping.
    pub fn from_manifest_yaml_value(manifest: &Value) -> Result<Self, ManifestError> {
        match manifest.as_mapping() {
            Some(root) => Self::from_manifest_root(root),
            None => Ok(Self::default()),
        }
    }

    /// The `requires` key of the manifest `root`, or empty when it is absent.
    fn from_manifest_root(root: &serde_norway::Mapping) -> Result<Self, ManifestError> {
        let Some(value) = root.get(Value::String("requires".to_string())) else {
            return Ok(Self::default());
        };
        let mapping = value
            .as_mapping()
            .ok_or_else(|| ManifestError::InvalidType {
                field: "requires".to_string(),
                expected: "mapping of mur and nexus versions".to_string(),
                got: yaml_type_name(value),
            })?;
        let mut requires = Self::default();
        for (key, version) in mapping {
            let key_name = key.as_str().unwrap_or_default();
            let slot = match key_name {
                "mur" => &mut requires.mur,
                "nexus" => &mut requires.nexus,
                _ => {
                    return Err(ManifestError::InvalidValue {
                        field: "requires".to_string(),
                        message: format!(
                            "has the key '{}'; it accepts only {}",
                            key_text(key),
                            Self::KEYS.join(" and ")
                        ),
                    })
                }
            };
            let field = format!("requires.{key_name}");
            let text = version.as_str().ok_or_else(|| ManifestError::InvalidType {
                field: field.clone(),
                expected: "string holding an exact semantic version".to_string(),
                got: yaml_type_name(version),
            })?;
            let parsed = semver::Version::parse(text).map_err(|_| ManifestError::InvalidValue {
                field: field.clone(),
                message: format!(
                    "is '{text}', which is not an exact semantic version such as 0.18.0; it \
                     names the lowest release needed"
                ),
            })?;
            *slot = Some(parsed);
        }
        Ok(requires)
    }
}

#[derive(Debug, Error)]
pub enum ManifestError {
    #[error("{} not found at {}", MANIFEST_FILENAME, .0)]
    NotFound(String),
    #[error("{0}")]
    YamlSyntax(String),
    #[error("{}: missing required field '{field}'", MANIFEST_FILENAME)]
    MissingField { field: String },
    #[error(
        "{}: field '{field}' has invalid type (expected {expected}, got {got})",
        MANIFEST_FILENAME
    )]
    InvalidType {
        field: String,
        expected: String,
        got: String,
    },
    #[error("{}: field '{field}' {message}", MANIFEST_FILENAME)]
    InvalidValue { field: String, message: String },
    /// The manifest declares `implementation: native` or `execution: native`. Raised by
    /// [`refuse_native_tool`].
    #[error("{}: {}", MANIFEST_FILENAME, native_tool_message(.name, .field))]
    NativeTool { name: String, field: &'static str },
    /// The manifest declares a top-level [`REGISTRY_BLOCK_KEY`].
    #[error("{}", REGISTRY_BLOCK_MESSAGE)]
    RegistryBlock,
    #[error("failed to read {} at {path}: {source}", MANIFEST_FILENAME)]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
}

/// The top-level key no `murmur.yaml` may declare. Where artifacts come from is the operator's
/// configuration, not the manifest's: the project store, the global store, then the sources under
/// `registry.sources` in `~/.murmur/config.yaml`. Both manifest parsers refuse the key before
/// validating any other field, with [`ManifestError::RegistryBlock`] and
/// [`crate::RuntimeManifestError::RegistryBlock`].
pub const REGISTRY_BLOCK_KEY: &str = "registry";

/// The message of both `RegistryBlock` refusals.
pub const REGISTRY_BLOCK_MESSAGE: &str = "murmur.yaml: 'registry' is not a manifest key";

/// The hint the CLI attaches to both `RegistryBlock` refusals.
pub const REGISTRY_BLOCK_HINT: &str = "remove it; artifacts resolve from the project store \
     (.murmur/artifacts/), the global store (~/.murmur/artifacts/), and then the sources under \
     registry.sources in ~/.murmur/config.yaml";

#[must_use = "validated manifest is required to proceed with build"]
pub fn load_manifest(path: &Path) -> Result<Manifest, ManifestError> {
    let content = fs::read_to_string(path).map_err(|source| {
        if source.kind() == std::io::ErrorKind::NotFound {
            return ManifestError::NotFound(path.display().to_string());
        }
        ManifestError::Io {
            path: path.display().to_string(),
            source,
        }
    })?;

    Manifest::from_yaml_str(&content)
}

impl Manifest {
    /// The registry's packaging type for this artifact.
    ///
    /// A declared `execution:` field is authoritative. Only when it is absent does the type get
    /// derived from the role: `runtime: skill`, `runtime: roster` and `runtime: preset` →
    /// `Static`; everything else → `Wasm`. A preset never declares `execution: wasm`
    /// ([`Manifest::from_yaml_str`] refuses it).
    #[must_use]
    pub fn registry_runtime(&self) -> RuntimeType {
        if let Some(execution) = self.execution {
            return execution;
        }
        if self.runtime == "skill"
            || self.runtime == "roster"
            || self.runtime == crate::preset::PRESET_RUNTIME
        {
            RuntimeType::Static
        } else {
            RuntimeType::Wasm
        }
    }

    #[must_use = "parsed manifest is required to proceed with build"]
    pub fn from_yaml_str(input: &str) -> Result<Self, ManifestError> {
        let value: Value = serde_norway::from_str(input).map_err(|err| {
            if let Some(location) = err.location() {
                ManifestError::YamlSyntax(format!(
                    "{}: YAML syntax error at line {}, column {}: {}",
                    MANIFEST_FILENAME,
                    location.line(),
                    location.column(),
                    err
                ))
            } else {
                ManifestError::YamlSyntax(format!("{MANIFEST_FILENAME}: YAML syntax error: {err}"))
            }
        })?;

        let root = value
            .as_mapping()
            .ok_or_else(|| ManifestError::InvalidType {
                field: "<root>".to_string(),
                expected: "mapping".to_string(),
                got: yaml_type_name(&value),
            })?;

        if root.contains_key(Value::String(REGISTRY_BLOCK_KEY.to_string())) {
            return Err(ManifestError::RegistryBlock);
        }

        let name = required_string(root, "name")?;
        refuse_native_tool(&name, &value)?;
        let version = required_string(root, "version")?;
        let runtime = required_string(root, "runtime")?;
        refuse_unknown_implementation(root)?;
        let execution = optional_runtime_type(root, "execution")?;
        // A preset is one opaque archive whatever its entries are; nothing in it is compiled.
        if runtime == crate::preset::PRESET_RUNTIME && execution == Some(RuntimeType::Wasm) {
            return Err(ManifestError::InvalidValue {
                field: "execution".to_string(),
                message: "is wasm, but a preset packages as static: remove it or write \
                          execution: static"
                    .to_string(),
            });
        }
        let requires_files = optional_string_seq(root, "requires_files")?.unwrap_or_default();
        let description = optional_string(root, "description");
        let requires = Requires::from_manifest_root(root)?;

        Ok(Self {
            name,
            version,
            runtime,
            execution,
            requires_files,
            description,
            requires,
        })
    }
}

/// The packaging fields whose value `native` declares a native tool, in the order they are
/// checked.
const NATIVE_TOOL_FIELDS: [&str; 2] = ["implementation", "execution"];

/// The one message every native-tool refusal carries, whichever command meets the artifact.
#[must_use]
pub fn native_tool_message(name: &str, field: &str) -> String {
    format!("artifact '{name}' declares {field}: native; murmur runs tools only as WASM components")
}

/// Refuses a manifest that declares `implementation: native` or `execution: native`. `name`
/// is the artifact name the refusal reports; `manifest` is the parsed `murmur.yaml`. A
/// manifest that is not a mapping, or sets neither field to `native`, passes.
pub fn refuse_native_tool(name: &str, manifest: &Value) -> Result<(), ManifestError> {
    let Some(root) = manifest.as_mapping() else {
        return Ok(());
    };
    for field in NATIVE_TOOL_FIELDS {
        let declared = root
            .get(Value::String(field.to_string()))
            .and_then(Value::as_str);
        if declared.is_some_and(|value| value.eq_ignore_ascii_case("native")) {
            return Err(ManifestError::NativeTool {
                name: name.to_string(),
                field,
            });
        }
    }
    Ok(())
}

/// [`refuse_native_tool`] over the `murmur.yaml` packed in `.mur.zip` bytes. Bytes that carry no
/// readable `murmur.yaml`, or one that is not YAML, pass: whatever reads the payload next reports
/// that.
pub fn refuse_native_payload(name: &str, bytes: &[u8]) -> Result<(), ManifestError> {
    let Ok(text) = crate::artifact::load_manifest_yaml_from_artifact_bytes(bytes) else {
        return Ok(());
    };
    let Ok(value) = serde_norway::from_str::<Value>(&text) else {
        return Ok(());
    };
    refuse_native_tool(name, &value)
}

/// `implementation:` accepts exactly `wasm`; `native` is refused earlier by
/// [`refuse_native_tool`].
fn refuse_unknown_implementation(root: &serde_norway::Mapping) -> Result<(), ManifestError> {
    let Some(value) = root.get(Value::String("implementation".to_string())) else {
        return Ok(());
    };
    match value.as_str() {
        Some("wasm") => Ok(()),
        other => Err(ManifestError::InvalidType {
            field: "implementation".to_string(),
            expected: "wasm".to_string(),
            got: other.map_or_else(|| yaml_type_name(value), str::to_string),
        }),
    }
}

/// Parses `execution:` into a [`RuntimeType`]. An unparseable value is a hard error rather than a
/// silent fall-back to the derived default — a typo'd packaging type must not publish as `wasm`.
fn optional_runtime_type(
    root: &serde_norway::Mapping,
    field: &str,
) -> Result<Option<RuntimeType>, ManifestError> {
    let key = Value::String(field.to_string());
    let Some(value) = root.get(&key) else {
        return Ok(None);
    };

    let raw = value.as_str().ok_or_else(|| ManifestError::InvalidType {
        field: field.to_string(),
        expected: "string".to_string(),
        got: yaml_type_name(value),
    })?;

    raw.parse::<RuntimeType>()
        .map(Some)
        .map_err(|_| ManifestError::InvalidType {
            field: field.to_string(),
            expected: "one of: wasm, static".to_string(),
            got: raw.to_string(),
        })
}

fn optional_string_seq(
    root: &serde_norway::Mapping,
    field: &str,
) -> Result<Option<Vec<String>>, ManifestError> {
    let key = Value::String(field.to_string());
    let Some(value) = root.get(&key) else {
        return Ok(None);
    };

    let seq = value
        .as_sequence()
        .ok_or_else(|| ManifestError::InvalidType {
            field: field.to_string(),
            expected: "sequence of strings".to_string(),
            got: yaml_type_name(value),
        })?;

    seq.iter()
        .map(|entry| {
            entry
                .as_str()
                .map(str::to_string)
                .ok_or_else(|| ManifestError::InvalidType {
                    field: field.to_string(),
                    expected: "sequence of strings".to_string(),
                    got: yaml_type_name(entry),
                })
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
}

pub(crate) fn optional_string(root: &serde_norway::Mapping, field: &str) -> Option<String> {
    let key = serde_norway::Value::String(field.to_string());
    root.get(&key)?.as_str().map(str::to_string)
}

fn required_string(root: &serde_norway::Mapping, field: &str) -> Result<String, ManifestError> {
    let key = Value::String(field.to_string());
    let value = root.get(&key).ok_or_else(|| ManifestError::MissingField {
        field: field.into(),
    })?;

    let value_str = value.as_str().ok_or_else(|| ManifestError::InvalidType {
        field: field.to_string(),
        expected: "string".to_string(),
        got: yaml_type_name(value),
    })?;

    Ok(value_str.to_string())
}

/// What kind of YAML node this is, in the vocabulary a manifest author writes in, for a refusal
/// that tells them what they wrote rather than what a deserializer expected.
#[must_use]
pub fn describe_yaml_shape(value: &Value) -> &'static str {
    match value {
        Value::Null => "an empty block",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Sequence(_) => "a sequence",
        Value::Mapping(_) => "a mapping",
        Value::Tagged(_) => "a tagged value",
    }
}

pub(crate) fn yaml_type_name(value: &Value) -> String {
    match value {
        Value::Null => "null".into(),
        Value::Bool(_) => "boolean".into(),
        Value::Number(_) => "number".into(),
        Value::String(_) => "string".into(),
        Value::Sequence(_) => "sequence".into(),
        Value::Mapping(_) => "mapping".into(),
        Value::Tagged(_) => "tagged".into(),
    }
}

/// The substitution point for the entry's `gateway.api_key` in [`UpstreamAuth::value`].
pub const UPSTREAM_AUTH_KEY_PLACEHOLDER: &str = "{key}";

/// How an artifact's upstream expects its credential to be presented, from the artifact's own
/// bundled `murmur.yaml`:
///
/// ```yaml
/// upstream_auth:
///   header: Authorization
///   value: "Bearer {key}"
/// ```
///
/// The runtime attaches `header` to each request the artifact sends through its credential
/// gateway, with `{key}` replaced by the entry's `gateway.api_key`. Holds the template only, never
/// a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpstreamAuth {
    /// A valid HTTP header name, as written. Compared case-insensitively on the wire.
    pub header: String,
    /// The header value template. Contains [`UPSTREAM_AUTH_KEY_PLACEHOLDER`] exactly once.
    pub value: String,
}

impl UpstreamAuth {
    /// The header value for `key`.
    #[must_use]
    pub fn render(&self, key: &str) -> String {
        self.value.replacen(UPSTREAM_AUTH_KEY_PLACEHOLDER, key, 1)
    }
}

/// Header names `upstream_auth.header` may not use.
///
/// The artifact picks the header, so it must not be able to pick one the upstream reflects into
/// the response it reads back (`Host` into a redirect or error page, `Origin` into CORS headers,
/// `Referer`, `Cookie`), nor one that routes or frames the request.
const RESERVED_AUTH_HEADERS: &[&str] = &[
    "host",
    "origin",
    "referer",
    "cookie",
    "connection",
    "content-length",
    "content-type",
    "content-encoding",
    "expect",
    "keep-alive",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

/// The retired name of the [`UpstreamAuth`] block. A manifest that declares it is refused by
/// [`refuse_retired_auth_block`]; nothing under this name is ever read.
pub const RETIRED_AUTH_BLOCK: &str = "inference_auth";

/// Refuses a manifest whose top level declares [`RETIRED_AUTH_BLOCK`], whatever it holds and
/// whether or not `upstream_auth:` sits beside it.
pub fn refuse_retired_auth_block(manifest_yaml: &str) -> Result<(), ManifestError> {
    refuse_retired_key(&parse_manifest_value(manifest_yaml)?)
}

fn refuse_retired_key(value: &Value) -> Result<(), ManifestError> {
    if declares_top_level_key(value, RETIRED_AUTH_BLOCK) {
        return Err(ManifestError::InvalidValue {
            field: RETIRED_AUTH_BLOCK.to_string(),
            message: "was renamed to 'upstream_auth'; this murmur reads only the new name"
                .to_string(),
        });
    }
    Ok(())
}

pub(crate) fn parse_manifest_value(manifest_yaml: &str) -> Result<Value, ManifestError> {
    serde_norway::from_str(manifest_yaml).map_err(|err| {
        ManifestError::YamlSyntax(format!("{MANIFEST_FILENAME}: YAML syntax error: {err}"))
    })
}

/// Reads the top-level `upstream_auth:` block from an artifact's bundled manifest text.
///
/// `Ok(None)` means the manifest has no `upstream_auth` key. `Err` means the manifest declares
/// [`RETIRED_AUTH_BLOCK`], or the block is present and unusable: not a mapping, `header` or
/// `value` missing or not a string, `header` not a valid HTTP header name, or `value` not
/// containing `{key}` exactly once or carrying characters no header value may hold.
pub fn parse_upstream_auth(manifest_yaml: &str) -> Result<Option<UpstreamAuth>, ManifestError> {
    const FIELD: &str = "upstream_auth";
    let value = parse_manifest_value(manifest_yaml)?;
    refuse_retired_key(&value)?;
    let Some(block) = value
        .as_mapping()
        .and_then(|root| root.get(Value::String(FIELD.to_string())))
    else {
        return Ok(None);
    };
    let block = block
        .as_mapping()
        .ok_or_else(|| ManifestError::InvalidType {
            field: FIELD.to_string(),
            expected: "mapping".to_string(),
            got: yaml_type_name(block),
        })?;

    let header = required_string(block, "header").map_err(|err| prefix_field(err, FIELD))?;
    let template = required_string(block, "value").map_err(|err| prefix_field(err, FIELD))?;

    if http::HeaderName::from_bytes(header.as_bytes()).is_err() {
        return Err(ManifestError::InvalidValue {
            field: format!("{FIELD}.header"),
            message: format!("'{header}' is not a valid HTTP header name"),
        });
    }
    if RESERVED_AUTH_HEADERS
        .iter()
        .any(|reserved| header.eq_ignore_ascii_case(reserved))
    {
        return Err(ManifestError::InvalidValue {
            field: format!("{FIELD}.header"),
            message: format!(
                "'{header}' cannot carry the key: it controls how the request is routed or \
                 framed, or upstreams commonly echo it back in the response"
            ),
        });
    }
    let placeholders = template.matches(UPSTREAM_AUTH_KEY_PLACEHOLDER).count();
    if placeholders != 1 {
        return Err(ManifestError::InvalidValue {
            field: format!("{FIELD}.value"),
            message: format!(
                "must contain {UPSTREAM_AUTH_KEY_PLACEHOLDER} exactly once (found {placeholders})"
            ),
        });
    }
    if http::HeaderValue::from_str(&template.replace(UPSTREAM_AUTH_KEY_PLACEHOLDER, "")).is_err() {
        return Err(ManifestError::InvalidValue {
            field: format!("{FIELD}.value"),
            message: "contains characters an HTTP header value cannot hold".to_string(),
        });
    }

    Ok(Some(UpstreamAuth {
        header,
        value: template,
    }))
}

/// Names a child of `block` by its full dotted path rather than its bare key.
fn prefix_field(err: ManifestError, block: &str) -> ManifestError {
    match err {
        ManifestError::MissingField { field } => ManifestError::MissingField {
            field: format!("{block}.{field}"),
        },
        ManifestError::InvalidType {
            field,
            expected,
            got,
        } => ManifestError::InvalidType {
            field: format!("{block}.{field}"),
            expected,
            got,
        },
        other => other,
    }
}

/// One model's limits as the driver that serves it declares them, from the `models:` table of
/// the driver's bundled `murmur.yaml`:
///
/// ```yaml
/// models:
///   gpt-5.6:
///     max_output_tokens: 128000
///     context_window: 1050000
///     max_input_tokens: 922000
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelLimits {
    /// The most output tokens the model can produce in one completion.
    pub max_output_tokens: u32,
    /// The model's context window in tokens.
    pub context_window: u32,
    /// The most input tokens the provider accepts in one request, at most `context_window`;
    /// `None` when the entry declares no input ceiling.
    pub max_input_tokens: Option<u32>,
    /// Whether the model reads images. `None` when the entry does not say; only `Some(false)`
    /// refuses a capsule that declares a computer tool ([`ProviderToolKind::Computer`]).
    pub vision: Option<bool>,
}

/// The keys one `models:` entry may hold: the first two required, the others optional.
const MODEL_LIMITS_KEYS: [&str; 4] = [
    "max_output_tokens",
    "context_window",
    "max_input_tokens",
    "vision",
];

/// The keys a `models:` entry and `inference_settings` may hold to declare the values a driver
/// takes, both optional.
const DECLARED_SETTINGS_KEYS: [&str; 2] = ["effort", "thinking"];

/// The top-level key of a driver's own `murmur.yaml` that declares the `effort` and `thinking`
/// values it takes for a model whose `models:` entry does not declare its own.
pub const INFERENCE_SETTINGS_KEY: &str = "inference_settings";

/// The `effort` and `thinking` values one declaration says a driver takes: a `models:` entry's, or
/// `inference_settings`'s. Each `None` when the declaration does not carry that key; `Some` of an
/// empty list declares that no value is taken.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeclaredSettings {
    pub effort: Option<Vec<String>>,
    pub thinking: Option<Vec<ThinkingMode>>,
}

/// Everything a driver's bundled `murmur.yaml` declares about the `effort` and `thinking` values
/// it takes, per model and as a fallback:
///
/// ```yaml
/// models:
///   gpt-5.6:
///     max_output_tokens: 128000
///     context_window: 1050000
///     effort: [low, medium, high, xhigh]
/// inference_settings:
///   effort: [low, high]
///   thinking: [enabled, disabled]
/// ```
///
/// Per key, the model's entry's list applies when the entry carries that key, otherwise
/// `inference_settings`'s, otherwise nothing is declared.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DriverInferenceSettings {
    /// Every `models:` entry's declaration, keyed by model id; an entry that declares neither key
    /// is present with both `None`.
    pub models: BTreeMap<String, DeclaredSettings>,
    /// `inference_settings`; both `None` when the key is absent.
    pub fallback: DeclaredSettings,
}

impl DriverInferenceSettings {
    /// The `effort` values the driver takes for `model`, or `None` when it declares none.
    #[must_use]
    pub fn effort_for(&self, model: &str) -> Option<&[String]> {
        self.models
            .get(model)
            .and_then(|entry| entry.effort.as_deref())
            .or(self.fallback.effort.as_deref())
    }

    /// The `thinking` values the driver takes for `model`, or `None` when it declares none.
    #[must_use]
    pub fn thinking_for(&self, model: &str) -> Option<&[ThinkingMode]> {
        self.models
            .get(model)
            .and_then(|entry| entry.thinking.as_deref())
            .or(self.fallback.thinking.as_deref())
    }
}

/// Reads the `effort` and `thinking` declarations of a driver's bundled manifest text: each
/// `models:` entry's and the top-level `inference_settings`. `Err` exactly where
/// [`parse_model_limits`] refuses the same text, which includes, at the dotted field at fault: a
/// declaration that is not a list, an `effort` item that is not a non-empty string of at most
/// [`crate::EFFORT_MAX_BYTES`] bytes with no whitespace or control character, a `thinking` item
/// other than `enabled` or `disabled`, `inference_settings` that is not a mapping or holds another
/// key, and `inference_settings` on an artifact whose `runtime` is not `driver`.
pub fn parse_inference_settings(
    manifest_yaml: &str,
) -> Result<DriverInferenceSettings, ManifestError> {
    let value = parse_manifest_value(manifest_yaml)?;
    let Some(root) = value.as_mapping() else {
        return Ok(DriverInferenceSettings::default());
    };
    let table = model_limits_table(root)?;
    serves_only_listed(root, &table)?;
    let settings = driver_inference_settings(root)?;
    tool_call_limit(root)?;
    Ok(settings)
}

/// The declarations of an artifact manifest's top-level mapping whose `models:` table
/// [`model_limits_table`] already accepted; see [`parse_inference_settings`].
fn driver_inference_settings(
    root: &serde_norway::Mapping,
) -> Result<DriverInferenceSettings, ManifestError> {
    let mut settings = DriverInferenceSettings::default();
    if let Some(block) = root
        .get(Value::String("models".to_string()))
        .and_then(Value::as_mapping)
    {
        for (key, entry) in block {
            let (Some(id), Some(entry)) = (key.as_str(), entry.as_mapping()) else {
                continue;
            };
            let declared = declared_settings(entry, &format!("models.{id}"))?;
            settings.models.insert(id.to_string(), declared);
        }
    }
    let Some(block) = root.get(Value::String(INFERENCE_SETTINGS_KEY.to_string())) else {
        return Ok(settings);
    };
    let block = block
        .as_mapping()
        .ok_or_else(|| ManifestError::InvalidType {
            field: INFERENCE_SETTINGS_KEY.to_string(),
            expected: "mapping of effort and thinking to the values the driver takes".to_string(),
            got: yaml_type_name(block),
        })?;
    let runtime = optional_string(root, "runtime").unwrap_or_default();
    if runtime != "driver" {
        return Err(ManifestError::InvalidValue {
            field: INFERENCE_SETTINGS_KEY.to_string(),
            message: format!(
                "is only valid on an artifact whose runtime is driver; this one is runtime: \
                 {runtime}"
            ),
        });
    }
    if let Some(extra) = block.keys().find(|key| {
        !key.as_str()
            .is_some_and(|k| DECLARED_SETTINGS_KEYS.contains(&k))
    }) {
        return Err(ManifestError::InvalidValue {
            field: format!(
                "{INFERENCE_SETTINGS_KEY}.{}",
                extra
                    .as_str()
                    .map_or_else(|| yaml_type_name(extra), str::to_string)
            ),
            message: "is not an inference setting; inference_settings holds effort and thinking"
                .to_string(),
        });
    }
    settings.fallback = declared_settings(block, INFERENCE_SETTINGS_KEY)?;
    Ok(settings)
}

/// The `effort` and `thinking` lists of one declaration at `field`, each checked item by item.
fn declared_settings(
    block: &serde_norway::Mapping,
    field: &str,
) -> Result<DeclaredSettings, ManifestError> {
    let list = |key: &str| -> Result<Option<(String, &Vec<Value>)>, ManifestError> {
        let field = format!("{field}.{key}");
        match block.get(Value::String(key.to_string())) {
            None => Ok(None),
            Some(Value::Sequence(items)) => Ok(Some((field, items))),
            Some(other) => Err(ManifestError::InvalidType {
                field,
                expected: format!("list of {key} values"),
                got: yaml_type_name(other),
            }),
        }
    };
    let effort = list(DECLARED_SETTINGS_KEYS[0])?
        .map(|(field, items)| {
            items
                .iter()
                .enumerate()
                .map(|(index, item)| {
                    let field = format!("{field}[{index}]");
                    let text = item.as_str().ok_or_else(|| ManifestError::InvalidType {
                        field: field.clone(),
                        expected: "string".to_string(),
                        got: yaml_type_name(item),
                    })?;
                    match crate::effort_value_problem(text) {
                        None => Ok(text.to_string()),
                        Some(message) => Err(ManifestError::InvalidValue { field, message }),
                    }
                })
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()?;
    let thinking = list(DECLARED_SETTINGS_KEYS[1])?
        .map(|(field, items)| {
            items
                .iter()
                .enumerate()
                .map(|(index, item)| {
                    item.as_str()
                        .and_then(ThinkingMode::from_wire)
                        .ok_or_else(|| ManifestError::InvalidValue {
                            field: format!("{field}[{index}]"),
                            message: format!(
                                "must be one of: {}",
                                ThinkingMode::ALL.map(ThinkingMode::wire_name).join(", ")
                            ),
                        })
                })
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()?;
    Ok(DeclaredSettings { effort, thinking })
}

/// The top-level key under which a driver's own `murmur.yaml` says whether it refuses every model
/// its `models:` table does not list. Absent, it reads as `true` when the table lists a model and
/// `false` otherwise; `false` opts a driver that serves models it does not list (a gateway, a
/// self-hosted server) out, so an unlisted model only has no declared limits.
const SERVES_ONLY_LISTED_MODELS_KEY: &str = "serves_only_listed_models";

/// Reads the top-level `models:` table from an artifact's bundled manifest text, keyed by the
/// exact model id each entry names, and checks `serves_only_listed_models` beside it.
///
/// An absent key is an empty table. `Err` names the dotted field at fault: `models` that is not a
/// mapping, declared on an artifact whose `runtime` is not `driver`, or holding a non-string or
/// empty model id; an entry that is not a mapping, lacks a required key, holds a key other than
/// `max_output_tokens`, `context_window`, `max_input_tokens` and `vision`, a limit that is not an
/// integer in `1..=u32::MAX`, a `vision` that is not a boolean, or a `max_input_tokens` above its
/// `context_window`; `serves_only_listed_models` that is not a boolean, or `true` on an artifact
/// whose `runtime` is not `driver` or whose `models:` table is absent or empty. `false` is valid
/// with or without a table. A `tool_call_limit_secs` that [`tool_call_limit_secs`] refuses is
/// refused here too.
pub fn parse_model_limits(
    manifest_yaml: &str,
) -> Result<BTreeMap<String, ModelLimits>, ManifestError> {
    let value = parse_manifest_value(manifest_yaml)?;
    let Some(root) = value.as_mapping() else {
        return Ok(BTreeMap::new());
    };
    let table = model_limits_table(root)?;
    serves_only_listed(root, &table)?;
    driver_inference_settings(root)?;
    tool_call_limit(root)?;
    Ok(table)
}

/// Whether a driver's bundled manifest text says it refuses every model its `models:` table does
/// not list: the key's value when set, and otherwise whether the table lists a model. A driver
/// that lists models serves only those unless it declares `serves_only_listed_models: false`;
/// `true` states that default and needs a non-empty table. `Err` exactly where
/// [`parse_model_limits`] refuses the same text.
pub fn serves_only_listed_models(manifest_yaml: &str) -> Result<bool, ManifestError> {
    let value = parse_manifest_value(manifest_yaml)?;
    let Some(root) = value.as_mapping() else {
        return Ok(false);
    };
    let table = model_limits_table(root)?;
    let only_listed = serves_only_listed(root, &table)?;
    driver_inference_settings(root)?;
    tool_call_limit(root)?;
    Ok(only_listed)
}

/// The top-level key under which a process driver's own `murmur.yaml` says how long its harness
/// waits for one tool call.
const TOOL_CALL_LIMIT_SECS_KEY: &str = "tool_call_limit_secs";

/// The values `tool_call_limit_secs` takes. The floor leaves room for the margins the runtime
/// keeps below the limit.
const TOOL_CALL_LIMIT_SECS_RANGE: std::ops::RangeInclusive<u64> = 20..=86_400;

/// How many seconds a process driver's bundled manifest text says its harness waits, at least, for
/// one tool call; `None` when it does not say.
///
/// `Err` names `tool_call_limit_secs`: a value that is not a whole number, one outside 20 to
/// 86400, or the key on an artifact whose `runtime` is not `driver`. No other key is checked.
/// [`parse_model_limits`] refuses the same declarations.
pub fn tool_call_limit_secs(manifest_yaml: &str) -> Result<Option<u64>, ManifestError> {
    let value = parse_manifest_value(manifest_yaml)?;
    value.as_mapping().map_or(Ok(None), tool_call_limit)
}

/// The value of `tool_call_limit_secs` in an artifact manifest's top-level mapping; see
/// [`tool_call_limit_secs`].
fn tool_call_limit(root: &serde_norway::Mapping) -> Result<Option<u64>, ManifestError> {
    const FIELD: &str = TOOL_CALL_LIMIT_SECS_KEY;
    let Some(value) = root.get(Value::String(FIELD.to_string())) else {
        return Ok(None);
    };
    let runtime = optional_string(root, "runtime").unwrap_or_default();
    if runtime != "driver" {
        return Err(ManifestError::InvalidValue {
            field: FIELD.to_string(),
            message: format!(
                "is only valid on an artifact whose runtime is driver; this one is runtime: \
                 {runtime}"
            ),
        });
    }
    let secs = value.as_u64().ok_or_else(|| ManifestError::InvalidType {
        field: FIELD.to_string(),
        expected: "whole number of seconds".to_string(),
        got: value
            .as_f64()
            .map_or_else(|| yaml_type_name(value), |number| number.to_string()),
    })?;
    if !TOOL_CALL_LIMIT_SECS_RANGE.contains(&secs) {
        return Err(ManifestError::InvalidValue {
            field: FIELD.to_string(),
            message: format!(
                "is {secs}; it must be a whole number of seconds from {} to {}",
                TOOL_CALL_LIMIT_SECS_RANGE.start(),
                TOOL_CALL_LIMIT_SECS_RANGE.end()
            ),
        });
    }
    Ok(Some(secs))
}

/// The value of `serves_only_listed_models`, checked against the artifact's `runtime` and
/// its already-parsed `models:` table; an absent key reads as whether that table lists a model.
fn serves_only_listed(
    root: &serde_norway::Mapping,
    table: &BTreeMap<String, ModelLimits>,
) -> Result<bool, ManifestError> {
    const FIELD: &str = SERVES_ONLY_LISTED_MODELS_KEY;
    let only_listed = match root.get(Value::String(FIELD.to_string())) {
        None => return Ok(!table.is_empty()),
        Some(Value::Bool(only_listed)) => *only_listed,
        Some(other) => {
            return Err(ManifestError::InvalidType {
                field: FIELD.to_string(),
                expected: "boolean".to_string(),
                got: yaml_type_name(other),
            })
        }
    };
    if !only_listed {
        return Ok(false);
    }
    let runtime = optional_string(root, "runtime").unwrap_or_default();
    if runtime != "driver" {
        return Err(ManifestError::InvalidValue {
            field: FIELD.to_string(),
            message: format!(
                "is only valid on an artifact whose runtime is driver; this one is runtime: \
                 {runtime}"
            ),
        });
    }
    if table.is_empty() {
        return Err(ManifestError::InvalidValue {
            field: FIELD.to_string(),
            message: "is true but the models: table lists no model, so the driver would refuse \
                      every model; list the models it serves under models:"
                .to_string(),
        });
    }
    Ok(true)
}

/// The `models:` table of an artifact manifest's top-level mapping; see [`parse_model_limits`].
fn model_limits_table(
    root: &serde_norway::Mapping,
) -> Result<BTreeMap<String, ModelLimits>, ManifestError> {
    const FIELD: &str = "models";
    let Some(block) = root.get(Value::String(FIELD.to_string())) else {
        return Ok(BTreeMap::new());
    };
    let block = block
        .as_mapping()
        .ok_or_else(|| ManifestError::InvalidType {
            field: FIELD.to_string(),
            expected: "mapping of model id to limits".to_string(),
            got: yaml_type_name(block),
        })?;
    let runtime = optional_string(root, "runtime").unwrap_or_default();
    if runtime != "driver" {
        return Err(ManifestError::InvalidValue {
            field: FIELD.to_string(),
            message: format!(
                "is only valid on an artifact whose runtime is driver; this one is runtime: \
                 {runtime}"
            ),
        });
    }

    let mut table = BTreeMap::new();
    for (key, entry) in block {
        let id = key.as_str().ok_or_else(|| ManifestError::InvalidType {
            field: format!("{FIELD} key"),
            expected: "string model id".to_string(),
            got: yaml_type_name(key),
        })?;
        if id.trim().is_empty() {
            return Err(ManifestError::InvalidValue {
                field: FIELD.to_string(),
                message: "has an empty model id".to_string(),
            });
        }
        let entry_field = format!("{FIELD}.{id}");
        let entry = entry
            .as_mapping()
            .ok_or_else(|| ManifestError::InvalidType {
                field: entry_field.clone(),
                expected: "mapping".to_string(),
                got: yaml_type_name(entry),
            })?;
        if let Some(extra) = entry.keys().find(|key| {
            !key.as_str().is_some_and(|k| {
                MODEL_LIMITS_KEYS.contains(&k) || DECLARED_SETTINGS_KEYS.contains(&k)
            })
        }) {
            return Err(ManifestError::InvalidValue {
                field: format!(
                    "{entry_field}.{}",
                    extra
                        .as_str()
                        .map_or_else(|| yaml_type_name(extra), str::to_string)
                ),
                message: "is not a model key; an entry holds max_output_tokens and \
                          context_window, and optionally max_input_tokens, vision, effort and \
                          thinking"
                    .to_string(),
            });
        }
        let optional_limit = |name: &str| -> Result<Option<u32>, ManifestError> {
            let field = format!("{entry_field}.{name}");
            let Some(value) = entry.get(Value::String(name.to_string())) else {
                return Ok(None);
            };
            let count = value.as_u64().ok_or_else(|| ManifestError::InvalidType {
                field: field.clone(),
                expected: "integer".to_string(),
                got: yaml_type_name(value),
            })?;
            u32::try_from(count)
                .ok()
                .filter(|count| *count >= 1)
                .map(Some)
                .ok_or_else(|| ManifestError::InvalidValue {
                    field,
                    message: format!("must be an integer from 1 to {}", u32::MAX),
                })
        };
        let limit = |name: &str| -> Result<u32, ManifestError> {
            optional_limit(name)?.ok_or_else(|| ManifestError::MissingField {
                field: format!("{entry_field}.{name}"),
            })
        };
        let vision = match entry.get(Value::String(MODEL_LIMITS_KEYS[3].to_string())) {
            None => None,
            Some(Value::Bool(vision)) => Some(*vision),
            Some(other) => {
                return Err(ManifestError::InvalidType {
                    field: format!("{entry_field}.{}", MODEL_LIMITS_KEYS[3]),
                    expected: "boolean".to_string(),
                    got: yaml_type_name(other),
                })
            }
        };
        let limits = ModelLimits {
            max_output_tokens: limit(MODEL_LIMITS_KEYS[0])?,
            context_window: limit(MODEL_LIMITS_KEYS[1])?,
            max_input_tokens: optional_limit(MODEL_LIMITS_KEYS[2])?,
            vision,
        };
        if let Some(ceiling) = limits
            .max_input_tokens
            .filter(|ceiling| *ceiling > limits.context_window)
        {
            return Err(ManifestError::InvalidValue {
                field: format!("{entry_field}.{}", MODEL_LIMITS_KEYS[2]),
                message: format!(
                    "is {ceiling}, above this entry's context_window of {}; an input ceiling is \
                     at most the window",
                    limits.context_window
                ),
            });
        }
        table.insert(id.to_string(), limits);
    }
    Ok(table)
}

/// The top-level key under which a `runtime: tool` artifact's own `murmur.yaml` says the tool is
/// one a provider defines itself.
pub const PROVIDER_TOOL_KEY: &str = "provider_tool";

/// What a tool artifact says it is, from the top-level `provider_tool:` block of its bundled
/// `murmur.yaml`:
///
/// ```yaml
/// provider_tool:
///   kind: computer
///   display_width: 1280
///   display_height: 800
/// ```
///
/// The runtime passes the block to the driver on the tool's tool-array entry. Which tool the
/// driver sends its provider for it is the driver's to decide.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderTool {
    pub kind: ProviderToolKind,
    /// The width in pixels of the display the tool shows the model, from 1 to 65535.
    pub display_width: u16,
    /// The height in pixels of that display, from 1 to 65535.
    pub display_height: u16,
}

/// The provider tool kinds a tool artifact may declare.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ProviderToolKind {
    /// The tool operates a display, keyboard and pointer, and returns screenshots.
    Computer,
}

impl ProviderToolKind {
    /// Every known kind, in the order a refusal lists them.
    pub const ALL: [Self; 1] = [Self::Computer];

    /// The kind as `provider_tool.kind` spells it.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Computer => "computer",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == text)
    }
}

impl std::fmt::Display for ProviderToolKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl ProviderTool {
    /// The block as the tool's tool-array entry carries it, every declared key with its declared
    /// value: `{"kind": "computer", "display_width": <n>, "display_height": <n>}`.
    #[must_use]
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "kind": self.kind.as_str(),
            "display_width": self.display_width,
            "display_height": self.display_height,
        })
    }

    /// [`parse_provider_tool`] over a manifest already parsed into a YAML value.
    pub fn from_manifest_value(value: &Value) -> Result<Option<Self>, ManifestError> {
        const FIELD: &str = PROVIDER_TOOL_KEY;
        let Some(root) = value.as_mapping() else {
            return Ok(None);
        };
        let Some(block) = root.get(Value::String(FIELD.to_string())) else {
            return Ok(None);
        };
        let runtime = optional_string(root, "runtime").unwrap_or_default();
        if matches!(runtime.as_str(), "driver" | "hook" | "skill") {
            return Err(ManifestError::InvalidValue {
                field: FIELD.to_string(),
                message: format!(
                    "is only valid on an artifact whose runtime is tool; this one is runtime: \
                     {runtime}"
                ),
            });
        }
        let block = block
            .as_mapping()
            .ok_or_else(|| ManifestError::InvalidType {
                field: FIELD.to_string(),
                expected: "mapping".to_string(),
                got: yaml_type_name(block),
            })?;
        let known_kinds = || {
            ProviderToolKind::ALL
                .iter()
                .map(|kind| kind.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        let kind_value = block
            .get(Value::String("kind".to_string()))
            .ok_or_else(|| ManifestError::MissingField {
                field: format!("{FIELD}.kind"),
            })?;
        let kind_text = kind_value
            .as_str()
            .ok_or_else(|| ManifestError::InvalidType {
                field: format!("{FIELD}.kind"),
                expected: "string".to_string(),
                got: yaml_type_name(kind_value),
            })?;
        let kind =
            ProviderToolKind::parse(kind_text).ok_or_else(|| ManifestError::InvalidValue {
                field: format!("{FIELD}.kind"),
                message: format!(
                    "is '{kind_text}', which is not a provider tool kind; the known kinds are: {}",
                    known_kinds()
                ),
            })?;
        const COMPUTER_KEYS: [&str; 3] = ["kind", "display_width", "display_height"];
        if let Some(extra) = block
            .keys()
            .find(|key| !key.as_str().is_some_and(|k| COMPUTER_KEYS.contains(&k)))
        {
            return Err(ManifestError::InvalidValue {
                field: format!(
                    "{FIELD}.{}",
                    extra
                        .as_str()
                        .map_or_else(|| yaml_type_name(extra), str::to_string)
                ),
                message: format!(
                    "is not a key of a {kind} provider tool; it holds kind, display_width and \
                     display_height"
                ),
            });
        }
        let pixels = |name: &str| -> Result<u16, ManifestError> {
            let field = format!("{FIELD}.{name}");
            let value = block.get(Value::String(name.to_string())).ok_or_else(|| {
                ManifestError::MissingField {
                    field: field.clone(),
                }
            })?;
            let count = value.as_u64().ok_or_else(|| ManifestError::InvalidType {
                field: field.clone(),
                expected: "integer".to_string(),
                got: yaml_type_name(value),
            })?;
            u16::try_from(count)
                .ok()
                .filter(|count| *count >= 1)
                .ok_or_else(|| ManifestError::InvalidValue {
                    field,
                    message: format!("must be an integer from 1 to {}", u16::MAX),
                })
        };
        Ok(Some(Self {
            kind,
            display_width: pixels("display_width")?,
            display_height: pixels("display_height")?,
        }))
    }
}

/// Reads the top-level `provider_tool:` block from an artifact's bundled manifest text.
///
/// `Ok(None)` means the manifest has no `provider_tool` key. `Err` names the dotted field at
/// fault: the block declared on a `driver`, `hook` or `skill` artifact, or not a mapping; `kind`
/// missing, not a string, or not one of [`ProviderToolKind::ALL`] (the message lists them); a key
/// other than `kind`, `display_width` and `display_height`; a display size missing, not an
/// integer, or outside `1..=65535`.
pub fn parse_provider_tool(manifest_yaml: &str) -> Result<Option<ProviderTool>, ManifestError> {
    ProviderTool::from_manifest_value(&parse_manifest_value(manifest_yaml)?)
}

/// The top-level key under which an artifact's own `murmur.yaml` declares the credential it
/// needs.
pub const AUTH_KEY: &str = "auth";

/// The credential an artifact declares it needs, from the top-level `auth:` block of its bundled
/// `murmur.yaml`:
///
/// ```yaml
/// auth:
///   requirement: required
///   methods:
///     - kind: api_key
///       credential: TAVILY_API_KEY
///       endpoint: https://api.tavily.com
/// ```
///
/// A declaration for people and tools that read the packed manifest. `mur build` checks it and
/// `mur install` prints the credential it names; the runtime and `mur index` never read it. The
/// credential gateway's endpoint and header come from the capsule entry's `gateway:` and the
/// artifact's `upstream_auth:` alone. No field holds a secret: `credential` names the variable
/// that holds one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactAuth {
    pub requirement: AuthRequirement,
    /// Any one method satisfies the requirement. Empty exactly when `requirement` is
    /// [`AuthRequirement::NoneNeeded`].
    pub methods: Vec<AuthMethod>,
}

/// Whether the artifact needs a credential to work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthRequirement {
    Required,
    /// The artifact works without a credential and does more with one.
    Optional,
    /// `requirement: none`: the artifact needs no credential. An artifact without an `auth:`
    /// block has declared nothing, which is not this.
    NoneNeeded,
}

impl AuthRequirement {
    /// Every requirement, in the order a refusal lists them.
    const ALL: [Self; 3] = [Self::Required, Self::Optional, Self::NoneNeeded];

    /// The requirement as `auth.requirement` spells it.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Required => "required",
            Self::Optional => "optional",
            Self::NoneNeeded => "none",
        }
    }

    /// The requirement `text` spells exactly, case included; `None` for any other text.
    pub(crate) fn parse(text: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|requirement| requirement.as_str() == text)
    }
}

/// One way to present the credential. The variant is the method's `kind`; only `oauth2` carries
/// `scopes`, `expires`, `supplied_by` and, with `supplied_by: gateway`, the sign-in fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthMethod {
    /// `kind: api_key`: a static key the upstream accepts.
    ApiKey {
        /// The name of the variable that holds the key, matching `^[A-Z][A-Z0-9_]*$`.
        credential: String,
        /// The upstream the key is for: `https://`, or `http://` to a loopback host.
        endpoint: Option<String>,
        /// At most [`AUTH_NOTE_MAX_CHARS`] characters, no control character.
        note: Option<String>,
    },
    /// `kind: oauth2`: an OAuth 2.0 access token.
    OAuth2 {
        credential: String,
        endpoint: Option<String>,
        /// The scopes the token must grant, each a non-empty string.
        scopes: Option<Vec<String>>,
        /// Whether the token expires and has to be refreshed.
        expires: Option<bool>,
        supplied_by: Option<SuppliedBy>,
        /// `authorize_url`, `token_url` and `authorize_params`: `Some` exactly when `supplied_by`
        /// is [`SuppliedBy::Gateway`].
        sign_in: Option<OAuthSignIn>,
        note: Option<String>,
    },
    /// `kind: env_token`: a token the artifact reads from its environment.
    EnvToken {
        credential: Option<String>,
        endpoint: Option<String>,
        note: Option<String>,
    },
}

impl AuthMethod {
    /// Every kind, in the order a refusal lists them.
    const KINDS: [&'static str; 3] = ["api_key", "oauth2", "env_token"];

    /// The method's `kind` as the manifest spells it.
    #[must_use]
    pub fn kind_str(&self) -> &'static str {
        match self {
            Self::ApiKey { .. } => "api_key",
            Self::OAuth2 { .. } => "oauth2",
            Self::EnvToken { .. } => "env_token",
        }
    }
}

/// How the operator signs in for an `oauth2` method with `supplied_by: gateway`: the values
/// `mur auth login NAME --artifact` writes into a new `oauth.NAME` entry of the operator's config.
/// The runtime never reads them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthSignIn {
    /// Where the operator's browser is sent, as written: `https`, with no loopback exception.
    pub authorize_url: String,
    /// Where the code is traded for tokens, as written; the same rule as `authorize_url`.
    pub token_url: String,
    /// Extra query parameters of the authorize request, such as Google's `access_type: offline`.
    /// Empty when absent. The rule is [`authorize_param_key`] and [`authorize_param_value`].
    pub authorize_params: BTreeMap<String, String>,
}

/// The authorize request's own parameters, which `mur auth login` sets itself and so neither an
/// artifact's `authorize_params` nor the operator's `oauth.NAME.authorize_params` may set.
pub const RESERVED_AUTHORIZE_PARAMS: [&str; 7] = [
    "client_id",
    "redirect_uri",
    "response_type",
    "scope",
    "state",
    "code_challenge",
    "code_challenge_method",
];

/// The rule for a key of `authorize_params`, in a manifest's `auth:` method and in the operator's
/// `oauth:` entry alike: one or more lowercase letters and underscores, and none of
/// [`RESERVED_AUTHORIZE_PARAMS`]. The reason never quotes the key.
pub fn authorize_param_key(key: &str) -> Result<(), String> {
    if key.is_empty() || !key.chars().all(|ch| ch == '_' || ch.is_ascii_lowercase()) {
        return Err(
            "a parameter name must be one or more lowercase letters and underscores".to_string(),
        );
    }
    if RESERVED_AUTHORIZE_PARAMS.contains(&key) {
        return Err(format!(
            "is a parameter mur auth login sets itself; authorize_params may not set {}",
            RESERVED_AUTHORIZE_PARAMS.join(", ")
        ));
    }
    Ok(())
}

/// The rule for a value of `authorize_params`, shared as [`authorize_param_key`] is: a string with
/// no control character. A number or boolean is refused with "quote it", since YAML would not keep
/// it as written; null, a sequence and a mapping are refused. The reason never quotes the value.
pub fn authorize_param_value(value: &Value) -> Result<String, String> {
    match value {
        Value::String(text) if text.chars().any(char::is_control) => {
            Err("holds a control character".to_string())
        }
        Value::String(text) => Ok(text.clone()),
        Value::Number(_) | Value::Bool(_) => Err(format!(
            "must be a string, not {}: quote it so YAML keeps it as written",
            describe_yaml_shape(value)
        )),
        other => Err(format!(
            "must be a string, not {}",
            describe_yaml_shape(other)
        )),
    }
}

/// Who obtains an `oauth2` method's token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuppliedBy {
    /// Whoever launches the capsule supplies the token.
    Controller,
    /// The credential gateway keeps the token fresh, from the operator's `oauth:` entry.
    Gateway,
}

impl SuppliedBy {
    const ALL: [Self; 2] = [Self::Controller, Self::Gateway];

    /// The value as `supplied_by` spells it.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Controller => "controller",
            Self::Gateway => "gateway",
        }
    }
}

/// The most characters, counted as Unicode scalar values, an `auth:` method's `note` may hold.
pub const AUTH_NOTE_MAX_CHARS: usize = 200;

const AUTH_BLOCK_KEYS: [&str; 2] = ["requirement", "methods"];
const AUTH_METHOD_KEYS: [&str; 4] = ["kind", "credential", "endpoint", "note"];
const AUTH_OAUTH2_ONLY_KEYS: [&str; 6] = [
    "scopes",
    "expires",
    "supplied_by",
    "authorize_url",
    "token_url",
    "authorize_params",
];
/// The keys only an `oauth2` method with `supplied_by: gateway` may hold.
const AUTH_SIGN_IN_KEYS: [&str; 3] = ["authorize_url", "token_url", "authorize_params"];

impl ArtifactAuth {
    /// The block as a YAML document whose only top-level key is `auth`, keys in the order
    /// `requirement`, `methods`, and per method `kind`, `credential`, `endpoint`, `scopes`,
    /// `expires`, `supplied_by`, `authorize_url`, `token_url`, `authorize_params`, `note`. An
    /// absent optional field is omitted, and so is an empty `authorize_params`; `methods` is
    /// omitted when it is empty. [`parse_auth`] reads it back to the same value.
    #[must_use]
    pub fn to_manifest_yaml(&self) -> String {
        fn put(map: &mut serde_norway::Mapping, key: &str, value: Value) {
            map.insert(Value::String(key.to_string()), value);
        }
        fn put_text(map: &mut serde_norway::Mapping, key: &str, value: Option<&String>) {
            if let Some(value) = value {
                put(map, key, Value::String(value.clone()));
            }
        }
        let mut block = serde_norway::Mapping::new();
        put(
            &mut block,
            "requirement",
            Value::String(self.requirement.as_str().to_string()),
        );
        if !self.methods.is_empty() {
            let methods = self
                .methods
                .iter()
                .map(|method| {
                    let mut entry = serde_norway::Mapping::new();
                    put(
                        &mut entry,
                        "kind",
                        Value::String(method.kind_str().to_string()),
                    );
                    match method {
                        AuthMethod::ApiKey {
                            credential,
                            endpoint,
                            note,
                        } => {
                            put_text(&mut entry, "credential", Some(credential));
                            put_text(&mut entry, "endpoint", endpoint.as_ref());
                            put_text(&mut entry, "note", note.as_ref());
                        }
                        AuthMethod::OAuth2 {
                            credential,
                            endpoint,
                            scopes,
                            expires,
                            supplied_by,
                            sign_in,
                            note,
                        } => {
                            put_text(&mut entry, "credential", Some(credential));
                            put_text(&mut entry, "endpoint", endpoint.as_ref());
                            if let Some(scopes) = scopes {
                                let scopes = scopes.iter().cloned().map(Value::String).collect();
                                put(&mut entry, "scopes", Value::Sequence(scopes));
                            }
                            if let Some(expires) = expires {
                                put(&mut entry, "expires", Value::Bool(*expires));
                            }
                            if let Some(supplied_by) = supplied_by {
                                put(
                                    &mut entry,
                                    "supplied_by",
                                    Value::String(supplied_by.as_str().to_string()),
                                );
                            }
                            if let Some(sign_in) = sign_in {
                                put_text(&mut entry, "authorize_url", Some(&sign_in.authorize_url));
                                put_text(&mut entry, "token_url", Some(&sign_in.token_url));
                                if !sign_in.authorize_params.is_empty() {
                                    let params = sign_in
                                        .authorize_params
                                        .iter()
                                        .map(|(key, value)| {
                                            (
                                                Value::String(key.clone()),
                                                Value::String(value.clone()),
                                            )
                                        })
                                        .collect();
                                    put(&mut entry, "authorize_params", Value::Mapping(params));
                                }
                            }
                            put_text(&mut entry, "note", note.as_ref());
                        }
                        AuthMethod::EnvToken {
                            credential,
                            endpoint,
                            note,
                        } => {
                            put_text(&mut entry, "credential", credential.as_ref());
                            put_text(&mut entry, "endpoint", endpoint.as_ref());
                            put_text(&mut entry, "note", note.as_ref());
                        }
                    }
                    Value::Mapping(entry)
                })
                .collect();
            put(&mut block, "methods", Value::Sequence(methods));
        }
        let mut root = serde_norway::Mapping::new();
        put(&mut root, AUTH_KEY, Value::Mapping(block));
        serde_norway::to_string(&Value::Mapping(root))
            .expect("a mapping of strings, booleans and sequences serializes")
    }
}

/// Reads the top-level `auth:` block from an artifact's bundled manifest text.
///
/// `Ok(None)` means the manifest has no `auth` key: the artifact has declared nothing, which is
/// not `requirement: none`. `Err` names the dotted field at fault (`auth.methods[0].credential`):
/// the block not a mapping, or holding a key other than `requirement` and `methods`;
/// `requirement` missing or not one of `required`, `optional`, `none`; `methods` present under
/// `none`, or missing, empty or not a sequence of mappings under `required` and `optional`; a
/// method's `kind` missing or not one of `api_key`, `oauth2`, `env_token` (the message lists
/// them); `credential` missing on `api_key` or `oauth2`, or not an upper-case variable name;
/// `endpoint` not written out as `https://` (or `http://` to a loopback host), without a host, or
/// holding whitespace, a control character, a backslash, user information, a query or a
/// fragment; `scopes`, `expires` or `supplied_by` on a method that is not `oauth2`, or of the
/// wrong shape; `authorize_url`, `token_url` or `authorize_params` on any method but an `oauth2`
/// one with `supplied_by: gateway`; on such a method, `authorize_url` or `token_url` missing, or
/// not an `https` URL by the `endpoint` rules (no loopback `http`), and `authorize_params` not a
/// mapping or holding a key or value [`authorize_param_key`] or [`authorize_param_value`] refuses
/// (a bad key is named in the message, escaped; a bad value is never quoted); a `note` over
/// [`AUTH_NOTE_MAX_CHARS`] characters or holding a control character; any other key in a method.
/// A refusal never echoes a
/// `credential` or `endpoint` value, which may be a secret written in the wrong place.
pub fn parse_auth(manifest_yaml: &str) -> Result<Option<ArtifactAuth>, ManifestError> {
    let value = parse_manifest_value(manifest_yaml)?;
    let Some(block) = value
        .as_mapping()
        .and_then(|root| root.get(Value::String(AUTH_KEY.to_string())))
    else {
        return Ok(None);
    };
    let block = block
        .as_mapping()
        .ok_or_else(|| ManifestError::InvalidType {
            field: AUTH_KEY.to_string(),
            expected: "mapping".to_string(),
            got: yaml_type_name(block),
        })?;
    if let Some(extra) = unknown_key(block, &AUTH_BLOCK_KEYS) {
        return Err(ManifestError::InvalidValue {
            field: format!("{AUTH_KEY}.{extra}"),
            message: "is not a key of the auth block; it holds requirement and methods".to_string(),
        });
    }

    let requirement_field = format!("{AUTH_KEY}.requirement");
    let requirement_text =
        required_string(block, "requirement").map_err(|err| prefix_field(err, AUTH_KEY))?;
    let requirement =
        AuthRequirement::parse(&requirement_text).ok_or_else(|| ManifestError::InvalidValue {
            field: requirement_field,
            message: format!(
                "is '{requirement_text}', which is not a requirement; it is one of: {}",
                AuthRequirement::ALL.map(AuthRequirement::as_str).join(", ")
            ),
        })?;

    let methods_field = format!("{AUTH_KEY}.methods");
    let methods_value = block.get(Value::String("methods".to_string()));
    if requirement == AuthRequirement::NoneNeeded {
        if methods_value.is_some() {
            return Err(ManifestError::InvalidValue {
                field: methods_field,
                message: "must be absent when requirement is none".to_string(),
            });
        }
        return Ok(Some(ArtifactAuth {
            requirement,
            methods: Vec::new(),
        }));
    }
    let methods_value = methods_value.ok_or_else(|| ManifestError::MissingField {
        field: methods_field.clone(),
    })?;
    let entries = methods_value
        .as_sequence()
        .ok_or_else(|| ManifestError::InvalidType {
            field: methods_field.clone(),
            expected: "sequence of mappings".to_string(),
            got: yaml_type_name(methods_value),
        })?;
    if entries.is_empty() {
        return Err(ManifestError::InvalidValue {
            field: methods_field,
            message: format!(
                "lists no method; requirement: {} needs at least one",
                requirement.as_str()
            ),
        });
    }
    let methods = entries
        .iter()
        .enumerate()
        .map(|(index, entry)| parse_auth_method(&format!("{methods_field}[{index}]"), entry))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Some(ArtifactAuth {
        requirement,
        methods,
    }))
}

/// The first key of `block` outside `known`, as a field name shows it.
fn unknown_key(block: &serde_norway::Mapping, known: &[&str]) -> Option<String> {
    block
        .keys()
        .find(|key| !key.as_str().is_some_and(|key| known.contains(&key)))
        .map(key_text)
}

fn parse_auth_method(field: &str, entry: &Value) -> Result<AuthMethod, ManifestError> {
    let method = entry
        .as_mapping()
        .ok_or_else(|| ManifestError::InvalidType {
            field: field.to_string(),
            expected: "mapping".to_string(),
            got: yaml_type_name(entry),
        })?;
    let kind = required_string(method, "kind").map_err(|err| prefix_field(err, field))?;
    if !AuthMethod::KINDS.contains(&kind.as_str()) {
        return Err(ManifestError::InvalidValue {
            field: format!("{field}.kind"),
            message: format!(
                "is '{kind}', which is not an auth method kind; the known kinds are: {}",
                AuthMethod::KINDS.join(", ")
            ),
        });
    }
    let oauth2 = kind == "oauth2";
    for key in method.keys() {
        let Some(name) = key.as_str() else {
            return Err(ManifestError::InvalidValue {
                field: format!("{field}.{}", key_text(key)),
                message: "is not a key of an auth method".to_string(),
            });
        };
        if AUTH_METHOD_KEYS.contains(&name) || (oauth2 && AUTH_OAUTH2_ONLY_KEYS.contains(&name)) {
            continue;
        }
        let message = if AUTH_OAUTH2_ONLY_KEYS.contains(&name) {
            format!("is only valid on an oauth2 method; this one is kind: {kind}")
        } else {
            "is not a key of an auth method; it holds kind, credential, endpoint and note, and \
             on oauth2 also scopes, expires, supplied_by, authorize_url, token_url and \
             authorize_params"
                .to_string()
        };
        return Err(ManifestError::InvalidValue {
            field: format!("{field}.{name}"),
            message,
        });
    }

    let credential = auth_credential(field, method)?;
    let endpoint = auth_endpoint(field, method)?;
    let note = auth_note(field, method)?;
    let required_credential = |credential: Option<String>| {
        credential.ok_or_else(|| ManifestError::MissingField {
            field: format!("{field}.credential"),
        })
    };
    Ok(match kind.as_str() {
        "api_key" => AuthMethod::ApiKey {
            credential: required_credential(credential)?,
            endpoint,
            note,
        },
        "oauth2" => {
            let credential = required_credential(credential)?;
            let scopes = auth_scopes(field, method)?;
            let expires = auth_expires(field, method)?;
            let supplied_by = auth_supplied_by(field, method)?;
            AuthMethod::OAuth2 {
                credential,
                endpoint,
                scopes,
                expires,
                supplied_by,
                sign_in: auth_sign_in(field, method, supplied_by)?,
                note,
            }
        }
        _ => AuthMethod::EnvToken {
            credential,
            endpoint,
            note,
        },
    })
}

/// A method's optional string field: `Ok(None)` when absent, `InvalidType` when not a string.
fn auth_string(
    field: &str,
    method: &serde_norway::Mapping,
    key: &str,
) -> Result<Option<String>, ManifestError> {
    let Some(value) = method.get(Value::String(key.to_string())) else {
        return Ok(None);
    };
    value
        .as_str()
        .map(|text| Some(text.to_string()))
        .ok_or_else(|| ManifestError::InvalidType {
            field: format!("{field}.{key}"),
            expected: "string".to_string(),
            got: yaml_type_name(value),
        })
}

fn auth_credential(
    field: &str,
    method: &serde_norway::Mapping,
) -> Result<Option<String>, ManifestError> {
    let credential = auth_string(field, method, "credential")?;
    if let Some(name) = &credential {
        let mut chars = name.chars();
        let valid = chars.next().is_some_and(|first| first.is_ascii_uppercase())
            && chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
        if !valid {
            return Err(ManifestError::InvalidValue {
                field: format!("{field}.credential"),
                message: "must name the variable that holds the credential, never the \
                          credential itself: an upper-case letter, then upper-case letters, \
                          digits or underscores"
                    .to_string(),
            });
        }
    }
    Ok(credential)
}

fn auth_endpoint(
    field: &str,
    method: &serde_norway::Mapping,
) -> Result<Option<String>, ManifestError> {
    let endpoint = auth_string(field, method, "endpoint")?;
    if let Some(text) = &endpoint {
        if let Some(problem) = endpoint_refusal(text) {
            return Err(ManifestError::InvalidValue {
                field: format!("{field}.endpoint"),
                message: problem.to_string(),
            });
        }
    }
    Ok(endpoint)
}

/// Why `text` is not an endpoint an `auth:` method may name. The reason never quotes `text`.
fn endpoint_refusal(text: &str) -> Option<&'static str> {
    url_refusal(text, UrlUse::Endpoint)
}

/// Why `text` is not a sign-in URL (`authorize_url`, `token_url`): the `endpoint` rules with no
/// loopback exception, so `https` only. The reason never quotes `text`.
fn sign_in_url_refusal(text: &str) -> Option<&'static str> {
    url_refusal(text, UrlUse::SignIn)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UrlUse {
    /// `endpoint`: `https`, or `http` to a loopback host.
    Endpoint,
    /// `authorize_url` and `token_url`: `https` only.
    SignIn,
}

fn url_refusal(text: &str, usage: UrlUse) -> Option<&'static str> {
    let place = match usage {
        UrlUse::Endpoint => "must be an https URL, or an http URL to 127.0.0.1, [::1] or localhost",
        UrlUse::SignIn => "must be an https URL; a sign-in URL has no http or loopback exception",
    };
    // The block is packed and read as written, so `text` itself must be the URL: the parser would
    // otherwise accept `https:host`, backslashes and embedded newlines by rewriting them.
    if text
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return Some("holds whitespace, a control character or a backslash");
    }
    if !text
        .split_once("://")
        .is_some_and(|(_, rest)| !rest.starts_with('/'))
    {
        return Some(place);
    }
    match parse_remote_url(text) {
        Ok(url) if usage == UrlUse::SignIn && url.scheme() != "https" => Some(place),
        Ok(url) if url.query().is_some() => {
            Some("carries a query; the URL names no credential and no parameter")
        }
        Ok(url) if url.fragment().is_some() => {
            Some("carries a fragment; the URL names nothing after '#'")
        }
        Ok(_) => None,
        Err(RemoteUrlFault::NoHost) => Some("is a URL with no host"),
        Err(RemoteUrlFault::UserInfo) => {
            Some("carries user information before its host; the URL names no credential")
        }
        Err(
            RemoteUrlFault::Unparsed(_) | RemoteUrlFault::Scheme(_) | RemoteUrlFault::PlainHttp,
        ) => Some(place),
    }
}

/// The sign-in fields of an `oauth2` method: `Some` with `supplied_by: gateway`, where
/// `authorize_url` and `token_url` are required; refused at their own field on any other
/// `oauth2` method.
fn auth_sign_in(
    field: &str,
    method: &serde_norway::Mapping,
    supplied_by: Option<SuppliedBy>,
) -> Result<Option<OAuthSignIn>, ManifestError> {
    if supplied_by != Some(SuppliedBy::Gateway) {
        let present = AUTH_SIGN_IN_KEYS
            .into_iter()
            .find(|key| method.contains_key(Value::String((*key).to_string())));
        let Some(key) = present else {
            return Ok(None);
        };
        let this_one = match supplied_by {
            Some(supplied_by) => format!("this one is supplied_by: {}", supplied_by.as_str()),
            None => "this one has no supplied_by".to_string(),
        };
        return Err(ManifestError::InvalidValue {
            field: format!("{field}.{key}"),
            message: format!("is only valid with supplied_by: gateway; {this_one}"),
        });
    }
    let url = |key: &str| -> Result<String, ManifestError> {
        let text = auth_string(field, method, key)?.ok_or_else(|| ManifestError::MissingField {
            field: format!("{field}.{key}"),
        })?;
        match sign_in_url_refusal(&text) {
            Some(problem) => Err(ManifestError::InvalidValue {
                field: format!("{field}.{key}"),
                message: problem.to_string(),
            }),
            None => Ok(text),
        }
    };
    Ok(Some(OAuthSignIn {
        authorize_url: url("authorize_url")?,
        token_url: url("token_url")?,
        authorize_params: auth_authorize_params(field, method)?,
    }))
}

fn auth_authorize_params(
    field: &str,
    method: &serde_norway::Mapping,
) -> Result<BTreeMap<String, String>, ManifestError> {
    let params_field = format!("{field}.authorize_params");
    let Some(value) = method.get(Value::String("authorize_params".to_string())) else {
        return Ok(BTreeMap::new());
    };
    let params = value
        .as_mapping()
        .ok_or_else(|| ManifestError::InvalidType {
            field: params_field.clone(),
            expected: "mapping of parameter names to strings".to_string(),
            got: yaml_type_name(value),
        })?;
    let mut checked = BTreeMap::new();
    for (key, value) in params {
        let Some(name) = key.as_str() else {
            return Err(ManifestError::InvalidValue {
                field: params_field,
                message: format!(
                    "has a key that is {}; a parameter name is a string",
                    describe_yaml_shape(key)
                ),
            });
        };
        if let Err(reason) = authorize_param_key(name) {
            return Err(ManifestError::InvalidValue {
                field: params_field,
                message: format!("has the key \"{}\": {reason}", name.escape_debug()),
            });
        }
        let value = authorize_param_value(value).map_err(|reason| ManifestError::InvalidValue {
            field: format!("{params_field}.{name}"),
            message: reason,
        })?;
        checked.insert(name.to_string(), value);
    }
    Ok(checked)
}

fn auth_note(field: &str, method: &serde_norway::Mapping) -> Result<Option<String>, ManifestError> {
    let note = auth_string(field, method, "note")?;
    if let Some(text) = &note {
        if text.chars().count() > AUTH_NOTE_MAX_CHARS || text.chars().any(char::is_control) {
            return Err(ManifestError::InvalidValue {
                field: format!("{field}.note"),
                message: format!(
                    "must be at most {AUTH_NOTE_MAX_CHARS} characters with no control character"
                ),
            });
        }
    }
    Ok(note)
}

fn auth_scopes(
    field: &str,
    method: &serde_norway::Mapping,
) -> Result<Option<Vec<String>>, ManifestError> {
    let scopes_field = format!("{field}.scopes");
    let Some(value) = method.get(Value::String("scopes".to_string())) else {
        return Ok(None);
    };
    let entries = value
        .as_sequence()
        .ok_or_else(|| ManifestError::InvalidType {
            field: scopes_field.clone(),
            expected: "sequence of strings".to_string(),
            got: yaml_type_name(value),
        })?;
    entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let entry_field = format!("{scopes_field}[{index}]");
            let scope = entry.as_str().ok_or_else(|| ManifestError::InvalidType {
                field: entry_field.clone(),
                expected: "string".to_string(),
                got: yaml_type_name(entry),
            })?;
            if scope.is_empty() {
                return Err(ManifestError::InvalidValue {
                    field: entry_field,
                    message: "is empty; a scope is a non-empty string".to_string(),
                });
            }
            Ok(scope.to_string())
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
}

fn auth_expires(
    field: &str,
    method: &serde_norway::Mapping,
) -> Result<Option<bool>, ManifestError> {
    let Some(value) = method.get(Value::String("expires".to_string())) else {
        return Ok(None);
    };
    value
        .as_bool()
        .map(Some)
        .ok_or_else(|| ManifestError::InvalidType {
            field: format!("{field}.expires"),
            expected: "boolean".to_string(),
            got: yaml_type_name(value),
        })
}

/// The top-level key of an artifact's [`UpstreamAuth`] block.
pub(crate) const UPSTREAM_AUTH_BLOCK: &str = "upstream_auth";

/// Whether the manifest's top level has an `upstream_auth` key, whatever it holds: a mapping, a
/// scalar or null. Whether the block is usable is [`parse_upstream_auth`]'s question, asked only
/// at launch.
pub fn declares_upstream_auth(manifest_yaml: &str) -> Result<bool, ManifestError> {
    Ok(declares_top_level_key(
        &parse_manifest_value(manifest_yaml)?,
        UPSTREAM_AUTH_BLOCK,
    ))
}

/// Whether `value` is a mapping with `key` among its keys.
pub(crate) fn declares_top_level_key(value: &Value, key: &str) -> bool {
    value
        .as_mapping()
        .is_some_and(|root| root.contains_key(Value::String(key.to_string())))
}

/// Refuses an `auth:` block that needs a credential the credential gateway presents when the
/// manifest has no `upstream_auth:` block saying how.
///
/// `Err` names `auth.methods[i].kind` for the first `api_key` or `oauth2` method when
/// `requirement` is `required` or `optional` and `declares_upstream_auth` is `false`. An
/// `env_token` method is the artifact's own to read, and `requirement: none` takes no key, so
/// neither needs `upstream_auth:`.
pub fn refuse_key_method_without_upstream_auth(
    auth: &ArtifactAuth,
    declares_upstream_auth: bool,
) -> Result<(), ManifestError> {
    if declares_upstream_auth || auth.requirement == AuthRequirement::NoneNeeded {
        return Ok(());
    }
    let gateway_presented = auth.methods.iter().position(|method| {
        matches!(
            method,
            AuthMethod::ApiKey { .. } | AuthMethod::OAuth2 { .. }
        )
    });
    let Some(index) = gateway_presented else {
        return Ok(());
    };
    Err(ManifestError::InvalidValue {
        field: format!("{AUTH_KEY}.methods[{index}].kind"),
        message: format!(
            "is '{}', a key the credential gateway presents, and the manifest has no \
             '{UPSTREAM_AUTH_BLOCK}' block saying how; a capsule entry that gives this artifact a \
             'gateway:' is refused at launch with E-RUN-025",
            auth.methods[index].kind_str()
        ),
    })
}

fn auth_supplied_by(
    field: &str,
    method: &serde_norway::Mapping,
) -> Result<Option<SuppliedBy>, ManifestError> {
    let Some(text) = auth_string(field, method, "supplied_by")? else {
        return Ok(None);
    };
    SuppliedBy::ALL
        .into_iter()
        .find(|supplied_by| supplied_by.as_str() == text)
        .map(Some)
        .ok_or_else(|| ManifestError::InvalidValue {
            field: format!("{field}.supplied_by"),
            message: format!(
                "is '{text}'; it is one of: {}",
                SuppliedBy::ALL.map(SuppliedBy::as_str).join(", ")
            ),
        })
}

#[cfg(test)]
mod provider_tool_tests {
    use super::*;

    fn tool(block: &str) -> String {
        format!("name: computer\nversion: 0.1.0\nruntime: tool\n{block}")
    }

    fn refusal(manifest: &str) -> String {
        parse_provider_tool(manifest)
            .expect_err("the block is refused")
            .to_string()
    }

    const VALID: &str = "provider_tool:\n  kind: computer\n  display_width: 1280\n  \
                         display_height: 800\n";

    #[test]
    fn provider_tool_absent_is_none() {
        assert_eq!(parse_provider_tool(&tool("")).unwrap(), None);
        assert_eq!(parse_provider_tool("").unwrap(), None);
    }

    #[test]
    fn provider_tool_a_computer_block_parses_as_declared() {
        let declared = parse_provider_tool(&tool(VALID)).unwrap().unwrap();
        assert_eq!(
            declared,
            ProviderTool {
                kind: ProviderToolKind::Computer,
                display_width: 1280,
                display_height: 800,
            }
        );
        assert_eq!(
            declared.to_json(),
            serde_json::json!({"kind": "computer", "display_width": 1280, "display_height": 800})
        );
        let edges = parse_provider_tool(&tool(
            "provider_tool:\n  kind: computer\n  display_width: 1\n  display_height: 65535\n",
        ))
        .unwrap()
        .unwrap();
        assert_eq!((edges.display_width, edges.display_height), (1, 65535));
    }

    #[test]
    fn provider_tool_a_malformed_block_is_refused_naming_the_field() {
        for (block, expected) in [
            (
                "provider_tool: computer\n",
                "field 'provider_tool' has invalid type (expected mapping, got string)",
            ),
            (
                "provider_tool:\n",
                "field 'provider_tool' has invalid type (expected mapping, got null)",
            ),
            (
                "provider_tool:\n  display_width: 1280\n  display_height: 800\n",
                "missing required field 'provider_tool.kind'",
            ),
            (
                "provider_tool:\n  kind: phone\n  display_width: 1280\n  display_height: 800\n",
                "field 'provider_tool.kind' is 'phone', which is not a provider tool kind; the \
                 known kinds are: computer",
            ),
            (
                "provider_tool:\n  kind: 3\n  display_width: 1280\n  display_height: 800\n",
                "field 'provider_tool.kind' has invalid type (expected string, got number)",
            ),
            (
                "provider_tool:\n  kind: computer\n  display_height: 800\n",
                "missing required field 'provider_tool.display_width'",
            ),
            (
                "provider_tool:\n  kind: computer\n  display_width: 1280\n",
                "missing required field 'provider_tool.display_height'",
            ),
            (
                "provider_tool:\n  kind: computer\n  display_width: 0\n  display_height: 800\n",
                "field 'provider_tool.display_width' must be an integer from 1 to 65535",
            ),
            (
                "provider_tool:\n  kind: computer\n  display_width: 1280\n  display_height: \
                 65536\n",
                "field 'provider_tool.display_height' must be an integer from 1 to 65535",
            ),
            (
                "provider_tool:\n  kind: computer\n  display_width: 65536\n  display_height: 800\n",
                "field 'provider_tool.display_width' must be an integer from 1 to 65535",
            ),
            (
                "provider_tool:\n  kind: computer\n  display_width: \"1280\"\n  display_height: \
                 800\n",
                "field 'provider_tool.display_width' has invalid type (expected integer, got \
                 string)",
            ),
            (
                "provider_tool:\n  kind: computer\n  display_width: 1280.5\n  display_height: \
                 800\n",
                "field 'provider_tool.display_width' has invalid type (expected integer, got \
                 number)",
            ),
            (
                "provider_tool:\n  kind: computer\n  display_width: 1280\n  display_height: \
                 800.0\n",
                "field 'provider_tool.display_height' has invalid type (expected integer, got \
                 number)",
            ),
            (
                "provider_tool:\n  kind: computer\n  display_width: -1\n  display_height: 800\n",
                "field 'provider_tool.display_width' has invalid type (expected integer, got \
                 number)",
            ),
            (
                "provider_tool:\n  kind: computer\n  display_width: 1280\n  display_height: \
                 800\n  dpi: 2\n",
                "field 'provider_tool.dpi' is not a key of a computer provider tool; it holds \
                 kind, display_width and display_height",
            ),
        ] {
            let message = refusal(&tool(block));
            assert!(message.contains(expected), "{block:?}: {message}");
        }
    }

    #[test]
    fn provider_tool_on_a_driver_hook_or_skill_is_refused() {
        for runtime in ["driver", "hook", "skill"] {
            let message = refusal(&format!(
                "name: x\nversion: 0.1.0\nruntime: {runtime}\n{VALID}"
            ));
            assert!(
                message.contains(&format!(
                    "field 'provider_tool' is only valid on an artifact whose runtime is tool; \
                     this one is runtime: {runtime}"
                )),
                "{runtime}: {message}"
            );
        }
    }
}

#[cfg(test)]
mod artifact_auth_tests {
    use super::*;

    const TOOL: &str = "name: search\nversion: 0.1.0\nruntime: tool\n";

    /// The block in its three documented shapes, as an author writes them, comments included.
    const API_KEY: &str = "auth:\n  requirement: required        # required | optional | none\n  \
        methods:                     # any one method satisfies the requirement\n    \
        - kind: api_key            # api_key | oauth2 | env_token\n      \
        credential: TAVILY_API_KEY\n      endpoint: https://api.tavily.com\n";
    const OAUTH2: &str = "auth:\n  requirement: required\n  methods:\n    - kind: oauth2\n      \
        credential: GOOGLE_CALENDAR_TOKEN\n      endpoint: https://www.googleapis.com\n      \
        scopes: [https://www.googleapis.com/auth/calendar.readonly]\n      expires: true\n      \
        supplied_by: controller    # controller | gateway\n";
    const NONE: &str = "auth:\n  requirement: none\n";
    /// The `supplied_by: gateway` example: Murmur keeps the token fresh from a sign in.
    const GATEWAY: &str = "auth:\n  requirement: required\n  methods:\n    - kind: oauth2\n      \
        credential: GOOGLE_CALENDAR_TOKEN\n      endpoint: https://www.googleapis.com\n      \
        scopes: [https://www.googleapis.com/auth/calendar.readonly]\n      \
        supplied_by: gateway\n      \
        authorize_url: https://accounts.google.com/o/oauth2/v2/auth\n      \
        token_url: https://oauth2.googleapis.com/token\n      authorize_params:\n        \
        access_type: offline\n        prompt: consent\n";

    fn tool(block: &str) -> String {
        format!("{TOOL}{block}")
    }

    /// An `api_key` method with `extra` appended to it.
    fn api_key_with(extra: &str) -> String {
        tool(&format!(
            "auth:\n  requirement: required\n  methods:\n    - kind: api_key\n      \
             credential: TAVILY_API_KEY\n{extra}"
        ))
    }

    fn method_with(kind: &str, extra: &str) -> String {
        tool(&format!(
            "auth:\n  requirement: optional\n  methods:\n    - kind: {kind}\n{extra}"
        ))
    }

    #[test]
    fn artifact_auth_the_card_examples_parse_and_round_trip() {
        let cases = [
            (
                API_KEY,
                ArtifactAuth {
                    requirement: AuthRequirement::Required,
                    methods: vec![AuthMethod::ApiKey {
                        credential: "TAVILY_API_KEY".to_string(),
                        endpoint: Some("https://api.tavily.com".to_string()),
                        note: None,
                    }],
                },
            ),
            (
                OAUTH2,
                ArtifactAuth {
                    requirement: AuthRequirement::Required,
                    methods: vec![AuthMethod::OAuth2 {
                        credential: "GOOGLE_CALENDAR_TOKEN".to_string(),
                        endpoint: Some("https://www.googleapis.com".to_string()),
                        scopes: Some(vec![
                            "https://www.googleapis.com/auth/calendar.readonly".to_string()
                        ]),
                        expires: Some(true),
                        supplied_by: Some(SuppliedBy::Controller),
                        sign_in: None,
                        note: None,
                    }],
                },
            ),
            (
                GATEWAY,
                ArtifactAuth {
                    requirement: AuthRequirement::Required,
                    methods: vec![AuthMethod::OAuth2 {
                        credential: "GOOGLE_CALENDAR_TOKEN".to_string(),
                        endpoint: Some("https://www.googleapis.com".to_string()),
                        scopes: Some(vec![
                            "https://www.googleapis.com/auth/calendar.readonly".to_string()
                        ]),
                        expires: None,
                        supplied_by: Some(SuppliedBy::Gateway),
                        sign_in: Some(OAuthSignIn {
                            authorize_url: "https://accounts.google.com/o/oauth2/v2/auth"
                                .to_string(),
                            token_url: "https://oauth2.googleapis.com/token".to_string(),
                            authorize_params: BTreeMap::from([
                                ("access_type".to_string(), "offline".to_string()),
                                ("prompt".to_string(), "consent".to_string()),
                            ]),
                        }),
                        note: None,
                    }],
                },
            ),
            (
                "auth:\n  requirement: optional\n  methods:\n    - kind: oauth2\n      \
                 credential: A\n      supplied_by: gateway\n      \
                 authorize_url: https://auth.example.com/authorize\n      \
                 token_url: https://auth.example.com:8443/oauth/token\n    \
                 - kind: oauth2\n      credential: B\n      supplied_by: gateway\n      \
                 authorize_url: https://127.0.0.1:9/authorize\n      \
                 token_url: https://127.0.0.1:9/token\n      authorize_params: {}\n    \
                 - kind: oauth2\n      credential: C\n",
                ArtifactAuth {
                    requirement: AuthRequirement::Optional,
                    methods: vec![
                        AuthMethod::OAuth2 {
                            credential: "A".to_string(),
                            endpoint: None,
                            scopes: None,
                            expires: None,
                            supplied_by: Some(SuppliedBy::Gateway),
                            sign_in: Some(OAuthSignIn {
                                authorize_url: "https://auth.example.com/authorize".to_string(),
                                token_url: "https://auth.example.com:8443/oauth/token".to_string(),
                                authorize_params: BTreeMap::new(),
                            }),
                            note: None,
                        },
                        AuthMethod::OAuth2 {
                            credential: "B".to_string(),
                            endpoint: None,
                            scopes: None,
                            expires: None,
                            supplied_by: Some(SuppliedBy::Gateway),
                            sign_in: Some(OAuthSignIn {
                                authorize_url: "https://127.0.0.1:9/authorize".to_string(),
                                token_url: "https://127.0.0.1:9/token".to_string(),
                                authorize_params: BTreeMap::new(),
                            }),
                            note: None,
                        },
                        AuthMethod::OAuth2 {
                            credential: "C".to_string(),
                            endpoint: None,
                            scopes: None,
                            expires: None,
                            supplied_by: None,
                            sign_in: None,
                            note: None,
                        },
                    ],
                },
            ),
            (
                NONE,
                ArtifactAuth {
                    requirement: AuthRequirement::NoneNeeded,
                    methods: Vec::new(),
                },
            ),
            (
                "auth:\n  requirement: optional\n  methods:\n    - kind: env_token\n    \
                 - kind: oauth2\n      credential: T\n      supplied_by: gateway\n      \
                 authorize_url: https://a.example.com/auth\n      \
                 token_url: https://a.example.com/token\n      \
                 scopes: []\n      expires: false\n      note: \"refresh: weekly, über 'x'\"\n    \
                 - kind: api_key\n      credential: K_2\n      endpoint: http://[::1]:9/v1\n",
                ArtifactAuth {
                    requirement: AuthRequirement::Optional,
                    methods: vec![
                        AuthMethod::EnvToken {
                            credential: None,
                            endpoint: None,
                            note: None,
                        },
                        AuthMethod::OAuth2 {
                            credential: "T".to_string(),
                            endpoint: None,
                            scopes: Some(Vec::new()),
                            expires: Some(false),
                            supplied_by: Some(SuppliedBy::Gateway),
                            sign_in: Some(OAuthSignIn {
                                authorize_url: "https://a.example.com/auth".to_string(),
                                token_url: "https://a.example.com/token".to_string(),
                                authorize_params: BTreeMap::new(),
                            }),
                            note: Some("refresh: weekly, über 'x'".to_string()),
                        },
                        AuthMethod::ApiKey {
                            credential: "K_2".to_string(),
                            endpoint: Some("http://[::1]:9/v1".to_string()),
                            note: None,
                        },
                    ],
                },
            ),
        ];
        for (block, expected) in cases {
            assert_eq!(
                parse_auth(&tool(block)).unwrap(),
                Some(expected.clone()),
                "{block}"
            );
            let written = expected.to_manifest_yaml();
            assert_eq!(parse_auth(&written).unwrap(), Some(expected), "{written}");
        }
        assert_eq!(parse_auth(TOOL).unwrap(), None);
        assert_eq!(parse_auth("").unwrap(), None);

        for endpoint in [
            "http://127.0.0.1:8080",
            "http://[::1]",
            "http://localhost",
            "https://api.tavily.com/v1/search",
        ] {
            parse_auth(&api_key_with(&format!("      endpoint: {endpoint}\n")))
                .unwrap_or_else(|err| panic!("{endpoint}: {err}"));
        }
        let longest = "é".repeat(AUTH_NOTE_MAX_CHARS);
        parse_auth(&api_key_with(&format!("      note: {longest}\n"))).unwrap();
    }

    /// A `supplied_by: gateway` method with both URLs, `field` replaced by `value` (or removed
    /// when `value` is `None`).
    fn gateway_with(field: &str, value: Option<&str>) -> String {
        let mut lines = vec![
            (
                "authorize_url",
                "https://accounts.example.com/auth".to_string(),
            ),
            ("token_url", "https://oauth2.example.com/token".to_string()),
        ];
        lines.retain(|(key, _)| *key != field);
        if let Some(value) = value {
            lines.push((field, value.to_string()));
        }
        let extra: String = lines
            .iter()
            .map(|(key, value)| format!("      {key}: {value}\n"))
            .collect();
        method_with(
            "oauth2",
            &format!("      credential: T\n      supplied_by: gateway\n{extra}"),
        )
    }

    /// The malformed `authorize_url`, `token_url` and `authorize_params` rows, each naming its
    /// field.
    fn sign_in_cases() -> Vec<(String, String)> {
        let mut cases = Vec::new();
        for field in ["authorize_url", "token_url"] {
            let at = format!("'auth.methods[0].{field}'");
            cases.push((gateway_with(field, None), at.clone()));
            for bad in [
                "http://127.0.0.1:9/token",
                "\"http://[::1]/t\"",
                "http://localhost/t",
                "http://auth.example.com/t",
                "https://user:sk-live-pw@auth.example.com",
                "\"https://auth.example.com/t?client_secret=sk-live-q\"",
                "\"https://auth.example.com/t#sk-live-f\"",
                "\" https://auth.example.com/t\"",
                "\"https://auth.exa\\nmple.com/sk-live-n\"",
                "\"https://auth.example.com/\\u001b[2J\"",
                "'https:\\\\auth.example.com'",
                "\"https:auth.example.com\"",
                "https:///t",
                "\"javascript:alert(1)\"",
                "7",
                "[https://auth.example.com/t]",
            ] {
                cases.push((gateway_with(field, Some(bad)), at.clone()));
            }
        }
        let params = "'auth.methods[0].authorize_params'".to_string();
        let with_params = |value: &str| gateway_with("authorize_params", Some(value));
        cases.push((with_params("sk-live-string"), params.clone()));
        cases.push((with_params("[access_type]"), params.clone()));
        for key in ["Access_Type", "access-type", "\"\"", "\"a\\u001bb\""]
            .into_iter()
            .chain(RESERVED_AUTHORIZE_PARAMS)
        {
            cases.push((with_params(&format!("{{{key}: x}}")), params.clone()));
        }
        for value in [
            "\"sk-live-x\\n\"",
            "\"\\u001b[2J\"",
            "1",
            "true",
            "null",
            "[a]",
            "{a: b}",
        ] {
            cases.push((
                with_params(&format!("{{access_type: {value}}}")),
                "'auth.methods[0].authorize_params.access_type'".to_string(),
            ));
        }
        // On any method but a gateway oauth2 one, each field is refused at its own name.
        for (field, value) in [
            ("authorize_url", "https://accounts.example.com/auth"),
            ("token_url", "https://oauth2.example.com/token"),
            ("authorize_params", "{access_type: offline}"),
        ] {
            let at = format!("'auth.methods[0].{field}'");
            for manifest in [
                method_with(
                    "oauth2",
                    &format!(
                        "      credential: T\n      supplied_by: controller\n      \
                         {field}: {value}\n"
                    ),
                ),
                method_with(
                    "oauth2",
                    &format!("      credential: T\n      {field}: {value}\n"),
                ),
                api_key_with(&format!("      {field}: {value}\n")),
                method_with("env_token", &format!("      {field}: {value}\n")),
            ] {
                cases.push((manifest, at.clone()));
            }
        }
        cases
    }

    #[test]
    fn artifact_auth_a_malformed_block_is_refused_naming_the_field() {
        let long_note = format!("      note: {}\n", "a".repeat(AUTH_NOTE_MAX_CHARS + 1));
        let sign_in_cases = sign_in_cases();
        let mut cases: Vec<(String, &str)> = vec![
            (tool("auth:\n"), "'auth'"),
            (tool("auth: required\n"), "'auth'"),
            (tool("auth:\n  methods: []\n"), "'auth.requirement'"),
            (tool("auth:\n  requirement: maybe\n"), "'auth.requirement'"),
            (tool("auth:\n  requirement: [none]\n"), "'auth.requirement'"),
            (
                tool("auth:\n  requirement: none\n  methods: []\n"),
                "'auth.methods'",
            ),
            (tool("auth:\n  requirement: required\n"), "'auth.methods'"),
            (
                tool("auth:\n  requirement: required\n  methods: []\n"),
                "'auth.methods'",
            ),
            (
                tool("auth:\n  requirement: optional\n  methods: api_key\n"),
                "'auth.methods'",
            ),
            (
                tool("auth:\n  requirement: required\n  methods:\n    - api_key\n"),
                "'auth.methods[0]'",
            ),
            (
                tool("auth:\n  requirement: required\n  methods:\n    - credential: K\n"),
                "'auth.methods[0].kind'",
            ),
            (
                method_with("bearer", "      credential: K\n"),
                "'auth.methods[0].kind'",
            ),
            (method_with("api_key", ""), "'auth.methods[0].credential'"),
            (method_with("oauth2", ""), "'auth.methods[0].credential'"),
            (
                method_with("api_key", "      credential: tavily_api_key\n"),
                "'auth.methods[0].credential'",
            ),
            (
                method_with("api_key", "      credential: sk-live-abc123\n"),
                "'auth.methods[0].credential'",
            ),
            (
                method_with("api_key", "      credential: \"${TAVILY_API_KEY}\"\n"),
                "'auth.methods[0].credential'",
            ),
            (
                method_with("env_token", "      credential: _TOKEN\n"),
                "'auth.methods[0].credential'",
            ),
            (
                api_key_with("      endpoint: http://api.tavily.com\n"),
                "'auth.methods[0].endpoint'",
            ),
            (
                api_key_with("      endpoint: ftp://x\n"),
                "'auth.methods[0].endpoint'",
            ),
            (
                api_key_with("      endpoint: api.tavily.com\n"),
                "'auth.methods[0].endpoint'",
            ),
            (
                api_key_with("      endpoint: https://user:sk-live-pw@api.tavily.com\n"),
                "'auth.methods[0].endpoint'",
            ),
            (
                api_key_with("      endpoint: https://api.tavily.com/?key=sk-live-q\n"),
                "'auth.methods[0].endpoint'",
            ),
            (
                api_key_with("      endpoint: https://api.tavily.com/#k\n"),
                "'auth.methods[0].endpoint'",
            ),
            (
                api_key_with("      endpoint: \"https:api.tavily.com\"\n"),
                "'auth.methods[0].endpoint'",
            ),
            (
                api_key_with("      endpoint: https:///api.tavily.com\n"),
                "'auth.methods[0].endpoint'",
            ),
            (
                api_key_with("      endpoint: 'https:\\\\api.tavily.com'\n"),
                "'auth.methods[0].endpoint'",
            ),
            (
                api_key_with("      endpoint: \" https://api.tavily.com\"\n"),
                "'auth.methods[0].endpoint'",
            ),
            (
                api_key_with("      endpoint: \"https://api.ta\\nvily.com\"\n"),
                "'auth.methods[0].endpoint'",
            ),
            (
                api_key_with("      scopes: [read]\n"),
                "'auth.methods[0].scopes'",
            ),
            (
                method_with("env_token", "      expires: true\n"),
                "'auth.methods[0].expires'",
            ),
            (
                api_key_with("      supplied_by: controller\n"),
                "'auth.methods[0].supplied_by'",
            ),
            (
                method_with("oauth2", "      credential: T\n      supplied_by: me\n"),
                "'auth.methods[0].supplied_by'",
            ),
            (
                method_with("oauth2", "      credential: T\n      expires: \"yes\"\n"),
                "'auth.methods[0].expires'",
            ),
            (
                method_with("oauth2", "      credential: T\n      scopes: read\n"),
                "'auth.methods[0].scopes'",
            ),
            (
                method_with(
                    "oauth2",
                    "      credential: T\n      scopes: [read, \"\"]\n",
                ),
                "'auth.methods[0].scopes[1]'",
            ),
            (
                method_with("oauth2", "      credential: T\n      scopes: [7]\n"),
                "'auth.methods[0].scopes[0]'",
            ),
            (api_key_with(&long_note), "'auth.methods[0].note'"),
            (
                api_key_with("      note: \"one\\ntwo\"\n"),
                "'auth.methods[0].note'",
            ),
            (
                api_key_with("      header: Authorization\n"),
                "'auth.methods[0].header'",
            ),
            (
                tool("auth:\n  requirement: none\n  extra: 1\n"),
                "'auth.extra'",
            ),
            (
                tool(
                    "auth:\n  requirement: optional\n  methods:\n    - kind: env_token\n    \
                     - kind: api_key\n",
                ),
                "'auth.methods[1].credential'",
            ),
        ];
        cases.extend(
            sign_in_cases
                .iter()
                .map(|(manifest, field)| (manifest.clone(), field.as_str())),
        );
        for (manifest, field) in cases {
            let message = parse_auth(&manifest)
                .expect_err("the block is refused")
                .to_string();
            assert!(
                message.contains(field),
                "{manifest:?}: expected {field} in {message}"
            );
            // A credential or endpoint value may be a secret written in the wrong place.
            assert!(
                !message.contains("sk-live"),
                "{manifest:?} echoes a value: {message}"
            );
            assert!(
                !message.contains(['\u{1b}', '\n']),
                "{manifest:?} carries a control character: {message:?}"
            );
        }
    }
}

#[cfg(test)]
mod auth_upstream_auth_tests {
    use super::*;

    const UPSTREAM_AUTH: &str =
        "upstream_auth:\n  header: Authorization\n  value: \"Bearer {key}\"\n";

    fn manifest(blocks: &str) -> String {
        format!("name: search\nversion: 0.1.0\nruntime: tool\n{blocks}")
    }

    #[test]
    fn a_key_method_without_upstream_auth_is_refused_at_its_kind() {
        let api_key = "auth:\n  requirement: required\n  methods:\n    - kind: api_key\n      \
                       credential: TAVILY_API_KEY\n";
        let oauth2 = "auth:\n  requirement: optional\n  methods:\n    - kind: oauth2\n      \
                      credential: CALENDAR_TOKEN\n      supplied_by: controller\n";
        let env_then_key =
            "auth:\n  requirement: required\n  methods:\n    - kind: env_token\n    \
                            - kind: api_key\n      credential: TAVILY_API_KEY\n";
        let env_token = "auth:\n  requirement: required\n  methods:\n    - kind: env_token\n";
        let gateway = "auth:\n  requirement: required\n  methods:\n    - kind: oauth2\n      \
                       credential: CALENDAR_TOKEN\n      supplied_by: gateway\n      \
                       authorize_url: https://accounts.example.com/auth\n      \
                       token_url: https://oauth2.example.com/token\n";
        let none = "auth:\n  requirement: none\n";
        // (auth block, upstream_auth block, the field a refusal names)
        let cases = [
            (api_key, "", Some("auth.methods[0].kind")),
            (oauth2, "", Some("auth.methods[0].kind")),
            (gateway, "", Some("auth.methods[0].kind")),
            (gateway, UPSTREAM_AUTH, None),
            (env_then_key, "", Some("auth.methods[1].kind")),
            (env_token, "", None),
            (none, "", None),
            (none, UPSTREAM_AUTH, None),
            (api_key, UPSTREAM_AUTH, None),
        ];
        for (auth_block, upstream_block, refused_at) in cases {
            let yaml = manifest(&format!("{auth_block}{upstream_block}"));
            let auth = parse_auth(&yaml)
                .expect("the auth block parses")
                .expect("the auth block is present");
            let declared = declares_upstream_auth(&yaml).expect("the manifest parses");
            let outcome = refuse_key_method_without_upstream_auth(&auth, declared);
            match refused_at {
                Some(field) => {
                    let err = outcome.expect_err(&format!("refused: {yaml}"));
                    assert!(
                        err.to_string().contains(&format!("'{field}'")),
                        "{yaml}\nnames {field}: {err}"
                    );
                }
                None => outcome.unwrap_or_else(|err| panic!("{yaml}\naccepted, got: {err}")),
            }
        }

        let presence = [
            (UPSTREAM_AUTH, true),
            ("upstream_auth: x\n", true),
            ("upstream_auth:\n", true),
            ("", false),
        ];
        for (block, present) in presence {
            let yaml = manifest(block);
            assert_eq!(declares_upstream_auth(&yaml).unwrap(), present, "{yaml}");
        }
    }
}

#[cfg(test)]
mod model_limits_tests {
    use super::*;

    fn driver(models: &str) -> String {
        format!("name: drv\nversion: 0.1.0\nruntime: driver\n{models}")
    }

    /// `parse_model_limits`'s refusal of `yaml`, which `serves_only_listed_models` refuses too.
    fn refused(yaml: &str) -> String {
        let message = parse_model_limits(yaml)
            .expect_err("the table is refused")
            .to_string();
        assert_eq!(
            parse_inference_settings(yaml).map_err(|err| err.to_string()),
            Err(message.clone()),
            "parse_inference_settings refuses what parse_model_limits does"
        );
        assert_eq!(
            serves_only_listed_models(yaml).map_err(|err| err.to_string()),
            Err(message.clone()),
            "{yaml:?}"
        );
        message
    }

    fn refusal(models: &str) -> String {
        refused(&driver(models))
    }

    #[test]
    fn a_table_maps_each_exact_model_id_to_its_limits() {
        let table = parse_model_limits(&driver(
            "models:\n  glm-5.3:\n    max_output_tokens: 131072\n    context_window: 200000\n  \
             GLM-5.3-2026:\n    max_output_tokens: 1\n    context_window: 4294967295\n",
        ))
        .unwrap();
        assert_eq!(
            table.get("glm-5.3"),
            Some(&ModelLimits {
                max_output_tokens: 131_072,
                context_window: 200_000,
                max_input_tokens: None,
                vision: None,
            })
        );
        assert_eq!(table["GLM-5.3-2026"].context_window, u32::MAX);
        assert_eq!(table.get("glm-5"), None);

        let listed = "models:\n  m:\n    max_output_tokens: 10\n    context_window: 20\n";
        for (flag, models, only_listed) in [
            ("", listed, true),
            ("serves_only_listed_models: false\n", listed, false),
            ("serves_only_listed_models: true\n", listed, true),
            ("", "", false),
            ("", "models: {}\n", false),
            ("serves_only_listed_models: false\n", "", false),
        ] {
            let yaml = driver(&format!("{flag}{models}"));
            assert_eq!(
                parse_model_limits(&yaml).unwrap().len(),
                usize::from(models == listed),
                "{yaml:?}"
            );
            assert_eq!(
                serves_only_listed_models(&yaml).unwrap(),
                only_listed,
                "{yaml:?}"
            );
        }
    }

    #[test]
    fn an_entry_may_declare_an_input_ceiling_up_to_its_window() {
        let table = parse_model_limits(&driver(
            "models:\n  gpt-5.6:\n    max_output_tokens: 128000\n    context_window: 1050000\n    \
             max_input_tokens: 922000\n  at-window:\n    max_output_tokens: 10\n    \
             context_window: 400000\n    max_input_tokens: 400000\n  none:\n    \
             max_output_tokens: 10\n    context_window: 20\n",
        ))
        .unwrap();
        assert_eq!(
            table["gpt-5.6"],
            ModelLimits {
                max_output_tokens: 128_000,
                context_window: 1_050_000,
                max_input_tokens: Some(922_000),
                vision: None,
            }
        );
        assert_eq!(table["at-window"].max_input_tokens, Some(400_000));
        assert_eq!(table["none"].max_input_tokens, None);
    }

    #[test]
    fn no_models_key_is_an_empty_table() {
        assert!(parse_model_limits(&driver("")).unwrap().is_empty());
        assert!(
            parse_model_limits("name: t\nversion: 0.1.0\nruntime: tool\n")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn a_malformed_table_is_refused_naming_the_field() {
        for (models, expected) in [
            ("models: [a]\n", "field 'models' has invalid type (expected mapping"),
            ("models:\n", "field 'models' has invalid type"),
            ("models:\n  m: 5\n", "field 'models.m' has invalid type (expected mapping"),
            (
                "models:\n  m:\n    max_output_tokens: 10\n",
                "missing required field 'models.m.context_window'",
            ),
            (
                "models:\n  m:\n    max_output_tokens: 0\n    context_window: 10\n",
                "field 'models.m.max_output_tokens' must be an integer from 1 to 4294967295",
            ),
            (
                "models:\n  m:\n    max_output_tokens: 10\n    context_window: 4294967296\n",
                "field 'models.m.context_window' must be an integer from 1 to 4294967295",
            ),
            (
                "models:\n  m:\n    max_output_tokens: -1\n    context_window: 10\n",
                "field 'models.m.max_output_tokens' has invalid type (expected integer",
            ),
            (
                "models:\n  m:\n    max_output_tokens: \"10\"\n    context_window: 10\n",
                "field 'models.m.max_output_tokens' has invalid type (expected integer, got string)",
            ),
            (
                "models:\n  m:\n    max_output_tokens: 10\n    context_window: 10\n    \
                 max_tokens: 5\n",
                "field 'models.m.max_tokens' is not a model key",
            ),
            (
                "models:\n  m:\n    max_output_tokens: 10\n    context_window: 1050000\n    \
                 max_input_tokens: 1050001\n",
                "field 'models.m.max_input_tokens' is 1050001, above this entry's \
                 context_window of 1050000; an input ceiling is at most the window",
            ),
            (
                "models:\n  m:\n    max_output_tokens: 10\n    context_window: 10\n    \
                 max_input_tokens: 0\n",
                "field 'models.m.max_input_tokens' must be an integer from 1 to 4294967295",
            ),
            (
                "models:\n  m:\n    max_output_tokens: 10\n    context_window: 10\n    \
                 max_input_tokens: 4294967296\n",
                "field 'models.m.max_input_tokens' must be an integer from 1 to 4294967295",
            ),
            (
                "models:\n  m:\n    max_output_tokens: 10\n    context_window: 10\n    \
                 max_input_tokens: \"5\"\n",
                "field 'models.m.max_input_tokens' has invalid type (expected integer, got string)",
            ),
            (
                "models:\n  \"\":\n    max_output_tokens: 10\n    context_window: 10\n",
                "field 'models' has an empty model id",
            ),
            (
                "serves_only_listed_models: \"yes\"\nmodels:\n  m:\n    max_output_tokens: 10\n    \
                 context_window: 10\n",
                "field 'serves_only_listed_models' has invalid type (expected boolean, got string)",
            ),
            (
                "serves_only_listed_models: 1\n",
                "field 'serves_only_listed_models' has invalid type (expected boolean, got number)",
            ),
            (
                "serves_only_listed_models: true\n",
                "field 'serves_only_listed_models' is true but the models: table lists no model",
            ),
            (
                "serves_only_listed_models: true\nmodels: {}\n",
                "field 'serves_only_listed_models' is true but the models: table lists no model",
            ),
            (
                "models:\n  m:\n    max_output_tokens: 10\n    context_window: 10\n    \
                 thinking: [maybe]\n",
                "field 'models.m.thinking[0]' must be one of: enabled, disabled",
            ),
            (
                "models:\n  m:\n    max_output_tokens: 10\n    context_window: 10\n    \
                 effort: low\n",
                "field 'models.m.effort' has invalid type (expected list of effort values, got \
                 string)",
            ),
            (
                "models:\n  m:\n    max_output_tokens: 10\n    context_window: 10\n    \
                 effort: [\"\"]\n",
                "field 'models.m.effort[0]' must not be empty",
            ),
            (
                "inference_settings: [low]\n",
                "field 'inference_settings' has invalid type (expected mapping",
            ),
            (
                "inference_settings:\n  effort: [low]\n  verbosity: [high]\n",
                "field 'inference_settings.verbosity' is not an inference setting",
            ),
            (
                "inference_settings:\n  thinking: [on]\n",
                "field 'inference_settings.thinking[0]' must be one of: enabled, disabled",
            ),
        ] {
            let message = refusal(models);
            assert!(message.contains(expected), "{models:?}: {message}");
        }

        for (value, accepted) in [
            ("20", Some(20)),
            ("86400", Some(86_400)),
            ("0", None),
            ("19", None),
            ("86401", None),
            ("-1", None),
            ("1.5", None),
            ("\"660\"", None),
            ("[660]", None),
            ("{ secs: 660 }", None),
        ] {
            let block = format!("tool_call_limit_secs: {value}\n");
            let read = tool_call_limit_secs(&driver(&block)).map_err(|err| err.to_string());
            match accepted {
                Some(_) => {
                    assert_eq!(read, Ok(accepted));
                    parse_model_limits(&driver(&block)).expect("the declaration is accepted");
                }
                None => {
                    let message = refusal(&block);
                    assert!(
                        message.contains("field 'tool_call_limit_secs'"),
                        "{value}: {message}"
                    );
                    assert_eq!(read, Err(message));
                }
            }
        }
    }

    #[test]
    fn model_limits_an_entry_may_say_whether_the_model_reads_images() {
        let table = parse_model_limits(&driver(
            "models:\n  sees:\n    max_output_tokens: 10\n    context_window: 20\n    \
             vision: true\n  blind:\n    max_output_tokens: 10\n    context_window: 20\n    \
             vision: false\n  unsaid:\n    max_output_tokens: 10\n    context_window: 20\n",
        ))
        .unwrap();
        assert_eq!(table["sees"].vision, Some(true));
        assert_eq!(table["blind"].vision, Some(false));
        assert_eq!(table["unsaid"].vision, None);
    }

    #[test]
    fn model_limits_a_vision_that_is_not_a_boolean_is_refused() {
        for (value, got) in [
            ("\"no\"", "string"),
            ("0", "number"),
            ("[true]", "sequence"),
        ] {
            let message = refusal(&format!(
                "models:\n  m:\n    max_output_tokens: 10\n    context_window: 10\n    \
                 vision: {value}\n"
            ));
            assert!(
                message.contains(&format!(
                    "field 'models.m.vision' has invalid type (expected boolean, got {got})"
                )),
                "{value}: {message}"
            );
        }
    }

    #[test]
    fn models_on_an_artifact_that_is_not_a_driver_is_refused() {
        for (key, block) in [
            (
                "models",
                "models:\n  m:\n    max_output_tokens: 1\n    context_window: 1\n",
            ),
            (
                "serves_only_listed_models",
                "serves_only_listed_models: true\n",
            ),
            (
                "inference_settings",
                "inference_settings:\n  effort: [low]\n",
            ),
            ("tool_call_limit_secs", "tool_call_limit_secs: 660\n"),
        ] {
            let message = refused(&format!("name: t\nversion: 0.1.0\nruntime: tool\n{block}"));
            assert!(
                message.contains(&format!(
                    "field '{key}' is only valid on an artifact whose runtime is driver; this one \
                     is runtime: tool"
                )),
                "{message}"
            );
        }
    }
}

#[cfg(test)]
mod upstream_auth_tests {
    use super::*;

    /// Each block exactly as the four shipped drivers write it, comment line included.
    const ANTHROPIC: &str = "name: driver-anthropic\nversion: 0.1.0\nruntime: driver\n\n\
        # How this provider expects the inference credential to be presented; the runtime substitutes {key}.\n\
        upstream_auth:\n  header: x-api-key\n  value: \"{key}\"\n";
    const BEARER: &str = "\n# How this provider expects the inference credential to be presented; the runtime substitutes {key}.\n\
        upstream_auth:\n  header: Authorization\n  value: \"Bearer {key}\"\n";

    fn bearer(name: &str) -> String {
        format!("name: {name}\nversion: 0.1.0\nruntime: driver\n{BEARER}")
    }

    #[test]
    fn upstream_auth_parses_the_anthropic_block() {
        let auth = parse_upstream_auth(ANTHROPIC).unwrap().unwrap();
        assert_eq!(auth.header, "x-api-key");
        assert_eq!(auth.render("sk-1"), "sk-1");
    }

    #[test]
    fn upstream_auth_parses_the_three_bearer_blocks() {
        for driver in ["driver-openai", "driver-deepseek", "driver-moonshotai"] {
            let auth = parse_upstream_auth(&bearer(driver)).unwrap().unwrap();
            assert_eq!(auth.header, "Authorization", "{driver}");
            assert_eq!(auth.render("sk-2"), "Bearer sk-2", "{driver}");
        }
    }

    #[test]
    fn upstream_auth_absent_is_none() {
        let yaml = "name: d\nversion: 0.1.0\nruntime: driver\n";
        assert_eq!(parse_upstream_auth(yaml).unwrap(), None);
    }

    fn refused(block: &str) -> String {
        let yaml = format!("name: d\nversion: 0.1.0\nruntime: driver\n{block}");
        parse_upstream_auth(&yaml).unwrap_err().to_string()
    }

    #[test]
    fn upstream_auth_refuses_each_malformed_block() {
        let cases = [
            (
                "upstream_auth: x-api-key\n",
                "'upstream_auth' has invalid type",
            ),
            ("upstream_auth:\n", "'upstream_auth' has invalid type"),
            (
                "upstream_auth:\n  value: \"{key}\"\n",
                "'upstream_auth.header'",
            ),
            (
                "upstream_auth:\n  header: x-api-key\n",
                "'upstream_auth.value'",
            ),
            (
                "upstream_auth:\n  header: [x]\n  value: \"{key}\"\n",
                "'upstream_auth.header' has invalid type",
            ),
            (
                "upstream_auth:\n  header: x-api-key\n  value: 42\n",
                "'upstream_auth.value' has invalid type",
            ),
            (
                "upstream_auth:\n  header: \"bad header\"\n  value: \"{key}\"\n",
                "not a valid HTTP header name",
            ),
            (
                "upstream_auth:\n  header: \"\"\n  value: \"{key}\"\n",
                "not a valid HTTP header name",
            ),
            (
                "upstream_auth:\n  header: Authorization\n  value: Bearer\n",
                "exactly once (found 0)",
            ),
            (
                "upstream_auth:\n  header: Authorization\n  value: \"{key}{key}\"\n",
                "exactly once (found 2)",
            ),
            (
                "upstream_auth:\n  header: Authorization\n  value: \"Bearer\\n{key}\"\n",
                "cannot hold",
            ),
        ];
        for (block, expected) in cases {
            let message = refused(block);
            assert!(
                message.contains(expected),
                "{block:?}: expected {expected:?} in {message:?}"
            );
        }
    }

    #[test]
    fn upstream_auth_refuses_a_header_the_upstream_echoes_or_routes_by() {
        for header in ["Host", "origin", "Referer", "Cookie", "Content-Length"] {
            let message = refused(&format!(
                "upstream_auth:\n  header: {header}\n  value: \"{{key}}\"\n"
            ));
            assert!(
                message.contains("'upstream_auth.header'") && message.contains("cannot carry"),
                "{header}: {message}"
            );
        }
    }

    const RETIRED: &str = "inference_auth:\n  header: x-api-key\n  value: \"{key}\"\n";
    const RENAMED: &str = "field 'inference_auth' was renamed to 'upstream_auth'";

    #[test]
    fn retired_block_alone_is_refused() {
        let message = refused(RETIRED);
        assert!(message.contains(RENAMED), "{message}");
    }

    #[test]
    fn retired_block_beside_a_valid_upstream_auth_is_refused() {
        let message = refused(&format!(
            "upstream_auth:\n  header: Authorization\n  value: \"Bearer {{key}}\"\n{RETIRED}"
        ));
        assert!(message.contains(RENAMED), "{message}");
    }

    #[test]
    fn retired_block_check_passes_a_manifest_without_the_old_name() {
        let base = "name: d\nversion: 0.1.0\nruntime: tool\n";
        refuse_retired_auth_block(base).unwrap();
        refuse_retired_auth_block(&format!(
            "{base}upstream_auth:\n  header: x-api-key\n  value: \"{{key}}\"\n"
        ))
        .unwrap();
        assert!(matches!(
            refuse_retired_auth_block(&format!("{base}{RETIRED}")),
            Err(ManifestError::InvalidValue { field, .. }) if field == RETIRED_AUTH_BLOCK
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_block_is_refused() {
        let err = Manifest::from_yaml_str(
            "name: hello\nversion: 0.1.0\nruntime: tool\nregistry:\n  default: local\n",
        )
        .unwrap_err();
        assert!(matches!(err, ManifestError::RegistryBlock), "{err:?}");
        assert_eq!(err.to_string(), REGISTRY_BLOCK_MESSAGE);
    }

    #[test]
    fn registry_block_is_refused_before_any_other_field() {
        // `name` is missing and `execution` is invalid; the registry refusal still wins.
        let err = Manifest::from_yaml_str(
            "version: 0.1.0\nruntime: tool\nexecution: bogus\nregistry: {}\n",
        )
        .unwrap_err();
        assert!(matches!(err, ManifestError::RegistryBlock), "{err:?}");
    }

    #[test]
    fn a_manifest_without_a_registry_block_parses_unchanged() {
        let manifest =
            Manifest::from_yaml_str("name: hello\nversion: 0.1.0\nruntime: tool\n").unwrap();
        assert_eq!(manifest.name, "hello");
        assert_eq!(manifest.version, "0.1.0");
        assert_eq!(manifest.runtime, "tool");
    }

    #[test]
    fn missing_name_field_is_actionable() {
        let err = Manifest::from_yaml_str("version: 0.0.1\nruntime: wasm\n").unwrap_err();
        assert!(err.to_string().contains("missing required field 'name'"));
    }

    #[test]
    fn missing_version_field_is_actionable() {
        let err = Manifest::from_yaml_str("name: hello\nruntime: wasm\n").unwrap_err();
        assert!(err.to_string().contains("missing required field 'version'"));
    }

    #[test]
    fn missing_runtime_field_is_actionable() {
        let err = Manifest::from_yaml_str("name: hello\nversion: 0.0.1\n").unwrap_err();
        assert!(err.to_string().contains("missing required field 'runtime'"));
    }

    #[test]
    fn malformed_yaml_reports_line_info() {
        let err = Manifest::from_yaml_str("name: ok\nversion: [\n").unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("line"));
        assert!(msg.contains("column"));
    }

    #[test]
    fn type_mismatch_reports_expected_and_got() {
        let err = Manifest::from_yaml_str("name: 42\nversion: 1.0.0\nruntime: wasm\n").unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("field 'name'"));
        assert!(msg.contains("expected string"));
        assert!(msg.contains("got number"));
    }

    #[test]
    fn registry_runtime_skill_returns_static_type() {
        let manifest =
            Manifest::from_yaml_str("name: my-skill\nversion: 0.1.0\nruntime: skill\n").unwrap();
        assert_eq!(manifest.registry_runtime(), RuntimeType::Static);
    }

    #[test]
    fn a_preset_packages_as_static_and_refuses_execution_wasm() {
        let parse = |execution: &str| {
            Manifest::from_yaml_str(&format!(
                "name: preset-review\nversion: 0.1.0\nruntime: preset\n{execution}"
            ))
        };
        assert_eq!(parse("").unwrap().registry_runtime(), RuntimeType::Static);
        assert_eq!(
            parse("execution: static\n").unwrap().registry_runtime(),
            RuntimeType::Static
        );
        let err = parse("execution: wasm\n").unwrap_err();
        assert!(
            matches!(&err, ManifestError::InvalidValue { field, .. } if field == "execution"),
            "{err:?}"
        );
    }

    #[test]
    fn implementation_native_is_refused_naming_the_artifact_and_the_field() {
        let err = Manifest::from_yaml_str(
            "name: nat-tool\nversion: 0.1.0\nruntime: tool\nimplementation: native\n",
        )
        .unwrap_err();
        assert!(
            matches!(
                &err,
                ManifestError::NativeTool { name, field: "implementation" } if name == "nat-tool"
            ),
            "{err:?}"
        );
        assert_eq!(
            err.to_string(),
            "murmur.yaml: artifact 'nat-tool' declares implementation: native; murmur runs tools \
             only as WASM components"
        );
    }

    #[test]
    fn execution_native_is_refused_naming_execution() {
        let err = Manifest::from_yaml_str(
            "name: nat-tool\nversion: 0.1.0\nruntime: tool\nexecution: Native\n",
        )
        .unwrap_err();
        assert!(
            matches!(
                &err,
                ManifestError::NativeTool {
                    field: "execution",
                    ..
                }
            ),
            "{err:?}"
        );
    }

    #[test]
    fn implementation_other_than_wasm_is_an_invalid_type() {
        let err = Manifest::from_yaml_str(
            "name: t\nversion: 0.1.0\nruntime: tool\nimplementation: rust\n",
        )
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "murmur.yaml: field 'implementation' has invalid type (expected wasm, got rust)"
        );
        let ok = Manifest::from_yaml_str(
            "name: t\nversion: 0.1.0\nruntime: tool\nimplementation: wasm\n",
        )
        .unwrap();
        assert_eq!(ok.registry_runtime(), RuntimeType::Wasm);
    }

    #[test]
    fn refuse_native_payload_reads_the_packed_manifest() {
        use std::io::Write as _;
        let zip = |yaml: &str| {
            let mut out = std::io::Cursor::new(Vec::new());
            let mut writer = zip::ZipWriter::new(&mut out);
            writer
                .start_file("murmur.yaml", zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(yaml.as_bytes()).unwrap();
            writer.finish().unwrap();
            out.into_inner()
        };
        let native = zip("name: nat-tool\nversion: 0.1.0\nruntime: tool\nimplementation: native\n");
        let err = refuse_native_payload("local/nat-tool", &native).unwrap_err();
        assert!(err
            .to_string()
            .contains("artifact 'local/nat-tool' declares implementation"));
        let wasm = zip("name: w\nversion: 0.1.0\nruntime: tool\n");
        assert!(refuse_native_payload("local/w", &wasm).is_ok());
        assert!(refuse_native_payload("local/x", b"not a zip").is_ok());
    }

    #[test]
    fn registry_runtime_wasm_returns_wasm() {
        let manifest =
            Manifest::from_yaml_str("name: my-wasm\nversion: 0.1.0\nruntime: wasm\n").unwrap();
        assert_eq!(manifest.registry_runtime(), RuntimeType::Wasm);
    }

    #[test]
    fn execution_field_overrides_derived_registry_runtime() {
        let manifest = Manifest::from_yaml_str(
            "name: my-tool\nversion: 0.1.0\nruntime: tool\nexecution: static\n",
        )
        .unwrap();
        assert_eq!(manifest.execution, Some(RuntimeType::Static));
        // Role-based derivation would have said Wasm for a plain tool.
        assert_eq!(manifest.registry_runtime(), RuntimeType::Static);
    }

    #[test]
    fn execution_field_overrides_skill_static_default() {
        let manifest = Manifest::from_yaml_str(
            "name: my-skill\nversion: 0.1.0\nruntime: skill\nexecution: wasm\n",
        )
        .unwrap();
        assert_eq!(manifest.registry_runtime(), RuntimeType::Wasm);
    }

    #[test]
    fn execution_is_parsed_case_insensitively() {
        let manifest = Manifest::from_yaml_str(
            "name: my-tool\nversion: 0.1.0\nruntime: tool\nexecution: STATIC\n",
        )
        .unwrap();
        assert_eq!(manifest.registry_runtime(), RuntimeType::Static);
    }

    #[test]
    fn execution_absent_preserves_all_derived_branches() {
        let skill = Manifest::from_yaml_str("name: s\nversion: 0.1.0\nruntime: skill\n").unwrap();
        let wasm = Manifest::from_yaml_str("name: w\nversion: 0.1.0\nruntime: tool\n").unwrap();

        assert_eq!(skill.execution, None);
        assert_eq!(skill.registry_runtime(), RuntimeType::Static);
        assert_eq!(wasm.registry_runtime(), RuntimeType::Wasm);
    }

    #[test]
    fn invalid_execution_value_is_rejected() {
        let err = Manifest::from_yaml_str(
            "name: my-tool\nversion: 0.1.0\nruntime: tool\nexecution: banana\n",
        )
        .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("field 'execution'"), "error was: {msg}");
        assert!(msg.contains("wasm, static"), "error was: {msg}");
        assert!(msg.contains("got banana"), "error was: {msg}");
    }

    #[test]
    fn non_string_execution_value_is_rejected() {
        let err = Manifest::from_yaml_str(
            "name: my-tool\nversion: 0.1.0\nruntime: tool\nexecution: 42\n",
        )
        .unwrap_err();
        assert!(err.to_string().contains("field 'execution'"));
    }

    #[test]
    fn requires_files_defaults_to_empty_for_a_skill() {
        let manifest =
            Manifest::from_yaml_str("name: s\nversion: 0.1.0\nruntime: skill\n").unwrap();
        assert!(manifest.requires_files.is_empty());
    }

    #[test]
    fn requires_files_defaults_to_empty_for_other_roles() {
        let manifest = Manifest::from_yaml_str("name: t\nversion: 0.1.0\nruntime: tool\n").unwrap();
        assert!(manifest.requires_files.is_empty());
    }

    #[test]
    fn explicit_requires_files_wins_over_role_default() {
        let manifest = Manifest::from_yaml_str(
            "name: t\nversion: 0.1.0\nruntime: tool\nrequires_files:\n  - config.json\n",
        )
        .unwrap();
        assert_eq!(manifest.requires_files, vec!["config.json".to_string()]);
    }

    #[test]
    fn non_sequence_requires_files_is_rejected() {
        let err = Manifest::from_yaml_str(
            "name: s\nversion: 0.1.0\nruntime: skill\nrequires_files: nope\n",
        )
        .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("field 'requires_files'"), "error was: {msg}");
        assert!(msg.contains("sequence of strings"), "error was: {msg}");
    }

    #[test]
    fn requires_parses_the_lowest_mur_and_nexus_or_is_refused() {
        let parse = |requires: &str| {
            Manifest::from_yaml_str(&format!(
                "name: probe\nversion: 0.1.0\nruntime: roster\n{requires}"
            ))
        };
        let version = |text: &str| Some(semver::Version::parse(text).unwrap());
        let accepted: [(&str, Requires); 3] = [
            (
                "requires:\n  mur: 0.18.0\n  nexus: 1.2.3\n",
                Requires {
                    mur: version("0.18.0"),
                    nexus: version("1.2.3"),
                },
            ),
            (
                "requires: {mur: '0.18.0'}\n",
                Requires {
                    mur: version("0.18.0"),
                    nexus: None,
                },
            ),
            ("", Requires::default()),
        ];
        for (yaml, expected) in accepted {
            assert_eq!(parse(yaml).unwrap().requires, expected, "{yaml}");
        }
        let refused = [
            "requires:\n  - mur: 0.18.0\n",
            "requires: {mur: 0.18}\n",
            "requires: {mur: latest}\n",
            "requires: {mur: '>=0.18.0'}\n",
            "requires: {node: 20.0.0}\n",
        ];
        for yaml in refused {
            let error = parse(yaml).expect_err(yaml);
            assert!(
                matches!(
                    &error,
                    ManifestError::InvalidType { field, .. } | ManifestError::InvalidValue { field, .. }
                        if field.starts_with("requires")
                ),
                "{yaml}: {error:?}"
            );
        }
        let roster = parse("").unwrap();
        assert_eq!(roster.registry_runtime(), RuntimeType::Static);
    }
}
