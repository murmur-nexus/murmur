//! The `effort` and `thinking` each `transport: http` driver request and each `transport: process`
//! launch request carries, resolved once at launch.
//!
//! The manifest writes them beside `model`: `inference.effort` and `inference.thinking` for the
//! primary choice, the same two keys on each `inference.alternates` entry, and on
//! `inference.compaction`. Under `transport: process` only the primary's two are valid, and the
//! process driver receives them in every harness launch's request. Each value is the provider's own word, sent unchanged; nothing translates
//! between providers. A key left unset sends nothing, so the provider's or driver's default applies.
//!
//! | Call | Sends |
//! |---|---|
//! | agent-loop turn | the selected driver choice's own values |
//! | hook `run-inference` serving `on-compaction`, on the compaction model | the compaction values |
//! | any other hook `run-inference` with `model: none` | the primary's |
//! | any other hook `run-inference` naming a model | neither |
//!
//! The compaction model is `inference.compaction.model`, else `inference.model`. Compaction with its
//! own `model` inherits neither key; without one it takes, per key, its own value when it writes one
//! and the primary's otherwise.
//!
//! A driver declares the values it takes in its bundled `murmur.yaml`
//! ([`murmur_artifact::parse_inference_settings`]): per model under `models.<id>.effort` and
//! `models.<id>.thinking`, and as a fallback under `inference_settings`. Per key, a model's entry
//! wins over `inference_settings`. [`resolve_inference_settings`] refuses, `E-RUN-070`, any set
//! value the serving driver does not declare for its model, including any value at all where it
//! declares nothing. Staging and `mur doctor` both resolve through it, after
//! [`crate::model_limits::resolve_model_limits`]. Under `transport: process` the declaration is the
//! process driver's, and with no `inference.model` (the harness picks) only its
//! `inference_settings` applies.

use std::collections::BTreeMap;

use murmur_artifact::{DriverInferenceSettings, InferenceAlternate, InferenceConfig, ThinkingMode};
use serde_json::{json, Value};

use crate::inference_import::HookInferencePurpose;
use crate::model_limits::DriverManifest;

/// The driver request's top-level key for the effort the call asks for. Never inside `params`,
/// which drivers copy verbatim into the provider body.
pub const EFFORT_KEY: &str = "effort";

/// The driver request's top-level key for whether the call asks for thinking: `"enabled"` or
/// `"disabled"`.
pub const THINKING_KEY: &str = "thinking";

/// The `effort` and `thinking` one driver call sends, and its `inference` line records.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CallSettings {
    pub effort: Option<String>,
    pub thinking: Option<ThinkingMode>,
}

impl CallSettings {
    /// Neither key: what a hook call naming its own model sends.
    pub const NONE: CallSettings = CallSettings {
        effort: None,
        thinking: None,
    };

    /// The primary choice's, as `inference` writes them.
    #[must_use]
    pub fn of_primary(inference: &InferenceConfig) -> Self {
        Self {
            effort: inference.effort.clone(),
            thinking: inference.thinking,
        }
    }

    /// An alternate's own, as its entry writes them. Nothing is inherited from the primary.
    #[must_use]
    pub fn of_alternate(alternate: &InferenceAlternate) -> Self {
        Self {
            effort: alternate.effort.clone(),
            thinking: alternate.thinking,
        }
    }

    /// What a compaction call on the compaction model sends: the primary's with no `compaction`
    /// block; with one that names a `model`, its own keys alone; with one that does not, per key
    /// its own value when it writes one and the primary's otherwise.
    #[must_use]
    pub fn of_compaction(inference: &InferenceConfig) -> Self {
        let primary = Self::of_primary(inference);
        let Some(compaction) = inference.compaction.as_ref() else {
            return primary;
        };
        if compaction.model.is_some() {
            return Self {
                effort: compaction.effort.clone(),
                thinking: compaction.thinking,
            };
        }
        Self {
            effort: compaction.effort.clone().or(primary.effort),
            thinking: compaction.thinking.or(primary.thinking),
        }
    }

    /// Writes [`EFFORT_KEY`] and [`THINKING_KEY`] into the request object `payload` for each value
    /// that is set, and nothing for one that is not.
    pub(crate) fn write_into(&self, payload: &mut Value) {
        if let Some(effort) = &self.effort {
            payload[EFFORT_KEY] = json!(effort);
        }
        if let Some(thinking) = self.thinking {
            payload[THINKING_KEY] = json!(thinking.wire_name());
        }
    }
}

