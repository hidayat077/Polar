//! Build-ID gated game patch registry (Phase 5 — WU-5C.1).
//!
//! Combines compile-time embedded declarative `data/game_patches/*.toml` definitions with
//! optional runtime `<games_dir>/<title_id>/patches.toml` overlays (`DM_GAMES_DIR` / `meta.zip`).

pub mod docs;
pub mod loader;
pub mod primitives;
pub mod procedural;
pub mod schema;

use std::collections::BTreeMap;
use std::path::Path;

use polar_core::{EnvOverlay, PolarError, Result};

use crate::game_patches::primitives::check_by_name;
use crate::game_patches::schema::{
    CapabilitySpec, CutSpec, GamePatchFile, MatchCutRuleSpec, ObsSpec, VariantCutSpec,
};
use crate::match_ir::{CutRule, CutRuleKind, FunctionSpec, RelativeCut};

/// Compiled lookup registry over validated [`GamePatchFile`] entries.
#[derive(Debug, Default, Clone)]
pub struct GamePatchRegistry {
    files: BTreeMap<String, GamePatchFile>,
    cuts: BTreeMap<String, Vec<CutSpec>>,
    cuts_owner: BTreeMap<String, String>,
    obs: BTreeMap<String, Vec<ObsSpec>>,
    obs_owner: BTreeMap<String, String>,
    capabilities: BTreeMap<String, Vec<String>>,
    capabilities_owner: BTreeMap<String, String>,
    variant_cuts: BTreeMap<(String, String), Vec<VariantCutSpec>>,
    variant_cuts_owner: BTreeMap<(String, String), String>,
}

impl GamePatchRegistry {
    /// Build a registry from validated patch files, rejecting duplicate build-ID claims.
    pub fn from_files(files: Vec<GamePatchFile>) -> Result<Self> {
        let mut reg = Self::default();
        for doc in files {
            let tid = doc.title_id.clone();

            for c in &doc.cuts {
                if let Some(prev) = reg.cuts_owner.get(&c.build_id) {
                    if prev != &tid {
                        return Err(PolarError::InvalidInput(format!(
                            "CUTS of build {} claimed by both {prev} and {tid}",
                            c.build_id
                        )));
                    }
                } else {
                    reg.cuts_owner.insert(c.build_id.clone(), tid.clone());
                }
                reg.cuts
                    .entry(c.build_id.clone())
                    .or_default()
                    .push(c.clone());
            }

            for o in &doc.obs {
                if let Some(prev) = reg.obs_owner.get(&o.build_id) {
                    if prev != &tid {
                        return Err(PolarError::InvalidInput(format!(
                            "OBS of build {} claimed by both {prev} and {tid}",
                            o.build_id
                        )));
                    }
                } else {
                    reg.obs_owner.insert(o.build_id.clone(), tid.clone());
                }
                reg.obs
                    .entry(o.build_id.clone())
                    .or_default()
                    .push(o.clone());
            }

            for cap in &doc.capabilities {
                if let Some(prev) = reg.capabilities_owner.get(&cap.build_id) {
                    if prev != &tid {
                        return Err(PolarError::InvalidInput(format!(
                            "CAPABILITIES of build {} claimed by both {prev} and {tid}",
                            cap.build_id
                        )));
                    }
                } else {
                    reg.capabilities_owner
                        .insert(cap.build_id.clone(), tid.clone());
                }
                let slot = reg.capabilities.entry(cap.build_id.clone()).or_default();
                for v in &cap.values {
                    if !slot.contains(v) {
                        slot.push(v.clone());
                    }
                }
            }

            for vc in &doc.variant_cuts {
                let key = (vc.variant.clone(), vc.build_id.clone());
                if let Some(prev) = reg.variant_cuts_owner.get(&key) {
                    if prev != &tid {
                        return Err(PolarError::InvalidInput(format!(
                            "VARIANT_CUTS {} of build {} claimed by both {prev} and {tid}",
                            vc.variant, vc.build_id
                        )));
                    }
                } else {
                    reg.variant_cuts_owner.insert(key.clone(), tid.clone());
                }
                reg.variant_cuts.entry(key).or_default().push(vc.clone());
            }

            reg.files.insert(tid, doc);
        }
        Ok(reg)
    }

    /// Load only the compile-time embedded declarative patch files.
    pub fn load_embedded() -> Result<Self> {
        Self::from_files(loader::load_embedded()?)
    }

    /// Load embedded patches plus optional `DM_GAMES_DIR` / `extra_games_dir` overlays.
    pub fn load_default(env: &EnvOverlay, extra_games_dir: Option<&Path>) -> Result<Self> {
        Self::from_files(loader::load_all(env, extra_games_dir)?)
    }

    /// Load patches exclusively from a directory containing `<title_id>/patches.toml`.
    pub fn load_from_dir(dir: &Path) -> Result<Self> {
        Self::from_files(loader::load_from_dir(dir)?)
    }

    /// Sorted list of all loaded declarative TOML title IDs.
    pub fn title_ids(&self) -> Vec<&str> {
        self.files.keys().map(String::as_str).collect()
    }

    /// Sorted union of all declarative TOML and procedural title IDs.
    pub fn all_title_ids(&self) -> Vec<String> {
        let mut set: std::collections::BTreeSet<String> = self.files.keys().cloned().collect();
        for &tid in procedural::PROCEDURAL_TITLE_IDS {
            set.insert(tid.to_owned());
        }
        set.into_iter().collect()
    }

    /// Registered `CUTS` for a 32-hex-char (16-byte) build ID, if any.
    pub fn cuts_for(&self, build_id: &str) -> Option<&[CutSpec]> {
        self.cuts.get(build_id).map(Vec::as_slice)
    }

