//! Polar command-line tooling (`polar-tool`).
//!
//! Phase 0 foundation binary providing core diagnostics and parity smoke
//! subcommands while Python tooling remains the default pipeline.

#![deny(clippy::unwrap_used, clippy::expect_used, unsafe_op_in_unsafe_fn)]

use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

use polar_core::{EnvOverlay, LogSink, PolarError, Result, EXIT_INTERRUPTED, EXIT_OK};

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let env = EnvOverlay::from_process();
    let log = LogSink::stdout();

    let code = match dispatch(&args, &env, &log) {
        Ok(c) => c,
        Err(err) => {
            if err.is_interrupted() {
                let _ = log.emit_interrupted();
            } else {
                let _ = log.emit_red(&err.to_string());
            }
            err.exit_code()
        }
    };

    ExitCode::from(u8::try_from(code).unwrap_or(1))
}

fn dispatch(args: &[String], env: &EnvOverlay, log: &LogSink) -> Result<i32> {
    let Some(cmd) = args.first().map(String::as_str) else {
        print_help(log)?;
        return Ok(EXIT_OK);
    };

    match cmd {
        "--version" | "-V" | "version" => {
            log.emit_line(&format!("polar-tool {VERSION}"))?;
            Ok(EXIT_OK)
        }
        "--help" | "-h" | "help" => {
            print_help(log)?;
            Ok(EXIT_OK)
        }
        "check-env" => cmd_check_env(&args[1..], env, log),
        "smoke-echo" => cmd_smoke_echo(&args[1..], env, log),
        other => Err(PolarError::InvalidInput(format!(
            "unknown subcommand '{other}' (run `polar-tool help`)"
        ))),
    }
}

fn print_help(log: &LogSink) -> Result<()> {
    log.emit_line(&format!("polar-tool {VERSION} (Phase 0 foundation)"))?;
    log.emit_line("Usage:")?;
    log.emit_line("  polar-tool --version")?;
    log.emit_line("  polar-tool help")?;
    log.emit_line("  polar-tool check-env <KEY> [KEY...]")?;
    log.emit_line(
        "  polar-tool smoke-echo --out <DIR> [--env-key <KEY>] [--stage <TEXT>] [--steps <N>] [--red <MSG>] [--exit <CODE>]",
    )?;
    Ok(())
}

fn cmd_check_env(args: &[String], env: &EnvOverlay, log: &LogSink) -> Result<i32> {
    if args.is_empty() {
        return Err(PolarError::InvalidInput(
            "check-env requires at least one environment key".to_owned(),
        ));
    }
    for key in args {
        match env.get(key) {
            Some(val) => log.emit_line(&format!("{key}={val}"))?,
            None => log.emit_line(&format!("{key}=<unset>"))?,
        }
    }
    Ok(EXIT_OK)
}

#[derive(Default)]
struct SmokeOpts {
    out_dir: Option<PathBuf>,
    env_key: Option<String>,
    stage: Option<String>,
    steps: u64,
    red: Option<String>,
    exit_code: i32,
}

fn parse_smoke_opts(args: &[String]) -> Result<SmokeOpts> {
    let mut opts = SmokeOpts {
        steps: 1,
        ..SmokeOpts::default()
    };
    let mut idx = 0usize;
    while idx < args.len() {
        let flag = args[idx].as_str();
        let next_val = |i: &mut usize, name: &str| -> Result<String> {
            *i += 1;
            args.get(*i).cloned().ok_or_else(|| {
                PolarError::InvalidInput(format!("smoke-echo: missing value for {name}"))
            })
        };
        match flag {
            "--out" => opts.out_dir = Some(PathBuf::from(next_val(&mut idx, "--out")?)),
            "--env-key" => opts.env_key = Some(next_val(&mut idx, "--env-key")?),
            "--stage" => opts.stage = Some(next_val(&mut idx, "--stage")?),
            "--steps" => {
                let raw = next_val(&mut idx, "--steps")?;
                opts.steps = raw.parse::<u64>().map_err(|_| {
                    PolarError::InvalidInput(format!("smoke-echo: invalid --steps value {raw:?}"))
                })?;
            }
            "--red" => opts.red = Some(next_val(&mut idx, "--red")?),
            "--exit" => {
                let raw = next_val(&mut idx, "--exit")?;
                opts.exit_code = raw.parse::<i32>().map_err(|_| {
                    PolarError::InvalidInput(format!("smoke-echo: invalid --exit value {raw:?}"))
                })?;
            }
            other => {
                return Err(PolarError::InvalidInput(format!(
                    "smoke-echo: unrecognized argument {other:?}"
                )));
            }
        }
        idx += 1;
    }
    if opts.out_dir.is_none() {
        return Err(PolarError::InvalidInput(
            "smoke-echo: --out <DIR> is required".to_owned(),
        ));
    }
    Ok(opts)
}

fn cmd_smoke_echo(args: &[String], env: &EnvOverlay, log: &LogSink) -> Result<i32> {
    let opts = parse_smoke_opts(args)?;
    let out_dir = opts.out_dir.ok_or_else(|| {
        PolarError::InvalidInput("smoke-echo: --out <DIR> is required".to_owned())
    })?;

    fs::create_dir_all(&out_dir)
        .map_err(|e| PolarError::io(format!("creating output dir {}", out_dir.display()), e))?;

    let stage_text = opts.stage.as_deref().unwrap_or("smoke");
    log.emit_stage(stage_text)?;
    for step in 1..=opts.steps {
        log.emit_progress(step, opts.steps, Some("smoke"))?;
    }

    let mut summary = String::new();
    summary.push_str(&format!("stage={stage_text}\n"));
    summary.push_str(&format!("steps={}\n", opts.steps));
    if let Some(key) = opts.env_key.as_deref() {
        let val = env.get(key).unwrap_or("");
        summary.push_str(&format!("env.{key}={val}\n"));
        let env_path = out_dir.join("env.txt");
        fs::write(&env_path, format!("{key}={val}\n"))
            .map_err(|e| PolarError::io(format!("writing {}", env_path.display()), e))?;
    }

    let result_path = out_dir.join("result.txt");
    fs::write(&result_path, summary)
        .map_err(|e| PolarError::io(format!("writing {}", result_path.display()), e))?;

    if let Some(red_msg) = opts.red.as_deref() {
        log.emit_red(red_msg)?;
    }
    if opts.exit_code == EXIT_INTERRUPTED {
        log.emit_interrupted()?;
    }

    Ok(opts.exit_code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_and_check_env_work() {
        let log = LogSink::in_memory();
        let env = EnvOverlay::from_pairs(["POLAR_DEMO=ok"]);

        assert_eq!(
            dispatch(&["--version".to_owned()], &env, &log).unwrap(),
            EXIT_OK
        );
        assert_eq!(
            dispatch(
                &[
                    "check-env".to_owned(),
                    "POLAR_DEMO".to_owned(),
                    "POLAR_MISSING".to_owned()
                ],
                &env,
                &log
            )
            .unwrap(),
            EXIT_OK
        );

        let text = log.memory_contents().unwrap();
        assert!(text.contains(&format!("polar-tool {VERSION}")));
        assert!(text.contains("POLAR_DEMO=ok"));
        assert!(text.contains("POLAR_MISSING=<unset>"));
    }

    #[test]
    fn unknown_subcommand_returns_invalid_input() {
        let log = LogSink::in_memory();
        let env = EnvOverlay::empty();
        let err = dispatch(&["no-such-cmd".to_owned()], &env, &log).unwrap_err();
        assert_eq!(err.exit_code(), 1);
    }
}
