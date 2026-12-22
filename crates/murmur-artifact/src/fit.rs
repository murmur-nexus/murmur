//! Whether an artifact version fits this host: the `mur` release it requires against this one,
//! and its `murmur:*` interfaces against the served WIT level.
//!
//! [`version_fit`] is the one place that is decided. Install, source resolution, launch, a
//! capsule's pull, `mur search` and `mur doctor` each gather a [`FitSubject`] from what they hold
//! (an index entry, a store sidecar, a component's contracts) and call it.

use semver::Version;

use crate::{
    load_manifest_from_artifact_bytes, wit_contracts_from_artifact_bytes, ArtifactMeta,
    IndexedVersion, Requires, UnservedInterface, WitContracts, WitLevel,
};

/// Whether one version can run on a host serving a given WIT level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VersionFit {
    Fits,
    /// Its interfaces whose version is not the one the level lists for their package, in
    /// recorded order. Never empty.
    Unserved(Vec<UnservedInterface>),
    /// It declares `requires.mur`, a release later than the running `mur`. Decided before the
    /// interfaces: a version needing a later `mur` usually names interfaces this one lacks too.
    NeedsLaterMur {
        /// `requires.mur` as declared.
        required: Version,
        /// The running `mur`'s release, without pre-release or build metadata.
        running: Version,
    },
}

/// What fit is decided from. Gathers inputs; decides nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FitSubject {
    /// The `murmur:*` names the version's component exports and imports; empty for a payload
    /// with no component (a skill).
    pub contracts: WitContracts,
    /// The version's `requires:`; empty when it declares none or it is not known.
    pub requires: Requires,
}

impl FitSubject {
    /// A component's contracts. A component carries no `requires:`.
    #[must_use]
    pub fn component(contracts: WitContracts) -> Self {
        Self {
            contracts,
            requires: Requires::default(),
        }
    }

    /// A manifest's `requires:` alone, for a caller that holds no contracts yet or checks them
    /// elsewhere.
    #[must_use]
    pub fn declared(requires: Requires) -> Self {
        Self {
            contracts: WitContracts::default(),
            requires,
        }
    }

    /// An index version: its recorded `exports`, `imports` and `requires`.
    #[must_use]
    pub fn indexed(version: &IndexedVersion) -> Self {
        Self {
            contracts: WitContracts {
                exports: version.exports.clone(),
                imports: version.imports.clone(),
            },
            requires: version.requires.clone(),
        }
    }

    /// A stored version, from its sidecar. Contracts are the sidecar's `wit_contracts`, else
    /// those read from `bytes` when given and not a preset, else none: a payload with no readable
    /// component names no `murmur:*` interface. `requires` is read from the `murmur.yaml` packed in `bytes`, and
    /// is empty without them.
    #[must_use]
    pub fn stored(meta: &ArtifactMeta, bytes: Option<&[u8]>) -> Self {
        let contracts = meta
            .wit_contracts
            .clone()
            .or_else(|| {
                bytes
                    .filter(|bytes| !is_preset_payload(bytes))
                    .and_then(wit_contracts_from_artifact_bytes)
            })
            .unwrap_or_default();
        let requires = bytes.map(requires_from_artifact_bytes).unwrap_or_default();
        Self {
            contracts,
            requires,
        }
    }
}

/// Whether the `murmur.yaml` packed in `.mur.zip` bytes declares `runtime: preset`, whose other
/// entries are never read as a component.
fn is_preset_payload(bytes: &[u8]) -> bool {
    load_manifest_from_artifact_bytes(bytes)
        .is_ok_and(|manifest| manifest.runtime == crate::preset::PRESET_RUNTIME)
}

/// The `requires:` of the `murmur.yaml` packed in `.mur.zip` bytes; empty when the bytes hold no
/// manifest that parses, which whatever reads the payload next reports.
#[must_use]
pub fn requires_from_artifact_bytes(bytes: &[u8]) -> Requires {
    load_manifest_from_artifact_bytes(bytes)
        .map(|manifest| manifest.requires)
        .unwrap_or_default()
}