/// What a hook's `run-inference` sends, from a manifest whose every set value the serving drivers
/// accepted. An agent-loop call takes its settings from its driver choice. Under
/// `transport: process` only [`Self::primary`] is set, and it is what every launch request carries.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolvedInferenceSettings {
    /// The primary driver choice's ([`CallSettings::of_primary`]).
    pub primary: CallSettings,
    /// `inference.model`, what a hook's `model: none` calls.
    pub model: String,
    /// `inference.compaction.model`, else `inference.model`.
    pub compaction_model: String,
    /// What a compaction call on [`Self::compaction_model`] sends ([`CallSettings::of_compaction`]).
    pub compaction: CallSettings,
}

impl ResolvedInferenceSettings {
    /// What a hook's `run-inference` sends, for the `model` its request names (`None` for
    /// `model: none`) and the event its store serves.
    #[must_use]
    pub(crate) fn for_hook_call(
        &self,
        model: Option<&str>,
        purpose: HookInferencePurpose,
    ) -> CallSettings {
        let called = model.unwrap_or(&self.model);
        match (purpose, model) {
            (HookInferencePurpose::Compaction, _) if called == self.compaction_model => {
                self.compaction.clone()
            }
            (_, None) => self.primary.clone(),
            (_, Some(_)) => CallSettings::NONE,
        }
    }
}

/// Why a launch is refused, `E-RUN-070`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InferenceSettingsError {
    /// A manifest field sets a value its serving driver does not declare for the model.
    #[error(
        "{field} is '{value}', which driver {driver} does not take for {model_text}; {declared_text}",
        model_text = model_text(.model),
        declared_text = declared_text(.setting, .declared)
    )]
    Undeclared {
        /// `inference.effort`, `inference.thinking`, `inference.alternates[<index>].effort` or
        /// `.thinking`, `inference.compaction.effort` or `inference.compaction.thinking`.
        field: String,
        /// `effort` or `thinking`.
        setting: &'static str,
        value: String,
        /// Empty for a process capsule that leaves the model to its harness.
        model: String,
        /// The driver artifact as `name@version`.
        driver: String,
        /// The values the driver declares for the model, in its order; empty when it declares
        /// none.
        declared: Vec<String>,
    },
    /// A driver's declaration does not parse.
    #[error("driver {driver} ships a malformed effort or thinking declaration: {reason}")]
    MalformedDeclaration { driver: String, reason: String },
}

fn model_text(model: &str) -> String {
    if model.is_empty() {
        "the harness's default model".to_string()
    } else {
        format!("model '{model}'")
    }
}

fn declared_text(setting: &str, declared: &[String]) -> String {
    if declared.is_empty() {
        format!("it declares no {setting} values for that model")
    } else {
        format!("it takes: {}", declared.join(", "))
    }
}

