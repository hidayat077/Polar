//! Declarative TOML schema and validation for per-title game patches (`patches.toml`).
//!
//! Every registered entry is strictly gated by NSO build ID (32 lowercase hex characters,
//! matching `MOD.build_id[:0x10].hex()` in `dm/tools/patch_nso.py`).

use polar_core::{PolarError, Result};
use serde::{Deserialize, Serialize};

/// Root document of `<title_id>/patches.toml`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct GamePatchFile {
    pub title_id: String,
    #[serde(default)]
    pub cuts: Vec<CutSpec>,
    #[serde(default)]
    pub obs: Vec<ObsSpec>,
    #[serde(default)]
    pub capabilities: Vec<CapabilitySpec>,
    #[serde(default)]
    pub variant_cuts: Vec<VariantCutSpec>,
    #[serde(default)]
    pub match_cuts: Vec<MatchCutRuleSpec>,
}

/// One build-ID gated binary cut `(offset, old, new, reason)`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CutSpec {
    pub build_id: String,
    pub offset: u64,
    pub old: String,
    pub new: String,
    pub reason: String,
}

/// One build-ID gated observation gate `(offset, oid, orig_word, why[, replay])`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ObsSpec {
    pub build_id: String,
    pub offset: u64,
    pub oid: u32,
    pub orig_word: String,
    pub why: String,
    #[serde(default = "default_true")]
    pub replay: bool,
}

fn default_true() -> bool {
    true
}

/// Build-ID gated capability flags emitted into `<name>.fixups.tsv`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CapabilitySpec {
    pub build_id: String,
    pub values: Vec<String>,
}

/// Build-ID and variant gated binary cut (e.g. `43` for native 4:3).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct VariantCutSpec {
    pub variant: String,
    pub build_id: String,
    pub offset: u64,
    pub old: String,
    pub new: String,
    pub reason: String,
}

/// Relative cut inside a `MATCH_CUTS` function rule.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MatchCutEntry {
    pub offset: u64,
    pub old: String,
    pub new: String,
    pub reason: String,
}

/// One function specification inside a multi-function `MATCH_CUTS` rule.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MatchFunctionSpec {
    pub size: usize,
    pub fingerprints: Vec<String>,
    #[serde(default)]
    pub check: Option<String>,
    pub cuts: Vec<MatchCutEntry>,
}

/// Profile-scoped `MATCH_CUTS[module]` rule (single-function or multi-function).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MatchCutRuleSpec {
    pub module: String,
    pub name: String,
    #[serde(default)]
    pub size: Option<usize>,
    #[serde(default)]
    pub fingerprints: Option<Vec<String>>,
    #[serde(default)]
    pub check: Option<String>,
    #[serde(default)]
    pub cuts: Option<Vec<MatchCutEntry>>,
    #[serde(default)]
    pub functions: Option<Vec<MatchFunctionSpec>>,
}