/// The running `mur`'s release: this build's version without pre-release or build metadata, so
/// a `0.18.0-dev` build meets an artifact requiring `0.18.0`. Every crate of the workspace shares
/// the version.
#[must_use]
pub fn running_mur_release() -> Version {
    release_of(env!("CARGO_PKG_VERSION"))
}

fn release_of(version: &str) -> Version {
    let version = Version::parse(version)
        .unwrap_or_else(|error| unreachable!("the workspace version is semver: {error}"));
    Version::new(version.major, version.minor, version.patch)
}

/// The one fit decision: a `requires.mur` later than the running `mur` is
/// [`VersionFit::NeedsLaterMur`]; otherwise every `murmur:*` name, exports and imports alike,
/// must be at exactly the version `level` lists for its package, else [`VersionFit::Unserved`]. A
/// name with no `@version`, or of a package the level does not list, does not fit; names outside
/// `murmur:` are not read. `requires.nexus` is never compared.
#[must_use]
pub fn version_fit(subject: &FitSubject, level: &WitLevel) -> VersionFit {
    version_fit_on(subject, level, &running_mur_release())
}

/// [`version_fit`] on a host whose `mur` is `running`, compared on major, minor and patch only.
#[must_use]
pub fn version_fit_on(subject: &FitSubject, level: &WitLevel, running: &Version) -> VersionFit {
    let running = Version::new(running.major, running.minor, running.patch);
    if let Some(required) = &subject.requires.mur {
        if *required > running {
            return VersionFit::NeedsLaterMur {
                required: required.clone(),
                running,
            };
        }
    }
    let unserved = subject.contracts.unserved_against(&level.served());
    if unserved.is_empty() {
        VersionFit::Fits
    } else {
        VersionFit::Unserved(unserved)
    }
}

