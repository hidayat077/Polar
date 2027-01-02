//! Smoke tests verifying the Rust-vs-Python parity test harness (`WU-0.3`).

use std::fs;
use std::path::Path;

use polar_parity::{ParityCase, OUT_DIR_PLACEHOLDER};
use tempfile::TempDir;

const PYTHON_SMOKE_ECHO: &str = r#"import argparse, os, pathlib, sys

p = argparse.ArgumentParser()
p.add_argument("--out", required=True)
p.add_argument("--env-key")
p.add_argument("--stage", default="smoke")
p.add_argument("--steps", type=int, default=1)
p.add_argument("--red")
p.add_argument("--exit", dest="exit_code", type=int, default=0)
p.add_argument("--tamper", action="store_true")
args = p.parse_args()

out = pathlib.Path(args.out)
out.mkdir(parents=True, exist_ok=True)

print(f"stage: {args.stage}", flush=True)
for i in range(1, args.steps + 1):
    print(f"progress {i} {args.steps} smoke", flush=True)

lines = [f"stage={args.stage}\n", f"steps={args.steps}\n"]
if args.env_key:
    val = os.environ.get(args.env_key, "")
    lines.append(f"env.{args.env_key}={val}\n")
    (out / "env.txt").write_text(f"{args.env_key}={val}\n", encoding="utf-8")

if args.tamper:
    lines.append("tampered=true\n")

(out / "result.txt").write_text("".join(lines), encoding="utf-8")

if args.red:
    print(f"[RED] {args.red}", flush=True)
if args.exit_code == 130:
    print("[dm_pack] interrupted", flush=True)

sys.exit(args.exit_code)
"#;

fn write_fixture_script(dir: &Path) -> std::path::PathBuf {
    let script = dir.join("smoke_echo.py");
    fs::write(&script, PYTHON_SMOKE_ECHO).unwrap();
    script
}

#[test]
fn parity_smoke_exact_match() {
    let script_dir = TempDir::new().unwrap();
    let script = write_fixture_script(script_dir.path());

    let report = ParityCase::new(
        &script,
        [
            "--out",
            OUT_DIR_PLACEHOLDER,
            "--env-key",
            "POLAR_PARITY_TAG",
            "--stage",
            "checking outputs",
            "--steps",
            "3",
        ],
        [
            "smoke-echo",
            "--out",
            OUT_DIR_PLACEHOLDER,
            "--env-key",
            "POLAR_PARITY_TAG",
            "--stage",
            "checking outputs",
            "--steps",
            "3",
        ],
    )
    .env("POLAR_PARITY_TAG", "phase0-exact")
    .run()
    .unwrap();

    assert!(report.is_match(), "{}", report.diff_summary());
    assert_eq!(report.rust.exit_code, 0);
    assert_eq!(
        report.rust.protocol_lines,
        vec![
            "stage: checking outputs",
            "progress 1 3 smoke",
            "progress 2 3 smoke",
            "progress 3 3 smoke",
        ]
    );
    assert_eq!(report.rust.files.len(), 2);
}

#[test]
fn parity_smoke_matches_interrupted_and_red_tokens() {
    let script_dir = TempDir::new().unwrap();
    let script = write_fixture_script(script_dir.path());

    let report = ParityCase::new(
        &script,
        [
            "--out",
            OUT_DIR_PLACEHOLDER,
            "--stage",
            "cancelling",
            "--steps",
            "1",
            "--red",
            "synthetic failure token",
            "--exit",
            "130",
        ],
        [
            "smoke-echo",
            "--out",
            OUT_DIR_PLACEHOLDER,
            "--stage",
            "cancelling",
            "--steps",
            "1",
            "--red",
            "synthetic failure token",
            "--exit",
            "130",
        ],
    )
    .run()
    .unwrap();

    assert!(report.is_match(), "{}", report.diff_summary());
    assert_eq!(report.rust.exit_code, 130);
    assert!(report
        .rust
        .protocol_lines
        .contains(&"[RED] synthetic failure token".to_owned()));
    assert!(report
        .rust
        .protocol_lines
        .contains(&"[dm_pack] interrupted".to_owned()));
}

#[test]
fn parity_smoke_detects_exit_protocol_and_file_mismatches() {
    let script_dir = TempDir::new().unwrap();
    let script = write_fixture_script(script_dir.path());

    let report = ParityCase::new(
        &script,
        [
            "--out",
            OUT_DIR_PLACEHOLDER,
            "--stage",
            "python-stage",
            "--steps",
            "2",
            "--exit",
            "1",
            "--tamper",
        ],
        [
            "smoke-echo",
            "--out",
            OUT_DIR_PLACEHOLDER,
            "--stage",
            "rust-stage",
            "--steps",
            "2",
            "--exit",
            "0",
        ],
    )
    .run()
    .unwrap();

    assert!(!report.is_match());
    assert!(!report.exit_code_match);
    assert!(!report.protocol_match);
    assert!(!report.file_diffs.is_empty());

    let diff = report.diff_summary();
    assert!(diff.contains("exit_code: python=1 rust=0"), "{diff}");
    assert!(diff.contains("protocol_lines:"), "{diff}");
    assert!(diff.contains("result.txt"), "{diff}");
}