fn is_lower_hex(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn validate_build_id(bid: &str, ctx: &str) -> Result<()> {
    if bid.len() != 32 || !is_lower_hex(bid) {
        return Err(PolarError::InvalidInput(format!(
            "{ctx}: invalid build_id '{bid}' (expected 32 lowercase hex chars)"
        )));
    }
    Ok(())
}

fn validate_cut_hex(old: &str, new: &str, ctx: &str) -> Result<()> {
    if !old.len().is_multiple_of(2)
        || !new.len().is_multiple_of(2)
        || !is_lower_hex(old)
        || !is_lower_hex(new)
    {
        return Err(PolarError::InvalidInput(format!(
            "{ctx}: cut bytes must be non-empty even-length lowercase hex"
        )));
    }
    if old.len() != new.len() {
        return Err(PolarError::InvalidInput(format!(
            "{ctx}: cut old/new byte length mismatch ({} vs {})",
            old.len() / 2,
            new.len() / 2
        )));
    }
    Ok(())
}

fn validate_fp(fp: &str, ctx: &str) -> Result<()> {
    if fp.len() != 64 || !is_lower_hex(fp) {
        return Err(PolarError::InvalidInput(format!(
            "{ctx}: invalid fingerprint '{fp}' (expected 64 lowercase hex chars)"
        )));
    }
    Ok(())
}

impl GamePatchFile {
    /// Parse and validate a `patches.toml` document.
    pub fn parse_toml(src: &str, origin: &str) -> Result<Self> {
        let doc: Self = toml::from_str(src)
            .map_err(|e| PolarError::InvalidInput(format!("{origin}: TOML parse error: {e}")))?;
        doc.validate(origin)?;
        Ok(doc)
    }

    /// Validate all build IDs, hex payloads, offsets, and rule shapes.
    pub fn validate(&self, origin: &str) -> Result<()> {
        if self.title_id.is_empty()
            || !self
                .title_id
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_lowercase())
        {
            return Err(PolarError::InvalidInput(format!(
                "{origin}: invalid title_id '{}'",
                self.title_id
            )));
        }
        for (i, c) in self.cuts.iter().enumerate() {
            let ctx = format!("{origin}: cuts[{i}]");
            validate_build_id(&c.build_id, &ctx)?;
            validate_cut_hex(&c.old, &c.new, &ctx)?;
            if c.reason.is_empty() {
                return Err(PolarError::InvalidInput(format!("{ctx}: empty reason")));
            }
        }
        for (i, o) in self.obs.iter().enumerate() {
            let ctx = format!("{origin}: obs[{i}]");
            validate_build_id(&o.build_id, &ctx)?;
            if o.orig_word.len() != 8 || !is_lower_hex(&o.orig_word) {
                return Err(PolarError::InvalidInput(format!(
                    "{ctx}: orig_word must be 8 lowercase hex chars"
                )));
            }
            if (o.offset & 3) != 0 {
                return Err(PolarError::InvalidInput(format!(
                    "{ctx}: offset {:#x} is not 4-byte aligned",
                    o.offset
                )));
            }
        }
        for (i, cap) in self.capabilities.iter().enumerate() {
            let ctx = format!("{origin}: capabilities[{i}]");
            validate_build_id(&cap.build_id, &ctx)?;
            if cap.values.iter().any(|v| v.is_empty()) {
                return Err(PolarError::InvalidInput(format!(
                    "{ctx}: empty capability name"
                )));
            }
        }
        for (i, vc) in self.variant_cuts.iter().enumerate() {
            let ctx = format!("{origin}: variant_cuts[{i}]");
            if vc.variant.is_empty() {
                return Err(PolarError::InvalidInput(format!("{ctx}: empty variant")));
            }
            validate_build_id(&vc.build_id, &ctx)?;
            validate_cut_hex(&vc.old, &vc.new, &ctx)?;
            if vc.reason.is_empty() {
                return Err(PolarError::InvalidInput(format!("{ctx}: empty reason")));
            }
        }
        for (i, mc) in self.match_cuts.iter().enumerate() {
            let ctx = format!("{origin}: match_cuts[{i}]");
            if mc.module.is_empty() || mc.name.is_empty() {
                return Err(PolarError::InvalidInput(format!(
                    "{ctx}: module and name must be non-empty"
                )));
            }
            match (&mc.functions, &mc.size, &mc.fingerprints, &mc.cuts) {
                (Some(fns), None, None, None) => {
                    if fns.len() < 2 {
                        return Err(PolarError::InvalidInput(format!(
                            "{ctx}: multi-function rule needs at least two functions"
                        )));
                    }
                    for (j, f) in fns.iter().enumerate() {
                        let fctx = format!("{ctx}.functions[{j}]");
                        if f.size == 0 || (f.size & 3) != 0 || f.fingerprints.is_empty() {
                            return Err(PolarError::InvalidInput(format!(
                                "{fctx}: invalid size or empty fingerprints"
                            )));
                        }
                        for fp in &f.fingerprints {
                            validate_fp(fp, &fctx)?;
                        }
                        for (k, c) in f.cuts.iter().enumerate() {
                            let cctx = format!("{fctx}.cuts[{k}]");
                            validate_cut_hex(&c.old, &c.new, &cctx)?;
                            if (c.offset as usize) + (c.old.len() / 2) > f.size {
                                return Err(PolarError::InvalidInput(format!(
                                    "{cctx}: cut extends past function size {:#x}",
                                    f.size
                                )));
                            }
                        }
                    }
                }
                (None, Some(sz), Some(fps), Some(cuts)) => {
                    if *sz == 0 || (*sz & 3) != 0 || fps.is_empty() || cuts.is_empty() {
                        return Err(PolarError::InvalidInput(format!(
                            "{ctx}: invalid single-function rule"
                        )));
                    }
                    for fp in fps {
                        validate_fp(fp, &ctx)?;
                    }
                    for (k, c) in cuts.iter().enumerate() {
                        let cctx = format!("{ctx}.cuts[{k}]");
                        validate_cut_hex(&c.old, &c.new, &cctx)?;
                        if (c.offset as usize) + (c.old.len() / 2) > *sz {
                            return Err(PolarError::InvalidInput(format!(
                                "{cctx}: cut extends past function size {sz:#x}"
                            )));
                        }
                    }
                }
                _ => {
                    return Err(PolarError::InvalidInput(format!(
                        "{ctx}: specify either `functions` or (`size`, `fingerprints`, `cuts`)"
                    )));
                }
            }
        }
        Ok(())
    }
}