/// Checks every `effort` and `thinking` `inference` sets against the driver that serves it and
/// returns what a hook's call sends.
///
/// Under `transport: process` only `inference.effort` then `inference.thinking` are checked, against
/// the process driver for `inference.model`; an empty model matches no `models:` entry, so only the
/// driver's `inference_settings` applies. The result sets [`ResolvedInferenceSettings::primary`]
/// alone: a hook's `run-inference` is unavailable on that transport.
///
/// The order, first failure reported: `inference.effort`, `inference.thinking`, each alternate's
/// `effort` then `thinking` in manifest order, then `inference.compaction.effort` and
/// `inference.compaction.thinking`. The primary and each alternate are checked against their own
/// driver for their own model; a compaction value its block writes is checked against the primary
/// driver for the compaction model. An inherited compaction value is the primary's, already
/// checked.
///
/// `driver_manifest` is [`crate::model_limits::resolve_model_limits`]'s; each driver's
/// declaration is parsed once.
pub fn resolve_inference_settings<'a>(
    inference: &InferenceConfig,
    mut driver_manifest: impl FnMut(&str) -> DriverManifest<'a>,
) -> Result<ResolvedInferenceSettings, Box<InferenceSettingsError>> {
    let process = match inference.transport.as_str() {
        "http" => false,
        "process" => true,
        _ => return Ok(ResolvedInferenceSettings::default()),
    };
    let primary_driver = inference
        .driver
        .as_ref()
        .map(|driver| driver.artifact.as_str())
        .unwrap_or_default();
    let compaction_model = inference
        .compaction
        .as_ref()
        .and_then(|compaction| compaction.model.clone())
        .unwrap_or_else(|| inference.model.clone());
    let primary = CallSettings::of_primary(inference);
    let mut checks: Vec<(String, &str, &str, &CallSettings)> = vec![(
        "inference".to_string(),
        primary_driver,
        inference.model.as_str(),
        &primary,
    )];
    if process {
        check_declared(checks, &mut driver_manifest)?;
        return Ok(ResolvedInferenceSettings {
            primary,
            ..ResolvedInferenceSettings::default()
        });
    }
    let alternates: Vec<CallSettings> = inference
        .alternates
        .iter()
        .map(CallSettings::of_alternate)
        .collect();
    for (index, (alternate, settings)) in inference.alternates.iter().zip(&alternates).enumerate() {
        checks.push((
            format!("inference.alternates[{index}]"),
            alternate.driver.as_str(),
            alternate.model.as_str(),
            settings,
        ));
    }
    // Only what the compaction block writes itself; an inherited value is the primary's.
    let compaction_written = inference
        .compaction
        .as_ref()
        .map(|compaction| CallSettings {
            effort: compaction.effort.clone(),
            thinking: compaction.thinking,
        })
        .unwrap_or_default();
    checks.push((
        "inference.compaction".to_string(),
        primary_driver,
        compaction_model.as_str(),
        &compaction_written,
    ));
    check_declared(checks, &mut driver_manifest)?;

    Ok(ResolvedInferenceSettings {
        primary,
        model: inference.model.clone(),
        compaction: CallSettings::of_compaction(inference),
        compaction_model,
    })
}