    /// Registered `VARIANT_CUTS` for `(variant, build_id)`, if any.
    pub fn variant_cuts_for(&self, variant: &str, build_id: &str) -> Option<&[VariantCutSpec]> {
        self.variant_cuts
            .get(&(variant.to_owned(), build_id.to_owned()))
            .map(Vec::as_slice)
    }

    /// Registered `OBS` gates for a build ID, if any.
    pub fn obs_for(&self, build_id: &str) -> Option<&[ObsSpec]> {
        self.obs.get(build_id).map(Vec::as_slice)
    }

    /// Registered `CAPABILITIES` for a build ID, if any.
    pub fn capabilities_for(&self, build_id: &str) -> Option<&[String]> {
        self.capabilities.get(build_id).map(Vec::as_slice)
    }

    /// Raw declarative `MATCH_CUTS` rules for `(profile, module)`.
    pub fn match_cut_specs(&self, profile: &str, module: &str) -> Vec<&MatchCutRuleSpec> {
        let Some(doc) = self.files.get(profile) else {
            return Vec::new();
        };
        doc.match_cuts
            .iter()
            .filter(|r| r.module == module)
            .collect()
    }

    /// Compile declarative `MATCH_CUTS` rules for `(profile, module)` into `match_ir::CutRule`.
    pub fn match_cuts_for(&self, profile: &str, module: &str) -> Result<Vec<CutRule>> {
        let specs = self.match_cut_specs(profile, module);
        let mut out = Vec::with_capacity(specs.len());
        for s in specs {
            let kind = if let Some(ref fns) = s.functions {
                let mut parts = Vec::with_capacity(fns.len());
                for f in fns {
                    let check = match &f.check {
                        Some(name) => Some(check_by_name(name)?),
                        None => None,
                    };
                    parts.push(FunctionSpec {
                        size: f.size,
                        fingerprints: f.fingerprints.clone(),
                        cuts: f
                            .cuts
                            .iter()
                            .map(|c| RelativeCut {
                                delta: c.offset as usize,
                                old: c.old.clone(),
                                new: c.new.clone(),
                                reason: c.reason.clone(),
                            })
                            .collect(),
                        called_by: None,
                        check,
                    });
                }
                CutRuleKind::Multi(parts)
            } else {
                let check = match &s.check {
                    Some(name) => Some(check_by_name(name)?),
                    None => None,
                };
                CutRuleKind::Single(FunctionSpec {
                    size: s.size.unwrap_or(0),
                    fingerprints: s.fingerprints.clone().unwrap_or_default(),
                    cuts: s
                        .cuts
                        .as_deref()
                        .unwrap_or(&[])
                        .iter()
                        .map(|c| RelativeCut {
                            delta: c.offset as usize,
                            old: c.old.clone(),
                            new: c.new.clone(),
                            reason: c.reason.clone(),
                        })
                        .collect(),
                    called_by: None,
                    check,
                })
            };
            out.push(CutRule {
                name: s.name.clone(),
                alias_only: false,
                fps_60: false,
                kind,
            });
        }
        Ok(out)
    }

    /// Return the loaded [`GamePatchFile`] for a specific title ID.
    pub fn file(&self, title_id: &str) -> Option<&GamePatchFile> {
        self.files.get(title_id)
    }

    /// Deterministic JSON dump matching the Python parity extractor schema.
    pub fn dump_json(&self, filter_game: Option<&str>) -> Result<String> {
        let map: BTreeMap<&str, &GamePatchFile> = self
            .files
            .iter()
            .filter(|(tid, _)| filter_game.is_none_or(|f| f == tid.as_str()))
            .map(|(k, v)| (k.as_str(), v))
            .collect();
        serde_json::to_string_pretty(&map)
            .map_err(|e| PolarError::InvalidInput(format!("JSON encode error: {e}")))
    }

    /// Validate that `CapabilitySpec` stays re-exported for callers inspecting raw schemas.
    pub fn capability_specs(&self, title_id: &str) -> &[CapabilitySpec] {
        self.files
            .get(title_id)
            .map(|f| f.capabilities.as_slice())
            .unwrap_or(&[])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_registry_loads_and_gates_by_build_id() {
        let reg = GamePatchRegistry::load_embedded();
        assert!(reg.is_ok(), "embedded patches failed: {:?}", reg.err());
        let reg = match reg {
            Ok(r) => r,
            Err(_) => return,
        };
        assert_eq!(reg.title_ids().len(), 45);
        assert_eq!(reg.all_title_ids().len(), 56);
        assert!(reg.cuts_for("00000000000000000000000000000000").is_none());
        assert_eq!(
            reg.capabilities_for("3c10ec35c5ef4c3686b4053afb0e58e7"),
            Some(["DYNAMIC_RESOLUTION".to_owned()].as_slice())
        );
        assert!(reg.match_cuts_for("010003F003A34000", "main").is_ok());
    }

    #[test]
    fn rejects_duplicate_build_id_across_titles() {
        let a = GamePatchFile::parse_toml(
            r#"
title_id = "0100000000000001"
[[cuts]]
build_id = "deadbeefcafebabe0011223344556677"
offset = 0x10
old = "1f2003d5"
new = "1f2003d5"
reason = "test a"
"#,
            "a.toml",
        );
        let b = GamePatchFile::parse_toml(
            r#"
title_id = "0100000000000002"
[[cuts]]
build_id = "deadbeefcafebabe0011223344556677"
offset = 0x10
old = "1f2003d5"
new = "1f2003d5"
reason = "test b"
"#,
            "b.toml",
        );
        if let (Ok(fa), Ok(fb)) = (a, b) {
            let err = GamePatchRegistry::from_files(vec![fa, fb]);
            assert!(err.is_err());
        }
    }
}
