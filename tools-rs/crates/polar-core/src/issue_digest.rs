//! Issue log extractor, safe filename sanitizer, and key-redacting digest helpers
//! (offline core of `scripts/issue_digest.py`).

use std::fs;
use std::path::{Path, PathBuf};

use regex::Regex;

use crate::error::{PolarError, Result};

pub const FETCH_EXTS: &[&str] = &[".log", ".txt", ".zip"];
pub const MAX_BYTES: u64 = 64 << 20;
pub const BOT_MARK: &str = "<!-- polar-issue-digest -->";

/// Sanitize an attachment name for local storage (`[A-Za-z0-9._-]+`, max 120 chars).
pub fn safe_name(s: &str) -> String {
    let mut out = String::new();
    let mut prev_bad = false;
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
            out.push(ch);
            prev_bad = false;
        } else if !prev_bad {
            out.push('_');
            prev_bad = true;
        }
    }
    let truncated: String = out.chars().take(120).collect();
    if truncated.is_empty() {
        "file".to_owned()
    } else {
        truncated
    }
}

/// Redact hex lines that resemble Switch cryptographic keys (32+ consecutive hex
/// chars following key-like labels) so digests never leak keys.
pub fn redact_key_like_lines(text: &str) -> String {
    let Ok(key_re) = Regex::new(
        r"(?i)\b(?:prod\.keys|title\.keys|[a-z0-9_]*key[a-z0-9_]*)\s*[=:]\s*[0-9a-f]{32,}\b",
    ) else {
        return text.to_owned();
    };
    key_re.replace_all(text, "[REDACTED_KEY]").into_owned()
}

/// Extracted log file recorded by `split_body`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedLog {
    pub path: PathBuf,
    pub source: String,
}

/// Split pasted `[nxlaunch]` / `[dm]` log blocks out of an issue/comment body into
/// files under `dir`, replacing them with `[log pasted here: N lines → <name>]` pointers
/// (matching `scripts/issue_digest.py::split_body`).
pub fn split_body(
    text: &str,
    where_label: &str,
    dir: &Path,
    logs: &mut Vec<ExtractedLog>,
) -> Result<String> {
    let log_start = Regex::new(r"^(```[\w-]*)?\[?(nxlaunch|dm)\] ")
        .map_err(|e| PolarError::InvalidInput(e.to_string()))?;
    let log_end = Regex::new(r"^(### |</?details>|<summary>|```\s*$)")
        .map_err(|e| PolarError::InvalidInput(e.to_string()))?;
    let fence_open =
        Regex::new(r"^```[\w-]*\s*$").map_err(|e| PolarError::InvalidInput(e.to_string()))?;
    let details_wrap = Regex::new(
        r"<details>\s*<summary>[^<]*</summary>\s*(\[log pasted here[^\]]*\])\s*</details>",
    )
    .map_err(|e| PolarError::InvalidInput(e.to_string()))?;
    let multi_nl = Regex::new(r"\n{3,}").map_err(|e| PolarError::InvalidInput(e.to_string()))?;

    let normalized = text.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let mut out: Vec<String> = Vec::new();
    let mut i = 0usize;

    while i < lines.len() {
        if !log_start.is_match(lines[i]) {
            out.push(lines[i].to_owned());
            i += 1;
            continue;
        }
        let mut j = i;
        while j < lines.len() && (j == i || !log_end.is_match(lines[j])) {
            j += 1;
        }
        let mut block: Vec<String> = lines[i..j].iter().map(|s| (*s).to_owned()).collect();
        if let Some(first) = block.first_mut() {
            if let Some(caps) = log_start.captures(first) {
                if let (Some(full), Some(tag)) = (caps.get(0), caps.get(2)) {
                    let replacement = format!("[{}] ", tag.as_str());
                    *first = format!("{replacement}{}", &first[full.end()..]);
                }
            }
        }
        let matching_lines = block.iter().filter(|x| log_start.is_match(x)).count();
        if matching_lines < 3 {
            for line in &lines[i..j] {
                out.push((*line).to_owned());
            }
            i = j;
            continue;
        }
        if out.last().is_some_and(|l| fence_open.is_match(l)) {
            out.pop();
        }
        fs::create_dir_all(dir)
            .map_err(|e| PolarError::io(format!("creating {}", dir.display()), e))?;
        let fname = format!("{where_label}-pasted-{}.log", logs.len() + 1);
        let p = dir.join(&fname);
        let body_out = redact_key_like_lines(&(block.join("\n") + "\n"));
        fs::write(&p, body_out)
            .map_err(|e| PolarError::io(format!("writing {}", p.display()), e))?;
        logs.push(ExtractedLog {
            path: p,
            source: format!("pasted in {where_label}"),
        });
        out.push(format!(
            "[log pasted here: {} lines \u{2192} {fname}]",
            block.len()
        ));
        i = j + usize::from(j < lines.len() && lines[j].starts_with("```"));
    }

    let joined = out.join("\n");
    let unwrapped = details_wrap.replace_all(&joined, "$1");
    let collapsed = multi_nl.replace_all(&unwrapped, "\n\n");
    Ok(collapsed.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn splits_unfenced_fenced_and_glued_logs_and_redacts_keys() {
        let dir = TempDir::new().unwrap();
        let log = [
            "[nxlaunch] env X0=1",
            "[nxlaunch] env X1=1",
            "[nxlaunch] env X2=1",
            "[dm] main: base 0x1",
            "[dm] master_key_00 = 0123456789abcdef0123456789abcdef",
        ];

        let mut logs = Vec::new();
        let body = format!(
            "<details>\n<summary>Log</summary>\n\n```{}\n{}\n```\n</details>\n\nafter",
            &log[0][1..],
            log[1..].join("\n")
        );
        let cleaned = split_body(&body, "issue", dir.path(), &mut logs).unwrap();
        assert_eq!(logs.len(), 1);
        assert_eq!(
            cleaned,
            "[log pasted here: 5 lines \u{2192} issue-pasted-1.log]\n\nafter"
        );
        let written = fs::read_to_string(&logs[0].path).unwrap();
        assert!(written.contains("[REDACTED_KEY]"));
        assert!(!written.contains("0123456789abcdef0123456789abcdef"));

        // Short blocks (< 3 matching lines) remain inline.
        let mut logs2 = Vec::new();
        let short = "see this line:\n[dm] [RED] one line\nthat is all";
        let out2 = split_body(short, "issue", dir.path(), &mut logs2).unwrap();
        assert!(logs2.is_empty());
        assert!(out2.contains("[dm] [RED] one line"));
    }
}