/// Refuses the first `(field prefix, driver, model, settings)` whose set value `driver` does not
/// declare for `model`, in order; each driver's declaration is parsed once.
fn check_declared<'a>(
    checks: Vec<(String, &str, &str, &CallSettings)>,
    driver_manifest: &mut impl FnMut(&str) -> DriverManifest<'a>,
) -> Result<(), Box<InferenceSettingsError>> {
    let mut declarations: BTreeMap<&str, (String, DriverInferenceSettings)> = BTreeMap::new();
    for (prefix, driver, model, settings) in checks {
        if settings.effort.is_none() && settings.thinking.is_none() {
            continue;
        }
        let (label, declared) = match declarations.get(driver) {
            Some(entry) => entry,
            None => {
                let manifest = driver_manifest(driver);
                let declared = murmur_artifact::parse_inference_settings(manifest.manifest_yaml)
                    .map_err(|err| InferenceSettingsError::MalformedDeclaration {
                        driver: manifest.label.to_string(),
                        reason: err.to_string(),
                    })?;
                declarations
                    .entry(driver)
                    .or_insert((manifest.label.to_string(), declared))
            }
        };
        let refuse = |setting: &'static str, value: &str, declared: Vec<String>| {
            InferenceSettingsError::Undeclared {
                field: format!("{prefix}.{setting}"),
                setting,
                value: value.to_string(),
                model: model.to_string(),
                driver: label.clone(),
                declared,
            }
        };
        if let Some(effort) = &settings.effort {
            let takes = declared.effort_for(model).unwrap_or_default();
            if !takes.contains(effort) {
                return Err(Box::new(refuse("effort", effort, takes.to_vec())));
            }
        }
        if let Some(thinking) = settings.thinking {
            let takes = declared.thinking_for(model).unwrap_or_default();
            if !takes.contains(&thinking) {
                return Err(Box::new(refuse(
                    "thinking",
                    thinking.wire_name(),
                    takes
                        .iter()
                        .map(|mode| mode.wire_name().to_string())
                        .collect(),
                )));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use murmur_artifact::RuntimeManifest;

    /// `local/drv`: model `m` declares both keys, `m2` declares no effort with `effort: []`, `c`
    /// declares nothing of its own, and `inference_settings` is the fallback; it serves models it
    /// does not list. `local/alt` declares nothing at all.
    const DRV: &str = "name: local/drv\nversion: 0.1.0\nruntime: driver\n\
                       serves_only_listed_models: false\nmodels:\n  m:\n    \
                       max_output_tokens: 10\n    context_window: 100\n    effort: [low, high]\n    \
                       thinking: [enabled]\n  m2:\n    max_output_tokens: 10\n    \
                       context_window: 100\n    effort: []\n  c:\n    max_output_tokens: 10\n    \
                       context_window: 100\ninference_settings:\n  effort: [medium]\n  \
                       thinking: [disabled]\n";
    const ALT: &str = "name: local/alt\nversion: 0.2.0\nruntime: driver\n";

    /// An `http` capsule on `local/drv`: `primary` holds lines under `inference` (its `model:`
    /// among them), `alternates` the list body, `compaction` the `inference.compaction` body.
    fn inference(primary: &str, alternates: &str, compaction: &str) -> InferenceConfig {
        let (alternates, control) = if alternates.is_empty() {
            (String::new(), "")
        } else {
            (
                format!("  alternates:\n{alternates}"),
                "control:\n  settings: [inference.driver]\n",
            )
        };
        let compaction = if compaction.is_empty() {
            String::new()
        } else {
            format!("  compaction:\n{compaction}")
        };
        // A driver carries a gateway only when a choice names it.
        let alt = if alternates.contains("local/alt") {
            "  - name: local/alt\n    version: 0.2.0\n    runtime: driver\n    gateway:\n      \
             endpoint: http://127.0.0.1:2\n      api_key: k\n"
        } else {
            ""
        };
        let yaml = format!(
            "name: cap\nversion: 0.0.1\nartifacts:\n  - name: local/drv\n    version: 0.1.0\n    \
             runtime: driver\n    gateway:\n      endpoint: http://127.0.0.1:1\n      \
             api_key: k\n{alt}inference:\n  transport: http\n  driver:\n    artifact: \
             local/drv\n{primary}{alternates}{compaction}{control}"
        );
        RuntimeManifest::from_yaml_str(&yaml)
            .unwrap_or_else(|err| panic!("{err}\n{yaml}"))
            .inference
            .unwrap()
    }

    fn alternate(name: &str, driver: &str, model: &str, lines: &str) -> String {
        format!(
            "    - name: {name}\n      model: {model}\n      driver:\n        artifact: \
             {driver}\n{lines}"
        )
    }

    fn resolve(
        inference: &InferenceConfig,
    ) -> Result<ResolvedInferenceSettings, Box<InferenceSettingsError>> {
        resolve_inference_settings(inference, |driver| match driver {
            "local/drv" => DriverManifest {
                label: "local/drv@0.1.0",
                manifest_yaml: DRV,
            },
            _ => DriverManifest {
                label: "local/alt@0.2.0",
                manifest_yaml: ALT,
            },
        })
    }

    fn settings(effort: Option<&str>, thinking: Option<ThinkingMode>) -> CallSettings {
        CallSettings {
            effort: effort.map(str::to_string),
            thinking,
        }
    }

    /// Which declaration applies per key, what compaction inherits, and which field the first
    /// failure names.
    #[test]
    fn values_resolve_against_the_declaration_that_applies() {
        use ThinkingMode::{Disabled, Enabled};
        // (primary lines, alternates, compaction, Ok(compaction settings) or Err(field)).
        let cases: Vec<(&str, String, &str, Result<CallSettings, &str>)> = vec![
            // A model's entry wins over inference_settings.
            (
                "  model: m\n  effort: high\n  thinking: enabled\n",
                String::new(),
                "",
                Ok(settings(Some("high"), Some(Enabled))),
            ),
            (
                "  model: m\n  effort: medium\n",
                String::new(),
                "",
                Err("inference.effort"),
            ),
            (
                "  model: m\n  thinking: disabled\n",
                String::new(),
                "",
                Err("inference.thinking"),
            ),
            // An entry without the key falls back to inference_settings.
            (
                "  model: c\n  effort: medium\n  thinking: disabled\n",
                String::new(),
                "",
                Ok(settings(Some("medium"), Some(Disabled))),
            ),
            // `effort: []` on an entry declares none, whatever inference_settings lists.
            (
                "  model: m2\n  effort: medium\n",
                String::new(),
                "",
                Err("inference.effort"),
            ),
            (
                "  model: m2\n  thinking: disabled\n",
                String::new(),
                "",
                Ok(settings(None, Some(Disabled))),
            ),
            // A model the table does not list, on a driver that serves it, uses the fallback.
            (
                "  model: unlisted\n  effort: medium\n",
                String::new(),
                "",
                Ok(settings(Some("medium"), None)),
            ),
            (
                "  model: unlisted\n  effort: low\n",
                String::new(),
                "",
                Err("inference.effort"),
            ),
            // A driver that declares nothing takes no value at all.
            (
                "  model: m\n",
                alternate("cheap", "local/alt", "n", "      thinking: enabled\n"),
                "",
                Err("inference.alternates[0].thinking"),
            ),
            // An alternate is checked against its own driver for its own model.
            (
                "  model: c\n",
                alternate("cheap", "local/drv", "m", "      effort: low\n"),
                "",
                Ok(CallSettings::NONE),
            ),
            // Compaction with its own model inherits neither key.
            (
                "  model: m\n  effort: high\n  thinking: enabled\n",
                String::new(),
                "    model: c\n",
                Ok(CallSettings::NONE),
            ),
            // Compaction with its own model is checked for that model on the primary driver.
            (
                "  model: m\n  effort: high\n",
                String::new(),
                "    model: c\n    effort: high\n",
                Err("inference.compaction.effort"),
            ),
            (
                "  model: m\n",
                String::new(),
                "    model: c\n    effort: medium\n",
                Ok(settings(Some("medium"), None)),
            ),
            // Compaction without a model takes, per key, its own value else the primary's.
            (
                "  model: m\n  effort: high\n  thinking: enabled\n",
                String::new(),
                "    effort: low\n",
                Ok(settings(Some("low"), Some(Enabled))),
            ),
            (
                "  model: m\n  effort: high\n",
                String::new(),
                "    thinking: disabled\n",
                Err("inference.compaction.thinking"),
            ),
            // Check order: the primary's effort, then its thinking, then each alternate's effort
            // then thinking, then compaction's.
            (
                "  model: m\n  effort: max\n  thinking: disabled\n",
                alternate("cheap", "local/alt", "n", "      effort: low\n"),
                "    effort: max\n",
                Err("inference.effort"),
            ),
            (
                "  model: m\n  thinking: disabled\n",
                alternate("cheap", "local/alt", "n", "      effort: low\n"),
                "    effort: max\n",
                Err("inference.thinking"),
            ),
            (
                "  model: c\n",
                format!(
                    "{}{}",
                    alternate("one", "local/drv", "m", "      thinking: disabled\n"),
                    alternate("two", "local/alt", "n", "      effort: low\n")
                ),
                "",
                Err("inference.alternates[0].thinking"),
            ),
            (
                "  model: m\n",
                alternate("one", "local/drv", "c", "      effort: medium\n"),
                "    effort: max\n    thinking: enabled\n",
                Err("inference.compaction.effort"),
            ),
        ];
        for (primary, alternates, compaction, expected) in cases {
            let inference = inference(primary, &alternates, compaction);
            let got = resolve(&inference)
                .map(|resolved| resolved.compaction)
                .map_err(|err| match *err {
                    InferenceSettingsError::Undeclared { field, .. } => field,
                    other => panic!("{other}"),
                });
            assert_eq!(
                got,
                expected.map_err(str::to_string),
                "{primary}{alternates}{compaction}"
            );
        }
    }

    /// A process capsule with no `inference.model` matches no `models:` entry, so only
    /// `inference_settings` applies, and a refusal names the harness's default model.
    #[test]
    fn a_process_capsule_without_a_model_is_checked_against_inference_settings() {
        for (lines, expected) in [
            (
                "  effort: medium\n  thinking: disabled\n",
                Ok(settings(Some("medium"), Some(ThinkingMode::Disabled))),
            ),
            ("  effort: low\n", Err("inference.effort")),
            ("  thinking: enabled\n", Err("inference.thinking")),
        ] {
            let yaml = format!(
                "name: cap\nversion: 0.0.1\nartifacts:\n  - name: local/drv\n    version: 0.1.0\n    \
                 runtime: driver\ninference:\n  transport: process\n  driver:\n    artifact: \
                 local/drv\n{lines}"
            );
            let inference = RuntimeManifest::from_yaml_str(&yaml)
                .unwrap_or_else(|err| panic!("{err}\n{yaml}"))
                .inference
                .unwrap();
            let got = resolve(&inference)
                .map(|resolved| resolved.primary)
                .map_err(|err| {
                    assert!(
                        err.to_string().contains("the harness's default model"),
                        "{err}"
                    );
                    match *err {
                        InferenceSettingsError::Undeclared { field, .. } => field,
                        other => panic!("{other}"),
                    }
                });
            assert_eq!(got, expected.map_err(str::to_string), "{lines}");
        }
    }
}