/// The built-at label: the newest of `levels` that [`version_fit`] accepts for
/// [`FitSubject::component`]`(contracts)`, `None` when it accepts none. A label, not a load
/// decision.
#[must_use]
pub fn newest_fitting_level(contracts: &WitContracts, levels: &[WitLevel]) -> Option<u64> {
    let subject = FitSubject::component(contracts.clone());
    levels
        .iter()
        .filter(|level| version_fit(&subject, level) == VersionFit::Fits)
        .map(|level| level.level)
        .max()
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};

    use zip::{write::SimpleFileOptions, ZipWriter};

    use super::*;
    use crate::{level_has_phrase, parse_wit_levels, ArtifactName, ContractDirection, RuntimeType};

    const LEVEL_1: &str = "\
1 murmur:artifact-manager@0.1.0
1 murmur:capsule@0.1.0
1 murmur:conversation@0.2.0
1 murmur:driver@0.3.0
1 murmur:hook@0.9.0
1 murmur:host@0.1.0
1 murmur:message@0.1.0
1 murmur:runtime@0.4.0
1 murmur:runtime-guest@0.1.0
1 murmur:shell@0.1.0
1 murmur:stream@0.1.0
1 murmur:task@0.1.0
1 murmur:task-io@0.1.0
1 murmur:tool@0.1.0
1 murmur:tool-registry@0.1.0
";

    /// Level 1, plus a level 2 identical but for `murmur:driver@0.4.0`.
    fn two_levels() -> Vec<WitLevel> {
        let level_2 = LEVEL_1
            .lines()
            .map(|line| {
                line.replacen("1 ", "2 ", 1)
                    .replace("murmur:driver@0.3.0", "murmur:driver@0.4.0")
            })
            .collect::<Vec<_>>()
            .join("\n");
        parse_wit_levels(&format!("{LEVEL_1}{level_2}\n")).unwrap()
    }

    fn contracts(exports: &[&str], imports: &[&str]) -> WitContracts {
        WitContracts {
            exports: exports.iter().map(|s| s.to_string()).collect(),
            imports: imports.iter().map(|s| s.to_string()).collect(),
        }
    }

    /// The numbers of every level in `levels` that `contracts` fits as one component.
    fn levels_accepting(contracts: &WitContracts, levels: &[WitLevel]) -> Vec<u64> {
        let subject = FitSubject::component(contracts.clone());
        levels
            .iter()
            .filter(|level| version_fit(&subject, level) == VersionFit::Fits)
            .map(|level| level.level)
            .collect()
    }

    fn meta(wit_contracts: Option<WitContracts>) -> ArtifactMeta {
        ArtifactMeta {
            name: ArtifactName::parse("ana/tool-x").unwrap(),
            version: "0.1.0".to_string(),
            runtime: RuntimeType::Wasm,
            artifact_runtime: "tool".to_string(),
            description: None,
            tags: Vec::new(),
            wit_contracts,
            owner_id: None,
            built_at_level: None,
        }
    }

    /// A `.mur.zip` whose `capsule.wasm` component imports each of `names` as an instance.
    fn artifact_importing(names: &[&str]) -> Vec<u8> {
        let imports: String = names
            .iter()
            .map(|name| format!("(import \"{name}\" (instance))"))
            .collect();
        let mut buf = Vec::new();
        {
            let mut zip = ZipWriter::new(Cursor::new(&mut buf));
            zip.start_file("capsule.wasm", SimpleFileOptions::default())
                .unwrap();
            zip.write_all(&wat::parse_str(format!("(component {imports})")).unwrap())
                .unwrap();
            zip.finish().unwrap();
        }
        buf
    }

    #[test]
    fn fit_an_interface_mismatch_is_unserved() {
        let levels = two_levels();
        let subject = FitSubject::component(contracts(&["murmur:driver/process@0.3.0"], &[]));
        let VersionFit::Unserved(unserved) = version_fit(&subject, &levels[1]) else {
            panic!("a 0.3.0 driver fits a level serving murmur:driver@0.4.0");
        };
        assert_eq!(unserved[0].package, "murmur:driver");
    }

    #[test]
    fn fit_empty_contracts_fit_every_level() {
        let levels = two_levels();
        let skill = WitContracts::default();
        assert_eq!(levels_accepting(&skill, &levels), vec![1, 2]);
        let wasi_only = contracts(&[], &["wasi:cli/stdout@0.2.0"]);
        assert_eq!(newest_fitting_level(&wasi_only, &levels), Some(2));
    }

    #[test]
    fn fit_indexed_reads_exports_and_imports() {
        let version = IndexedVersion {
            version: "1.0.0".to_string(),
            release: "v1".to_string(),
            sha256: "a".repeat(64),
            exports: vec!["murmur:tool/run@0.1.0".to_string()],
            imports: vec!["murmur:runtime/tokens@0.4.0".to_string()],
            requires: Requires::default(),
        };
        let subject = FitSubject::indexed(&version);
        assert_eq!(subject.contracts.exports, version.exports);
        assert_eq!(subject.contracts.imports, version.imports);
    }

    #[test]
    fn fit_stored_prefers_sidecar_contracts_then_bytes() {
        let bytes = artifact_importing(&["murmur:tool/run@0.1.0"]);
        let sidecar = contracts(&["murmur:hook/lifecycle@0.9.0"], &[]);

        let from_sidecar = FitSubject::stored(&meta(Some(sidecar.clone())), Some(&bytes));
        assert_eq!(from_sidecar.contracts, sidecar);

        let from_bytes = FitSubject::stored(&meta(None), Some(&bytes));
        assert_eq!(
            from_bytes.contracts,
            contracts(&[], &["murmur:tool/run@0.1.0"])
        );

        let neither = FitSubject::stored(&meta(None), None);
        assert_eq!(neither.contracts, WitContracts::default());
        let opaque = FitSubject::stored(&meta(None), Some(b"not a zip"));
        assert_eq!(opaque.contracts, WitContracts::default());
    }

    #[test]
    fn fit_a_tool_naming_no_driver_interface_fits_both_levels() {
        let levels = two_levels();
        let tool = contracts(&["murmur:tool/run@0.1.0"], &[]);
        assert_eq!(levels_accepting(&tool, &levels), vec![1, 2]);
        assert_eq!(newest_fitting_level(&tool, &levels), Some(2));
    }

    #[test]
    fn fit_a_process_driver_fits_only_the_level_it_was_built_against() {
        let levels = two_levels();
        let driver = contracts(&["murmur:driver/process@0.3.0"], &[]);
        let subject = FitSubject::component(driver.clone());
        assert_eq!(version_fit(&subject, &levels[0]), VersionFit::Fits);
        let VersionFit::Unserved(mismatched) = version_fit(&subject, &levels[1]) else {
            panic!("a 0.3.0 driver fits a level serving murmur:driver@0.4.0");
        };
        assert_eq!(mismatched.len(), 1);
        assert_eq!(mismatched[0].direction, ContractDirection::Export);
        assert_eq!(mismatched[0].package, "murmur:driver");
        assert_eq!(mismatched[0].served_version.as_deref(), Some("0.4.0"));
        assert_eq!(
            level_has_phrase(2, &mismatched[0]),
            "level 2 has murmur:driver@0.4.0"
        );
        assert_eq!(levels_accepting(&driver, &levels), vec![1]);
        assert_eq!(newest_fitting_level(&driver, &levels), Some(1));
    }

    #[test]
    fn fit_a_hook_at_an_older_version_fits_no_level() {
        let levels = two_levels();
        let hook = contracts(&["murmur:hook/lifecycle@0.8.0"], &[]);
        assert_eq!(levels_accepting(&hook, &levels), Vec::<u64>::new());
        assert_eq!(newest_fitting_level(&hook, &levels), None);
        let text = FitSubject::component(contracts(&[], &["murmur:text/stream@0.1.0"]));
        let VersionFit::Unserved(mismatched) = version_fit(&text, &levels[0]) else {
            panic!("murmur:text fits level 1");
        };
        assert_eq!(
            level_has_phrase(1, &mismatched[0]),
            "level 1 has no version of murmur:text"
        );
    }

    #[test]
    fn an_artifact_needing_a_later_mur_does_not_fit_and_a_dev_build_meets_its_own_release() {
        let levels = two_levels();
        let needing = |mur: &str| {
            FitSubject::declared(Requires {
                mur: Some(Version::parse(mur).unwrap()),
                nexus: Some(Version::parse("999.0.0").unwrap()),
            })
        };
        let dev = Version::parse("0.18.0-dev").unwrap();
        let cases = [
            ("0.18.0", &dev, VersionFit::Fits),
            ("0.17.9", &dev, VersionFit::Fits),
            (
                "0.18.1",
                &dev,
                VersionFit::NeedsLaterMur {
                    required: Version::parse("0.18.1").unwrap(),
                    running: Version::new(0, 18, 0),
                },
            ),
            (
                "999.0.0",
                &dev,
                VersionFit::NeedsLaterMur {
                    required: Version::parse("999.0.0").unwrap(),
                    running: Version::new(0, 18, 0),
                },
            ),
        ];
        for (mur, running, expected) in cases {
            assert_eq!(
                version_fit_on(&needing(mur), &levels[1], running),
                expected,
                "requires.mur {mur} on {running}"
            );
        }
        // `nexus` alone is never compared.
        let nexus_only = FitSubject::declared(Requires {
            mur: None,
            nexus: Some(Version::parse("999.0.0").unwrap()),
        });
        assert_eq!(
            version_fit_on(&nexus_only, &levels[1], &dev),
            VersionFit::Fits
        );
        // A later mur is decided before the interfaces.
        let mut both = needing("999.0.0");
        both.contracts = contracts(&["murmur:driver/process@0.3.0"], &[]);
        assert!(matches!(
            version_fit_on(&both, &levels[1], &dev),
            VersionFit::NeedsLaterMur { .. }
        ));
        assert_eq!(running_mur_release().pre, semver::Prerelease::EMPTY);
    }
}
