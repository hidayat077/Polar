//! Per-run environment overlay (`PackNative.run0` / `ondevice/env.txt` compatible).
//!
//! Tools must read configuration from an `EnvOverlay` instead of mutating global
//! process environment variables (`std::env::set_var` is unsound across threads
//! and would leak state between `:pack` runs).

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};

use crate::error::{PolarError, Result};

/// Immutable-by-convention per-run environment snapshot with overlay support.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnvOverlay {
    vars: BTreeMap<OsString, OsString>,
}

impl EnvOverlay {
    /// Create an empty environment overlay (useful for isolated tests).
    pub fn empty() -> Self {
        Self {
            vars: BTreeMap::new(),
        }
    }

    /// Snapshot the current process environment via `std::env::vars_os()`.
    pub fn from_process() -> Self {
        Self {
            vars: std::env::vars_os().collect(),
        }
    }

    /// Snapshot the current process environment and apply `KEY=VALUE` pairs on top.
    pub fn from_process_with_pairs<I, S>(pairs: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut env = Self::from_process();
        env.apply_pairs(pairs);
        env
    }

    /// Build an environment containing only the supplied `KEY=VALUE` pairs.
    pub fn from_pairs<I, S>(pairs: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut env = Self::empty();
        env.apply_pairs(pairs);
        env
    }

    /// Apply `KEY=VALUE` pairs (matching `dm_pack.c` `k, _, v = kv.partition('=')`).
    ///
    /// Entries without `=` set `k` to an empty string; entries with an empty key
    /// are ignored.
    pub fn apply_pairs<I, S>(&mut self, pairs: I)
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        for raw in pairs {
            let s = raw.as_ref();
            let (key, val) = match s.split_once('=') {
                Some((k, v)) => (k, v),
                None => (s, ""),
            };
            if !key.is_empty() {
                self.set(key, val);
            }
        }
    }

    /// Set a single key/value pair in this overlay without mutating process env.
    pub fn set(&mut self, key: impl Into<OsString>, value: impl Into<OsString>) {
        self.vars.insert(key.into(), value.into());
    }

    /// Remove a key from this overlay.
    pub fn remove(&mut self, key: impl AsRef<OsStr>) {
        self.vars.remove(key.as_ref());
    }

    /// Look up a raw `OsStr` value.
    pub fn get_os(&self, key: impl AsRef<OsStr>) -> Option<&OsStr> {
        self.vars.get(key.as_ref()).map(OsString::as_os_str)
    }

    /// Look up a UTF-8 string value. Returns `None` if missing or non-UTF-8.
    pub fn get(&self, key: impl AsRef<OsStr>) -> Option<&str> {
        self.get_os(key).and_then(OsStr::to_str)
    }

    /// Look up a non-empty UTF-8 string value.
    pub fn get_non_empty(&self, key: impl AsRef<OsStr>) -> Option<&str> {
        self.get(key).filter(|v| !v.is_empty())
    }

    /// Parse a Polar boolean flag (`"1"` => `true`, `"0"` or empty => `false`).
    ///
    /// Returns `default` when the variable is unset or empty, and returns
    /// `Err(PolarError::InvalidInput)` for unrecognized values.
    pub fn get_flag(&self, key: impl AsRef<OsStr>, default: bool) -> Result<bool> {
        let key_ref = key.as_ref();
        match self.get(key_ref) {
            None => Ok(default),
            Some(raw) => match raw.trim() {
                "" => Ok(default),
                "1" => Ok(true),
                "0" => Ok(false),
                other => Err(PolarError::InvalidInput(format!(
                    "invalid boolean flag {}={:?} (expected '0' or '1')",
                    key_ref.to_string_lossy(),
                    other
                ))),
            },
        }
    }

    /// Parse a signed integer (`i64`) variable, returning `default` when unset or empty.
    pub fn get_i64(&self, key: impl AsRef<OsStr>, default: i64) -> Result<i64> {
        let key_ref = key.as_ref();
        match self.get(key_ref) {
            None => Ok(default),
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Ok(default);
                }
                trimmed.parse::<i64>().map_err(|_| {
                    PolarError::InvalidInput(format!(
                        "invalid integer {}={:?}",
                        key_ref.to_string_lossy(),
                        trimmed
                    ))
                })
            }
        }
    }

    /// Parse an unsigned integer (`usize`) variable, returning `default` when unset or empty.
    pub fn get_usize(&self, key: impl AsRef<OsStr>, default: usize) -> Result<usize> {
        let key_ref = key.as_ref();
        match self.get(key_ref) {
            None => Ok(default),
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Ok(default);
                }
                trimmed.parse::<usize>().map_err(|_| {
                    PolarError::InvalidInput(format!(
                        "invalid unsigned integer {}={:?}",
                        key_ref.to_string_lossy(),
                        trimmed
                    ))
                })
            }
        }
    }

    /// Iterate over all `(key, value)` entries in deterministic sorted key order.
    pub fn iter(&self) -> impl Iterator<Item = (&OsStr, &OsStr)> {
        self.vars
            .iter()
            .map(|(k, v)| (k.as_os_str(), v.as_os_str()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_pairs_override_without_mutating_process_env() {
        let key = "POLAR_TEST_OVERLAY_UNIQUE_9182";
        assert!(std::env::var_os(key).is_none());

        let env = EnvOverlay::from_process_with_pairs([
            format!("{key}=first"),
            format!("{key}=second=with=equals"),
            "=ignored".to_owned(),
            "POLAR_EMPTY_VAL".to_owned(),
        ]);

        assert_eq!(env.get(key), Some("second=with=equals"));
        assert_eq!(env.get("POLAR_EMPTY_VAL"), Some(""));
        assert_eq!(env.get_non_empty("POLAR_EMPTY_VAL"), None);
        assert!(std::env::var_os(key).is_none());
    }

    #[test]
    fn flag_and_integer_parsing() {
        let env = EnvOverlay::from_pairs([
            "FLAG_ON=1",
            "FLAG_OFF=0",
            "FLAG_EMPTY=",
            "FLAG_BAD=yes",
            "JOBS=4",
            "NEG=-2",
            "BAD_INT=abc",
        ]);

        assert!(env.get_flag("FLAG_ON", false).unwrap());
        assert!(!env.get_flag("FLAG_OFF", true).unwrap());
        assert!(env.get_flag("FLAG_EMPTY", true).unwrap());
        assert!(!env.get_flag("FLAG_MISSING", false).unwrap());
        assert!(env.get_flag("FLAG_BAD", false).is_err());

        assert_eq!(env.get_usize("JOBS", 1).unwrap(), 4);
        assert_eq!(env.get_usize("MISSING", 2).unwrap(), 2);
        assert!(env.get_usize("NEG", 1).is_err());
        assert_eq!(env.get_i64("NEG", 0).unwrap(), -2);
        assert!(env.get_i64("BAD_INT", 0).is_err());
    }
}
