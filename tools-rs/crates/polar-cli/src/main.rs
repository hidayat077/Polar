//! Polar command-line tooling (`polar-tool`).
//!
//! Phase 1 bring-up CLI covering `.nup`, `nup-meta`, `nacp`, `cnmt`, `nsp`,
//! `romfs-image`, `pack-dump`, `nso`, `game`, `settings`, `profile-guess`,
//! `issue-digest`, and Phase 0 diagnostics (`check-env`, `smoke-echo`).

#![deny(clippy::unwrap_used, clippy::expect_used, unsafe_op_in_unsafe_fn)]

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use polar_containers::{oodle_bridge, ue_ondevice, uepak};
use polar_core::{
    cnmt, game, issue_digest, nacp, nso, nso_syms, nsp, nup, nup_meta, pack_dump, profile_guess,
    romfs, romfs_image, settings, CancelToken, EnvOverlay, LogSink, PolarError, Result, EXIT_ERR,
    EXIT_INTERRUPTED, EXIT_OK,
};
use polar_shader_split::{
    nro_collect,
    pipeline::{run_split, SplitArgs},
};

mod pack_callbacks;
mod spv_cmd;
mod xlate_diff;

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
        "nacp" => cmd_nacp(&args[1..], log),
        "cnmt" => cmd_cnmt(&args[1..], log),
        "nsp" => cmd_nsp(&args[1..], log),
        "nup" => cmd_nup(&args[1..], env, log),
        "nup-meta" => cmd_nup_meta(&args[1..], env, log),
        "romfs-image" => cmd_romfs_image(&args[1..], env, log),
        "pack-dump" => cmd_pack_dump(&args[1..], env, log),
        "nso" => cmd_nso(&args[1..], env, log),
        "game" => cmd_game(&args[1..], env, log),
        "settings" => cmd_settings(&args[1..], env, log),
        "profile-guess" => cmd_profile_guess(&args[1..], env, log),
        "issue-digest" => cmd_issue_digest(&args[1..], log),
        "uepak" => cmd_uepak(&args[1..], env, log),
        "shader-split" => cmd_shader_split(&args[1..], env, log),
        "nro-collect" => cmd_nro_collect(&args[1..], env, log),
        "spv-pass" => spv_cmd::cmd_spv_pass(&args[1..], log),
        "vk-build" => cmd_vk_build(&args[1..], env, log),
        "shader-layer" => cmd_shader_layer(&args[1..], env, log),
        "shader-sample" => cmd_shader_sample(&args[1..], env, log),
        "shader-seed" => cmd_shader_seed(&args[1..], env, log),
        "library-caps" => cmd_library_caps(&args[1..], log),
        "test-ondevice-shaders" => cmd_test_ondevice_shaders(&args[1..], env, log),
        "xlate-tree" => cmd_xlate_tree(&args[1..], log),
        "xlate-diff" => xlate_diff::cmd_xlate_diff(&args[1..], env, log),
        "dmsh-chain" => cmd_dmsh_chain(&args[1..], env, log),
        "pack-android" => cmd_pack_android(&args[1..], env, log),
        "patch-nso" => cmd_patch_nso(&args[1..], env, log),
        "game-patches" => cmd_game_patches(&args[1..], env, log),
        "nvn-slots-got" => cmd_nvn_slots_got(&args[1..], log),
        "arm32-asm" => cmd_arm32_asm(&args[1..], log),
        "arm32-thumb" => cmd_arm32_thumb(&args[1..], env, log),
        "engine-scan" => cmd_engine_scan(&args[1..], env, log),
        "scene-res" => cmd_scene_res(&args[1..], env, log),
        "loader-census" => cmd_loader_census(&args[1..], env, log),
        "nso-code" => cmd_nso_code(&args[1..], env, log),
        "nso-match" => cmd_nso_match(&args[1..], env, log),
        "exefs-patch" => cmd_exefs_patch(&args[1..], log),
        other => Err(PolarError::InvalidInput(format!(
            "unknown subcommand '{other}' (run `polar-tool help`)"
        ))),
    }
}

fn print_help(log: &LogSink) -> Result<()> {
    log.emit_line(&format!(
        "polar-tool {VERSION} (Phase 0-3 bring-up & shader CLI)"
    ))?;
    log.emit_line("Usage:")?;
    log.emit_line("  polar-tool --version | help")?;
    log.emit_line("  polar-tool nacp [--version | --publisher | --languages] <control.nacp>")?;
    log.emit_line("  polar-tool cnmt <file.cnmt>...")?;
    log.emit_line("  polar-tool nsp <file.nsp>...")?;
    log.emit_line(
        "  polar-tool nup <file.nup> [packages | ls [<name>] | cat <name> | verify [<name>]]",
    )?;
    log.emit_line("  polar-tool nup-meta <file.nup> (--show | [--package SEL] [--icon IMG] [--title T] [--version V] [--publisher P])")?;
    log.emit_line("  polar-tool romfs-image (--identity <IMG> [TITLE [VERSION [BUILD]]] | [--reuse] <SRC> <IMG>)")?;
    log.emit_line(
        "  polar-tool pack-dump <dump_or_nup> [--scan-only | --version N --work-dir DIR]",
    )?;
    log.emit_line("  polar-tool nso <module> <out.bin>")?;
    log.emit_line("  polar-tool game (list | header <id> <out.h> | seed <id> <out.h> | bundle <out_dir> <id>... | dir <id> | <id> <key> [<default>])")?;
    log.emit_line("  polar-tool settings <game_id> <patched_dir> <control.nacp> <out.json>")?;
    log.emit_line("  polar-tool profile-guess <exefs_dir> <romfs_or_manifest>")?;
    log.emit_line("  polar-tool issue-digest --split-body <file> --out <dir>")?;
    log.emit_line(
        "  polar-tool uepak (list <pak> <main> <out.tsv> | job <romfs> <main> <work_dir> | finish <work_dir> <out_dir> | decode <romfs> <main> <out_dir>)",
    )?;
    log.emit_line(
        "  polar-tool shader-split <romfs> <main> <pkg_dir> <map.tsv> <facts.tsv> [<pairs.tsv> [<pso_pairs.tsv> [<dlc>]]]",
    )?;
    log.emit_line("  polar-tool nro-collect <romfs> <out_dir> [<nrr_name>] [--exefs <exefs_dir>]")?;
    log.emit_line("  polar-tool spv-pass <in.spv> <out.spv> [--meta <meta.json>] <pass>...")?;
    log.emit_line("  polar-tool vk-build (--target vulkan <pkg> <cache> [key...] | --check <lib> | --version | --digest | --abi | --header | --publish-delta <dir> [old...])")?;
    log.emit_line("  polar-tool shader-layer --game <id> --root <dir> [--work <dir>] [--build] [--batch N] [--kept <dir>] [--verify] [--verify-batch N] [--max-bytes N]")?;
    log.emit_line("  polar-tool shader-sample --game <id> --pack <dir> --old <ver> --abi <hex> --inputs <hex> --work <dir> --romfs <spec> [--main <spec>] [--n N] [--first F] [--seed S] [--jobs J]")?;
    log.emit_line("  polar-tool shader-seed --game <id> --root <dir> --first <tsv> --romfs <spec> [--main <spec>] [--limit N] [--dry-run] [--jobs J]")?;
    log.emit_line("  polar-tool library-caps <library_dir_v-chain>")?;
    log.emit_line("  polar-tool test-ondevice-shaders [--mode audit|aot-check|smoke|full] --game <id> [<path>] [--split --dump <nup>]")?;
    log.emit_line("  polar-tool xlate-tree [--check-lib <libdmsh_xlate.so>]")?;
    log.emit_line("  polar-tool xlate-diff <jobs.json> [--oracle <path> | --oracle-dir <dir>] [--candidate rust|oracle|<path> | --candidate-dir <dir>] [--out <dir>] [--strict-tier3] [--no-val]")?;
    log.emit_line("  polar-tool dmsh-chain [--inputs | --header]")?;
    log.emit_line("  polar-tool pack-android <game folder | .nup file> [--version N] [--program N] [--out DIR] [-j N] [--shader-cache DIR] [--shader-pkg DIR] [--shader-python PY] [-J N] [--no-shaders | --optional-shaders] [--code-only | --keep-code] [--made-by TEXT] [--in-process] [--exefs-patches DIR]")?;
    log.emit_line(
        "  polar-tool patch-nso <NSO file> <output dir> <module name> [--target apple|android] [--game <ID>] [--games-dir <DIR>] [--no-default-hooks]",
    )?;
    log.emit_line("  polar-tool game-patches [--dump | --docs | --docs-json] [--game <ID>] [--games-dir <DIR>]")?;
    log.emit_line("  polar-tool loader-census <NSO or image> [--sites name,...]")?;
    log.emit_line("  polar-tool nso-code <NSO or image> [text_end]")?;
    log.emit_line("  polar-tool nso-match <NSO> <offset> <old> <new> <name>")?;
    log.emit_line("  polar-tool exefs-patch --dirs <spec> --bid <hex>")?;
    log.emit_line("  polar-tool check-env <KEY> [KEY...]")?;
    log.emit_line("  polar-tool smoke-echo --out <DIR> [--env-key <KEY>] [--stage <TEXT>] [--steps <N>] [--red <MSG>] [--exit <CODE>]")?;
    Ok(())
}

// ---- Phase 1 subcommands ----

fn cmd_nacp(args: &[String], log: &LogSink) -> Result<i32> {
    let (mode, path) = match args {
        [flag, p] if matches!(flag.as_str(), "--version" | "--publisher" | "--languages") => {
            (flag.as_str(), p.as_str())
        }
        [p] => ("--name", p.as_str()),
        _ => {
            return Err(PolarError::InvalidInput(
                "usage: polar-tool nacp [--version | --publisher | --languages] <control.nacp>"
                    .to_owned(),
            ));
        }
    };
    let out = match mode {
        "--version" => nacp::version(path),
        "--publisher" => nacp::publisher(path),
        "--languages" => nacp::languages(path).join(" "),
        _ => nacp::name(path),
    };
    log.emit_line(&out)?;
    Ok(if out.is_empty() { EXIT_ERR } else { EXIT_OK })
}

fn cmd_cnmt(args: &[String], log: &LogSink) -> Result<i32> {
    if args.is_empty() {
        return Ok(EXIT_ERR);
    }
    let mut bad = false;
    for p in args {
        match cnmt::read(p) {
            Ok(rec) => {
                log.emit_line(&format!("{p}: {rec}"))?;
                for ent in &rec.contents {
                    let cname = cnmt::content_type_name(ent.content_type)
                        .map(str::to_owned)
                        .unwrap_or_else(|| ent.content_type.to_string());
                    log.emit_line(&format!(
                        "  {cname} IdOffset {} {} bytes",
                        ent.id_offset,
                        cnmt::format_commas(ent.size)
                    ))?;
                }
            }
            Err(e) => {
                log.emit_red(&e.to_string())?;
                bad = true;
            }
        }
    }
    Ok(if bad { EXIT_ERR } else { EXIT_OK })
}

fn cmd_nsp(args: &[String], log: &LogSink) -> Result<i32> {
    if args.is_empty() {
        return Err(PolarError::InvalidInput(
            "usage: polar-tool nsp <file.nsp>...".to_owned(),
        ));
    }
    let mut bad = false;
    for p in args {
        match nsp::Nsp::open(p, true) {
            Ok(parsed) => {
                for pk in &parsed.packages {
                    log.emit_line(&format!("{p}: {pk}"))?;
                }
            }
            Err(e) => {
                log.emit_red(&format!("{p}: {e}"))?;
                bad = true;
            }
        }
    }
    Ok(if bad { EXIT_ERR } else { EXIT_OK })
}

fn cmd_nup(args: &[String], env: &EnvOverlay, log: &LogSink) -> Result<i32> {
    let Some(path) = args.first() else {
        return Err(PolarError::InvalidInput(
            "usage: polar-tool nup <file.nup> [packages | ls [<name>] | cat <name> | verify [<name>]]".to_owned(),
        ));
    };
    let n = nup::Nup::open_with_env(path, env)?;
    let cmd = args.get(1).map(String::as_str).unwrap_or("packages");
    match cmd {
        "packages" => {
            for line in n.format_packages() {
                log.emit_line(&line)?;
            }
            Ok(EXIT_OK)
        }
        "ls" => {
            let rest = args.get(2).map(String::as_str).unwrap_or("");
            let node = n.node(rest)?;
            for (name, child) in n.children(node)? {
                if n.is_dir(child) {
                    log.emit_line(&format!("{name}/"))?;
                } else {
                    log.emit_line(&format!("{name}\t{}", n.file_size(child)?))?;
                }
            }
            Ok(EXIT_OK)
        }
        "cat" => {
            let Some(rest) = args.get(2) else {
                return Err(PolarError::InvalidInput(
                    "nup cat requires a file path".to_owned(),
                ));
            };
            let node = n.node(rest)?;
            let stdout = io::stdout();
            let mut handle = stdout.lock();
            n.stream_node(node, |chunk| {
                handle
                    .write_all(chunk)
                    .map_err(|e| PolarError::io("writing nup cat to stdout", e))
            })?;
            handle
                .flush()
                .map_err(|e| PolarError::io("flushing stdout", e))?;
            Ok(EXIT_OK)
        }
        "verify" => {
            let rest = args.get(2).map(String::as_str).unwrap_or("");
            let top = n.node(rest)?;
            let nodes = n.collect_verify_nodes(top)?;
            let mut bad = 0usize;
            for k in &nodes {
                let label = match k {
                    nup::Node::Entry(idx) => n
                        .name_bytes(*idx)
                        .map(|b| String::from_utf8_lossy(b).into_owned())
                        .unwrap_or_else(|_| "?".to_owned()),
                    _ => "?".to_owned(),
                };
                let ok = match n.verify_node(*k) {
                    Ok(v) => v,
                    Err(e) => {
                        log.emit_red(&format!("{label}: {e}"))?;
                        false
                    }
                };
                if !ok {
                    bad += 1;
                    log.emit_red(&format!("{label}: content does not match its SHA-256"))?;
                }
            }
            log.emit_line(&format!("{} files, {bad} bad", nodes.len()))?;
            Ok(if bad > 0 { EXIT_ERR } else { EXIT_OK })
        }
        other => Err(PolarError::InvalidInput(format!("unknown command {other}"))),
    }
}

fn cmd_nup_meta(args: &[String], env: &EnvOverlay, log: &LogSink) -> Result<i32> {
    let Some(path) = args.first() else {
        return Err(PolarError::InvalidInput(
            "usage: polar-tool nup-meta <file.nup> --show | [--package ...] [--icon ...] [--title ...] [--version ...] [--publisher ...]".to_owned(),
        ));
    };
    let mut show_mode = false;
    let mut package: Option<String> = None;
    let mut icon_path: Option<PathBuf> = None;
    let mut title: Option<String> = None;
    let mut version: Option<String> = None;
    let mut publisher: Option<String> = None;

    let mut i = 1usize;
    while i < args.len() {
        match args[i].as_str() {
            "--show" => show_mode = true,
            "--package" => {
                i += 1;
                package = args.get(i).cloned();
            }
            "--icon" => {
                i += 1;
                icon_path = args.get(i).map(PathBuf::from);
            }
            "--title" => {
                i += 1;
                title = args.get(i).cloned();
            }
            "--version" => {
                i += 1;
                version = args.get(i).cloned();
            }
            "--publisher" => {
                i += 1;
                publisher = args.get(i).cloned();
            }
            other => {
                return Err(PolarError::InvalidInput(format!(
                    "nup-meta: unknown argument {other:?}"
                )));
            }
        }
        i += 1;
    }

    if show_mode {
        for line in nup_meta::show(path, env)? {
            log.emit_line(&line)?;
        }
        return Ok(EXIT_OK);
    }

    let icon_bytes = match icon_path {
        Some(p) => {
            Some(fs::read(&p).map_err(|e| PolarError::io(format!("reading {}", p.display()), e))?)
        }
        None => None,
    };
    let (_, msg) = nup_meta::set_meta(
        path,
        &nup_meta::MetaUpdate {
            package: package.as_deref(),
            icon: icon_bytes.as_deref(),
            title: title.as_deref(),
            version: version.as_deref(),
            publisher: publisher.as_deref(),
        },
    )?;
    log.emit_line(&msg)?;
    Ok(EXIT_OK)
}

fn cmd_romfs_image(args: &[String], env: &EnvOverlay, log: &LogSink) -> Result<i32> {
    if args.first().map(String::as_str) == Some("--identity") {
        let Some(img) = args.get(1) else {
            return Err(PolarError::InvalidInput(
                "usage: polar-tool romfs-image --identity <IMG> [TITLE [VERSION [BUILD]]]"
                    .to_owned(),
            ));
        };
        let title = args.get(2).map(String::as_str).unwrap_or("");
        let version = args.get(3).map(String::as_str).unwrap_or("");
        let build = args.get(4).map(String::as_str).unwrap_or("");
        log.emit_line(&romfs_image::identity(img, title, version, build)?)?;
        return Ok(EXIT_OK);
    }
    let mut reuse = false;
    let mut pos = Vec::new();
    for a in args {
        if a == "--reuse" {
            reuse = true;
        } else {
            pos.push(a.as_str());
        }
    }
    if pos.len() != 2 {
        return Err(PolarError::InvalidInput(
            "usage: polar-tool romfs-image [--reuse] <source> <image>".to_owned(),
        ));
    }
    let n = romfs_image::pack(pos[0], pos[1], reuse, env)?;
    let size = fs::metadata(pos[1])
        .map_err(|e| PolarError::io(format!("stating {}", pos[1]), e))?
        .len();
    log.emit_line(&format!("{}: {n} entries, {size} bytes", pos[1]))?;
    Ok(EXIT_OK)
}

fn cmd_pack_dump(args: &[String], env: &EnvOverlay, log: &LogSink) -> Result<i32> {
    let Some(dump_str) = args.first() else {
        return Err(PolarError::InvalidInput(
            "usage: polar-tool pack-dump <dump_or_nup> [--scan-only | --version N --work-dir DIR]"
                .to_owned(),
        ));
    };
    let mut scan_only = false;
    let mut version_opt: Option<u32> = None;
    let mut work_dir_opt: Option<PathBuf> = None;
    let mut i = 1usize;
    while i < args.len() {
        match args[i].as_str() {
            "--scan-only" => scan_only = true,
            "--version" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| {
                    PolarError::InvalidInput("pack-dump: missing value for --version".to_owned())
                })?;
                version_opt = Some(raw.parse::<u32>().map_err(|_| {
                    PolarError::InvalidInput(format!("pack-dump: invalid --version {raw:?}"))
                })?);
            }
            "--work-dir" => {
                i += 1;
                work_dir_opt = args.get(i).map(PathBuf::from);
            }
            other => {
                return Err(PolarError::InvalidInput(format!(
                    "pack-dump: unknown argument {other:?}"
                )));
            }
        }
        i += 1;
    }

    let dump = fs::canonicalize(dump_str).unwrap_or_else(|_| PathBuf::from(dump_str));
    let scanned = pack_dump::scan(&dump, env)?;
    if scan_only {
        log.emit_line(&format!("title_id\t{:016X}", scanned.title_id))?;
        for (v, path) in &scanned.versions {
            log.emit_line(&format!("update\t{v}\t{path}"))?;
        }
        for (tid, path) in &scanned.dlc {
            log.emit_line(&format!("dlc\t{tid:016X}\t{path}"))?;
        }
        return Ok(EXIT_OK);
    }

    let ver =
        version_opt.unwrap_or_else(|| scanned.versions.keys().next_back().copied().unwrap_or(0));
    if ver != 0 && !scanned.versions.contains_key(&ver) {
        let have: Vec<String> = scanned.versions.keys().map(u32::to_string).collect();
        return Err(PolarError::InvalidInput(format!(
            "no updates/{ver} (have: {})",
            if have.is_empty() {
                "none".to_owned()
            } else {
                have.join(", ")
            }
        )));
    }
    let src = pack_dump::version_dir(&dump, &scanned.versions, ver, env)?;
    let default_work = if nup::is_nup(&dump, env) {
        dump.parent()
            .unwrap_or_else(|| Path::new("."))
            .join(format!("{:016X}_build", scanned.title_id))
    } else {
        dump.join(format!("{:016X}_build", scanned.title_id))
    };
    let work = work_dir_opt.unwrap_or(default_work);
    let out = work.join("extract").join(format!("v{ver}"));
    log.emit_line(&format!("{:016X} version {ver}: {src}", scanned.title_id))?;
    pack_dump::pack_version(&src, scanned.title_id, &out, env)?;
    log.emit_line(&format!("done: {}", out.display()))?;
    Ok(EXIT_OK)
}

fn cmd_nso(args: &[String], env: &EnvOverlay, log: &LogSink) -> Result<i32> {
    if args.len() != 2 {
        return Err(PolarError::InvalidInput(
            "usage: polar-tool nso <module> <out.bin>".to_owned(),
        ));
    }
    let m = nso::read_file(&args[0], env)?;
    let mut f = fs::File::create(&args[1])
        .map_err(|e| PolarError::io(format!("creating {}", args[1]), e))?;
    f.write_all(&m.image)
        .map_err(|e| PolarError::io(format!("writing {}", args[1]), e))?;
    f.set_len((m.image.len() + m.bss) as u64)
        .map_err(|e| PolarError::io(format!("setting bss tail on {}", args[1]), e))?;
    let seg_hex: Vec<String> = m
        .segments
        .iter()
        .flat_map(|&(o, s)| [format!("'{o:#x}'"), format!("'{s:#x}'")])
        .collect();
    log.emit_line(&format!(
        "[{}] {:#x} moduleid {}",
        seg_hex.join(", "),
        m.bss,
        m.build_id_hex32()
    ))?;
    Ok(EXIT_OK)
}

fn cmd_game(args: &[String], env: &EnvOverlay, log: &LogSink) -> Result<i32> {
    let repo_games = game::default_games_dir();
    match args {
        [cmd] if cmd == "list" => {
            for g in game::all_games(env, &repo_games)? {
                log.emit_line(&format!(
                    "{}\t{:016X}\t{}",
                    g.id,
                    g.title_id()?,
                    g.get_or("name", "")
                ))?;
            }
            Ok(EXIT_OK)
        }
        [cmd, id, out] if cmd == "header" => {
            let g = game::load(Some(id), env, &repo_games)?;
            let text = game::header(&g, &repo_games)?;
            game::write_if_changed(out, &text)?;
            Ok(EXIT_OK)
        }
        [cmd, id, out] if cmd == "seed" => {
            let g = game::load(Some(id), env, &repo_games)?;
            let text = game::seed_header(&g)?;
            game::write_if_changed(out, &text)?;
            Ok(EXIT_OK)
        }
        [cmd, out_dir, rest @ ..] if cmd == "bundle" && !rest.is_empty() => {
            let mut games = Vec::with_capacity(rest.len());
            for id in rest {
                games.push(game::load(Some(id), env, &repo_games)?);
            }
            game::bundle(&games, out_dir, &repo_games)?;
            Ok(EXIT_OK)
        }
        [cmd, id] if cmd == "dir" => {
            let g = game::load(Some(id), env, &repo_games)?;
            log.emit_line(&g.dir.display().to_string())?;
            Ok(EXIT_OK)
        }
        [id, key] => {
            let g = game::load(Some(id), env, &repo_games)?;
            log.emit_line(&g.get(key)?)?;
            Ok(EXIT_OK)
        }
        [id, key, default] => {
            let g = game::load(Some(id), env, &repo_games)?;
            log.emit_line(&g.get_or(key, default))?;
            Ok(EXIT_OK)
        }
        _ => Err(PolarError::InvalidInput(
            "usage: polar-tool game list | header <id> <out.h> | seed <id> <out.h> | bundle <out_dir> <id>... | dir <id> | <id> <key> [<default>]".to_owned(),
        )),
    }
}

fn cmd_settings(args: &[String], env: &EnvOverlay, log: &LogSink) -> Result<i32> {
    if args.len() != 4 {
        return Err(PolarError::InvalidInput(
            "usage: polar-tool settings <game_id> <patched_dir> <control.nacp> <out.json>"
                .to_owned(),
        ));
    }
    let repo_games = game::default_games_dir();
    let val = settings::build(&args[0], &args[1], &args[2], env, &repo_games)?;
    let mut text = serde_json::to_string_pretty(&val)
        .map_err(|e| PolarError::InvalidInput(format!("serializing settings json: {e}")))?;
    text.push('\n');
    fs::write(&args[3], text).map_err(|e| PolarError::io(format!("writing {}", args[3]), e))?;
    let envs: Vec<&str> = val["settings"]
        .as_array()
        .map(|arr| arr.iter().filter_map(|item| item["env"].as_str()).collect())
        .unwrap_or_default();
    log.emit_line(&envs.join(" "))?;
    Ok(EXIT_OK)
}

fn cmd_profile_guess(args: &[String], env: &EnvOverlay, log: &LogSink) -> Result<i32> {
    if args.len() != 2 {
        return Err(PolarError::InvalidInput(
            "usage: polar-tool profile-guess <exefs_dir> <romfs_or_manifest>".to_owned(),
        ));
    }
    let f = profile_guess::facts_of(&args[0], &args[1], env)?;
    let repo_host = game::default_games_dir().join("../host");
    let hooks = nso_syms::host_hooks(&repo_host, false);
    let guessed = profile_guess::guess(&f, &hooks)?;
    for line in profile_guess::format_summary(&f, &guessed) {
        log.emit_line(&line)?;
    }
    Ok(EXIT_OK)
}

fn cmd_issue_digest(args: &[String], log: &LogSink) -> Result<i32> {
    let mut input: Option<PathBuf> = None;
    let mut out_dir: Option<PathBuf> = None;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--split-body" => {
                i += 1;
                input = args.get(i).map(PathBuf::from);
            }
            "--out" => {
                i += 1;
                out_dir = args.get(i).map(PathBuf::from);
            }
            other => {
                return Err(PolarError::InvalidInput(format!(
                    "issue-digest: unknown argument {other:?}"
                )));
            }
        }
        i += 1;
    }
    let (Some(in_p), Some(out_p)) = (input, out_dir) else {
        return Err(PolarError::InvalidInput(
            "usage: polar-tool issue-digest --split-body <file> --out <dir>".to_owned(),
        ));
    };
    let text = fs::read_to_string(&in_p)
        .map_err(|e| PolarError::io(format!("reading {}", in_p.display()), e))?;
    let mut logs = Vec::new();
    let cleaned = issue_digest::split_body(&text, "issue", &out_p, &mut logs)?;
    log.emit_line(&cleaned)?;
    Ok(EXIT_OK)
}

// ---- Phase 0 diagnostics ----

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

fn cmd_uepak(args: &[String], env: &EnvOverlay, log: &LogSink) -> Result<i32> {
    match args.first().map(String::as_str) {
        Some("list") if args.len() == 4 => {
            let pak_path = &args[1];
            let main_path = &args[2];
            let out_tsv = &args[3];
            let f = romfs::RomFile::open_path(pak_path, env)?;
            let mut ks = uepak::KeyStore::new(vec![main_path.clone()], env.clone());
            let key = ks.key_for_pak(&f)?;
            let p = uepak::Pak::open(f, key)?;
            let mut out = String::from("path\traw\tstored\tmethod\tencrypted\tblocks\n");
            let mut used = std::collections::BTreeSet::new();
            let names = p.file_names();
            for path in &names {
                let e = p.entry(path)?;
                let method_disp = if e.method.is_empty() {
                    "none"
                } else {
                    used.insert(e.method.clone());
                    e.method.as_str()
                };
                let enc_num = u8::from(e.encrypted);
                out.push_str(&format!(
                    "{path}\t{}\t{}\t{method_disp}\t{enc_num}\t{}\n",
                    e.raw,
                    e.size,
                    e.blocks.len()
                ));
            }
            fs::write(out_tsv, out)
                .map_err(|e| PolarError::io(format!("writing {out_tsv}"), e))?;
            let used_vec: Vec<String> = used.into_iter().map(|s| format!("'{s}'")).collect();
            log.emit_line(&format!(
                "pak version {}, mount {}, {} files, compression [{}]",
                p.version,
                p.mount,
                names.len(),
                used_vec.join(", ")
            ))?;
            Ok(EXIT_OK)
        }
        Some("job") if args.len() == 4 => {
            let romfs_path = nup::default_romfs(&args[1], env)?;
            let rfs = romfs::RomFs::open(&romfs_path, env)?;
            let main_path = &args[2];
            let work = Path::new(&args[3]);
            let bridge = oodle_bridge::OodleBridge::new(env.clone());
            let (listing, n) = if bridge.has_any_oodle() {
                let mut dec = |c: &[u8], raw: usize| bridge.decode(c, raw);
                uepak::job(&rfs, main_path, work, env, Some(&mut dec))?
            } else {
                uepak::job::<fn(&[u8], usize) -> Result<Vec<u8>>>(&rfs, main_path, work, env, None)?
            };
            for x in &listing {
                log.emit_line(&format!(
                    "{}: {} shaders, {} compressed",
                    x.name, x.shaders, x.compressed
                ))?;
            }
            log.emit_line(&format!(
                "{n} records in {}",
                work.join("oodle.job").display()
            ))?;
            Ok(EXIT_OK)
        }
        Some("finish") if args.len() == 3 => {
            let names = uepak::finish(Path::new(&args[1]), Path::new(&args[2]))?;
            log.emit_line(&format!("decoded: {}", names.join(", ")))?;
            Ok(EXIT_OK)
        }
        Some("decode") if args.len() == 4 => {
            let romfs_path = nup::default_romfs(&args[1], env)?;
            let rfs = romfs::RomFs::open(&romfs_path, env)?;
            let bridge = oodle_bridge::OodleBridge::new(env.clone());
            let _ = ue_ondevice::decode(&rfs, &args[2], Path::new(&args[3]), &bridge, env, log)?;
            Ok(EXIT_OK)
        }
        _ => Err(PolarError::InvalidInput(
            "usage: polar-tool uepak (list <pak> <main> <out.tsv> | job <romfs> <main> <work_dir> | finish <work_dir> <out_dir> | decode <romfs> <main> <out_dir>)"
                .to_owned(),
        )),
    }
}

fn cmd_shader_split(args: &[String], env: &EnvOverlay, log: &LogSink) -> Result<i32> {
    if args.len() < 5 || args.len() > 8 {
        return Err(PolarError::InvalidInput(
            "usage: polar-tool shader-split <romfs> <main> <pkg_dir> <map.tsv> <facts.tsv> [<pairs.tsv> [<pso_pairs.tsv> [<dlc>]]]"
                .to_owned(),
        ));
    }
    let split_args = SplitArgs {
        romfs_list: args[0].clone(),
        main_list: args[1].clone(),
        pkg_dir: PathBuf::from(&args[2]),
        map_out: PathBuf::from(&args[3]),
        facts_out: PathBuf::from(&args[4]),
        pairs_out: args.get(5).filter(|s| !s.is_empty()).map(PathBuf::from),
        pso_out: args.get(6).filter(|s| !s.is_empty()).map(PathBuf::from),
        dlc_list: args.get(7).filter(|s| !s.is_empty()).cloned(),
    };
    let cancel = CancelToken::new();
    run_split(&split_args, env, log, &cancel)?;
    Ok(EXIT_OK)
}

fn cmd_nro_collect(args: &[String], env: &EnvOverlay, log: &LogSink) -> Result<i32> {
    let mut positional: Vec<&str> = Vec::new();
    let mut exefs: Option<&str> = None;
    let mut i = 0usize;
    while i < args.len() {
        if args[i] == "--exefs" {
            i += 1;
            let Some(val) = args.get(i) else {
                return Err(PolarError::InvalidInput(
                    "nro-collect: --exefs requires a directory argument".to_owned(),
                ));
            };
            exefs = Some(val.as_str());
        } else {
            positional.push(args[i].as_str());
        }
        i += 1;
    }
    if positional.len() < 2 || positional.len() > 3 {
        return Err(PolarError::InvalidInput(
            "usage: polar-tool nro-collect <romfs> <out_dir> [<nrr_name>] [--exefs <exefs_dir>]"
                .to_owned(),
        ));
    }
    let romfs_path = nup::default_romfs(positional[0], env)?;
    let out_dir = Path::new(positional[1]);
    let only_nrr = positional.get(2).copied();
    let cancel = CancelToken::new();
    let _summary =
        nro_collect::collect_nros(&romfs_path, out_dir, only_nrr, exefs, env, log, &cancel)?;
    Ok(EXIT_OK)
}

fn cmd_vk_build(args: &[String], env: &EnvOverlay, log: &LogSink) -> Result<i32> {
    let cancel = CancelToken::new();
    polar_vk_build::run_cli(args, env, log, &cancel)
}

fn cmd_shader_layer(args: &[String], env: &EnvOverlay, log: &LogSink) -> Result<i32> {
    let cancel = CancelToken::new();
    polar_vk_build::layer::run_cli(args, env, log, &cancel)
}

fn cmd_shader_sample(args: &[String], env: &EnvOverlay, log: &LogSink) -> Result<i32> {
    let cancel = CancelToken::new();
    polar_vk_build::sample::run_cli(args, env, log, &cancel)
}

fn cmd_shader_seed(args: &[String], env: &EnvOverlay, log: &LogSink) -> Result<i32> {
    let cancel = CancelToken::new();
    polar_vk_build::seed::run_cli(args, env, log, &cancel)
}

fn cmd_library_caps(args: &[String], log: &LogSink) -> Result<i32> {
    polar_vk_build::caps::run_cli(args, log)
}

fn cmd_test_ondevice_shaders(args: &[String], env: &EnvOverlay, log: &LogSink) -> Result<i32> {
    let cancel = CancelToken::new();
    polar_vk_build::ondevice_audit::run_cli(args, env, log, &cancel)
}

fn cmd_xlate_tree(args: &[String], log: &LogSink) -> Result<i32> {
    let repo = polar_vk_build::chain::default_repo_root();
    match args {
        [] => {
            log.emit_line(&polar_vk_build::xlate_tree::sha(&repo)?)?;
            Ok(EXIT_OK)
        }
        [flag, path] if flag == "--check-lib" => {
            let p = Path::new(path);
            if !p.is_file() {
                return Err(PolarError::InvalidInput(format!("{path}: no such file")));
            }
            let bad = polar_vk_build::xlate_tree::check_lib(&repo, p, None)?;
            if !bad.is_empty() {
                for b in &bad {
                    log.emit_red(&format!("stale translator library: {b}"))?;
                }
                log.emit_red(polar_vk_build::xlate_tree::FIX_MSG)?;
                return Ok(EXIT_ERR);
            }
            log.emit_line(&format!(
                "{path}: tree {}",
                polar_vk_build::xlate_tree::sha(&repo)?
            ))?;
            Ok(EXIT_OK)
        }
        _ => Err(PolarError::InvalidInput(
            "usage: polar-tool xlate-tree [--check-lib <libdmsh_xlate.so>]".to_owned(),
        )),
    }
}

fn cmd_dmsh_chain(args: &[String], env: &EnvOverlay, log: &LogSink) -> Result<i32> {
    let repo = polar_vk_build::chain::default_repo_root();
    let gfx = repo.join("dm/gfx");
    match args {
        [] => {
            log.emit_line(&polar_vk_build::chain::dmsh_chain_version(&gfx, env)?)?;
            Ok(EXIT_OK)
        }
        [flag] if flag == "--inputs" => {
            let g = game::load(None, env, &repo.join("dm/games"))?;
            log.emit_line(&polar_vk_build::chain::game_inputs(&g)?)?;
            Ok(EXIT_OK)
        }
        [flag] if flag == "--header" => {
            let v = polar_vk_build::chain::dmsh_chain_version(&gfx, env)?;
            let hdr = gfx.join("nvn/dmsh_chain.h");
            fs::write(&hdr, polar_vk_build::chain::dmsh_chain_header_text(&v))
                .map_err(|e| PolarError::io(format!("writing {}", hdr.display()), e))?;
            log.emit_line(&v)?;
            Ok(EXIT_OK)
        }
        _ => Err(PolarError::InvalidInput(
            "usage: polar-tool dmsh-chain [--inputs | --header]".to_owned(),
        )),
    }
}

fn cmd_pack_android(args: &[String], env: &EnvOverlay, log: &LogSink) -> Result<i32> {
    let cancel = CancelToken::new();
    let cb = pack_callbacks::FullPackCallbacks;
    polar_nso_rewrite::pack_android::run_cli_with_callbacks(args, &cb, env, log, &cancel)
}

fn cmd_patch_nso(args: &[String], env: &EnvOverlay, log: &LogSink) -> Result<i32> {
    use polar_nso_rewrite::game_patches::GamePatchRegistry;
    use polar_nso_rewrite::patch_nso::hooks::DefaultPatchHooks;
    use polar_nso_rewrite::patch_nso::{rewrite_file, NoopHooks, RewriteConfig, RewriteTarget};
    let mut target = RewriteTarget::Apple;
    let mut use_default_hooks = true;
    let mut game_opt: Option<String> = None;
    let mut games_dir_opt: Option<PathBuf> = None;
    let mut pos: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--target" {
            let Some(val) = args.get(i + 1) else {
                return Err(PolarError::InvalidInput(
                    "--target takes apple or android".to_owned(),
                ));
            };
            target = match val.as_str() {
                "apple" => RewriteTarget::Apple,
                "android" => RewriteTarget::Android,
                _ => {
                    return Err(PolarError::InvalidInput(
                        "--target takes apple or android".to_owned(),
                    ));
                }
            };
            i += 2;
        } else if args[i] == "--game" {
            let Some(val) = args.get(i + 1) else {
                return Err(PolarError::InvalidInput(
                    "--game takes a title ID".to_owned(),
                ));
            };
            game_opt = Some(val.clone());
            i += 2;
        } else if args[i] == "--games-dir" {
            let Some(val) = args.get(i + 1) else {
                return Err(PolarError::InvalidInput(
                    "--games-dir takes a directory path".to_owned(),
                ));
            };
            games_dir_opt = Some(PathBuf::from(val));
            i += 2;
        } else if args[i] == "--no-default-hooks" {
            use_default_hooks = false;
            i += 1;
        } else {
            pos.push(&args[i]);
            i += 1;
        }
    }
    if pos.len() != 3 {
        return Err(PolarError::InvalidInput(
            "usage: polar-tool patch-nso <NSO file> <output dir> <module name> [--target apple|android] [--game <ID>] [--games-dir <DIR>] [--no-default-hooks]"
                .to_owned(),
        ));
    }
    let mut run_env = env.clone();
    if let Some(ref g) = game_opt {
        run_env.set("DM_GAME", g);
    }
    if let Some(ref gd) = games_dir_opt {
        run_env.set("DM_GAMES_DIR", gd.to_string_lossy().as_ref());
    }
    let cfg = RewriteConfig {
        src: PathBuf::from(pos[0]),
        outdir: PathBuf::from(pos[1]),
        name: pos[2].to_owned(),
        target,
    };
    let cancel = CancelToken::new();
    if use_default_hooks {
        let reg = GamePatchRegistry::load_default(&run_env, games_dir_opt.as_deref())?;
        let mut hooks = DefaultPatchHooks::with_registry(reg);
        rewrite_file(&cfg, &mut hooks, &run_env, log, &cancel)?;
    } else {
        let mut hooks = NoopHooks;
        rewrite_file(&cfg, &mut hooks, &run_env, log, &cancel)?;
    }
    Ok(EXIT_OK)
}

fn cmd_game_patches(args: &[String], env: &EnvOverlay, log: &LogSink) -> Result<i32> {
    use polar_nso_rewrite::game_patches::{docs, GamePatchRegistry};
    let mut dump = false;
    let mut docs_md = false;
    let mut docs_json = false;
    let mut game_filter: Option<String> = None;
    let mut games_dir: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--dump" => {
                dump = true;
                i += 1;
            }
            "--docs" => {
                docs_md = true;
                i += 1;
            }
            "--docs-json" => {
                docs_json = true;
                i += 1;
            }
            "--game" => {
                let Some(val) = args.get(i + 1) else {
                    return Err(PolarError::InvalidInput(
                        "--game takes a title ID".to_owned(),
                    ));
                };
                game_filter = Some(val.clone());
                i += 2;
            }
            "--games-dir" => {
                let Some(val) = args.get(i + 1) else {
                    return Err(PolarError::InvalidInput(
                        "--games-dir takes a directory path".to_owned(),
                    ));
                };
                games_dir = Some(PathBuf::from(val));
                i += 2;
            }
            other => {
                return Err(PolarError::InvalidInput(format!(
                    "unknown game-patches option '{other}'"
                )));
            }
        }
    }
    let reg = GamePatchRegistry::load_default(env, games_dir.as_deref())?;
    if docs_md {
        log.emit_line(&docs::render_markdown(&reg))?;
    } else if docs_json {
        let rows = docs::summarize_all(&reg);
        let filtered: Vec<_> = rows
            .into_iter()
            .filter(|r| game_filter.as_deref().is_none_or(|f| f == r.title_id))
            .collect();
        let json = serde_json::to_string_pretty(&filtered)
            .map_err(|e| PolarError::InvalidInput(format!("JSON encode error: {e}")))?;
        log.emit_line(&json)?;
    } else if dump {
        log.emit_line(&reg.dump_json(game_filter.as_deref())?)?;
    } else {
        for tid in reg.all_title_ids() {
            if game_filter.as_deref().is_some_and(|f| f != tid) {
                continue;
            }
            log.emit_line(&tid)?;
        }
    }
    Ok(EXIT_OK)
}

fn cmd_nvn_slots_got(args: &[String], log: &LogSink) -> Result<i32> {
    if args.len() < 4 {
        return Err(PolarError::InvalidInput(
            "usage: polar-tool nvn-slots-got <image> <loader addr> <text end> <out tsv> [names out]"
                .to_owned(),
        ));
    }
    let data = std::fs::read(&args[0]).map_err(|e| PolarError::io(&args[0], e))?;
    let parse_u = |s: &str| -> Result<usize> {
        let s = s.trim();
        if let Some(h) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
            usize::from_str_radix(h, 16)
        } else {
            s.parse::<usize>()
        }
        .map_err(|_| PolarError::InvalidInput(format!("invalid integer {s}")))
    };
    let loader = parse_u(&args[1])?;
    let text_end = parse_u(&args[2])?;
    let report = polar_nso_rewrite::nvn_slots_got::analyze(&data, loader, text_end)?;
    std::fs::write(&args[3], report.format_tsv()).map_err(|e| PolarError::io(&args[3], e))?;
    if let Some(names_out) = args.get(4) {
        std::fs::write(names_out, report.format_names())
            .map_err(|e| PolarError::io(names_out, e))?;
    }
    log.emit_line(&report.summary())?;
    Ok(EXIT_OK)
}

fn cmd_arm32_asm(args: &[String], log: &LogSink) -> Result<i32> {
    if args.is_empty() {
        return Err(PolarError::InvalidInput(
            "usage: polar-tool arm32-asm <line>...".to_owned(),
        ));
    }
    for line in args {
        let w = polar_nso_rewrite::arm32::asm::assemble(line)?;
        log.emit_line(&format!("{w:08x}"))?;
    }
    Ok(EXIT_OK)
}

fn cmd_arm32_thumb(args: &[String], env: &EnvOverlay, log: &LogSink) -> Result<i32> {
    if args.len() != 2 {
        return Err(PolarError::InvalidInput(
            "usage: polar-tool arm32-thumb <NSO> <out records.bin>".to_owned(),
        ));
    }
    let m = polar_core::nso::read_file(&args[0], env)?;
    let seen = polar_nso_rewrite::arm32::thumb::decode(&m.image[..m.text_end()])?;
    let recs = polar_nso_rewrite::arm32::thumb::records(&seen)?;
    std::fs::write(&args[1], &recs).map_err(|e| PolarError::io(&args[1], e))?;
    log.emit_line(&format!("{} thumb insns, {} bytes", seen.len(), recs.len()))?;
    Ok(EXIT_OK)
}

fn cmd_engine_scan(args: &[String], env: &EnvOverlay, log: &LogSink) -> Result<i32> {
    if args.is_empty() {
        return Err(PolarError::InvalidInput(
            "usage: polar-tool engine-scan <NSO>".to_owned(),
        ));
    }
    let m = polar_core::nso::read_file(&args[0], env)?;
    let te = m.text_end();
    let ro = m.segments[1].0;
    let data = m.segments[2].0;
    let data_end = m.image.len() + m.bss;
    let (cvars, _) = polar_nso_rewrite::engine::ue::find_cvars_all(&m.image, te, ro, data);
    let (_, ufr_why) = polar_nso_rewrite::engine::ue::find_fixed_rate(&m.image, te, ro, data);
    let (_, um_why) = polar_nso_rewrite::engine::ue::find_malloc(&m.image, te, ro, data);
    let (_, ur_why) = polar_nso_rewrite::engine::ue::find_region(&m.image, te, ro, data);
    let (_, ring_why) = polar_nso_rewrite::engine::ue::find_ring(&m.image, te, ro, data);
    let (_, ufps_why) = polar_nso_rewrite::engine::unity::find_fps(&m.image, te, ro, data);
    let (_, ub_why) = polar_nso_rewrite::engine::unity::find_bucket_cut(&m.image, te, ro, data);
    let (_, mfps_why) = polar_nso_rewrite::engine::monolith::find_fps(&m.image, te, ro, data);
    let (_, mreg_why) = polar_nso_rewrite::engine::monolith::find_region(&m.image, te);
    let (_, re_why) = polar_nso_rewrite::engine::re_snowdrop::find_re_engine(&m.image, te);
    let (_, sd_why) = polar_nso_rewrite::engine::re_snowdrop::find_snowdrop_pools(&m.image, te);
    let (_, fps_why) = polar_nso_rewrite::fps_target::find_float(&m.image, te, data, data_end);
    let (_, fpsi_why) = polar_nso_rewrite::fps_target::find_int(&m.image, te, ro, data);
    log.emit_line(&format!("ue_cvars: {}", cvars.len()))?;
    log.emit_line(&format!("ue_fixed_rate: {ufr_why}"))?;
    log.emit_line(&format!("ue_malloc: {um_why}"))?;
    log.emit_line(&format!("ue_region: {ur_why}"))?;
    log.emit_line(&format!("ue_ring: {ring_why}"))?;
    log.emit_line(&format!("unity_fps: {ufps_why}"))?;
    log.emit_line(&format!("unity_bucket: {ub_why}"))?;
    log.emit_line(&format!("monolith_fps: {mfps_why}"))?;
    log.emit_line(&format!("monolith_region: {mreg_why}"))?;
    log.emit_line(&format!("re_engine_region: {re_why}"))?;
    log.emit_line(&format!("snowdrop_pools: {sd_why}"))?;
    log.emit_line(&format!("fps_float: {fps_why}"))?;
    log.emit_line(&format!("fps_int: {fpsi_why}"))?;
    Ok(EXIT_OK)
}

fn cmd_scene_res(args: &[String], env: &EnvOverlay, log: &LogSink) -> Result<i32> {
    let mut game_id: Option<String> = None;
    let mut show = false;
    let mut presets_only = false;
    let mut scale: Option<f32> = None;
    let mut mode = polar_nso_rewrite::scene_res::ScaleMode::Fixed;
    let mut name = "custom".to_owned();
    let mut pos: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--game" => {
                game_id = args.get(i + 1).cloned();
                i += 2;
            }
            "--show" => {
                show = true;
                i += 1;
            }
            "--presets" => {
                presets_only = true;
                i += 1;
            }
            "--scale" => {
                let Some(s) = args.get(i + 1) else {
                    return Err(PolarError::InvalidInput(
                        "--scale needs a number".to_owned(),
                    ));
                };
                scale = Some(
                    s.parse::<f32>()
                        .map_err(|_| PolarError::InvalidInput(format!("invalid --scale {s}")))?,
                );
                i += 2;
            }
            "--mode" => {
                let Some(m) = args.get(i + 1) else {
                    return Err(PolarError::InvalidInput(
                        "--mode needs fixed|floor".to_owned(),
                    ));
                };
                mode = polar_nso_rewrite::scene_res::ScaleMode::parse(m)?;
                i += 2;
            }
            "--name" => {
                let Some(n) = args.get(i + 1) else {
                    return Err(PolarError::InvalidInput("--name needs a string".to_owned()));
                };
                name = n.clone();
                i += 2;
            }
            other => {
                pos.push(other.to_owned());
                i += 1;
            }
        }
    }
    let repo_games = polar_core::game::default_games_dir();
    let g = polar_core::game::load(game_id.as_deref(), env, &repo_games)?;
    if presets_only {
        let outs = polar_nso_rewrite::scene_res::outputs(&g)?;
        for p in polar_nso_rewrite::scene_res::res_presets(&g)? {
            let scene = match (p.scale, outs.get(&p.window)) {
                (Some(sc), Some(&(ow, oh, meas))) => format!(
                    "{} {} lines: scale {} of {ow}x{oh} ({}), about {}x{}",
                    p.mode,
                    p.height,
                    polar_nso_rewrite::scene_res::fmt_g(sc),
                    if meas { "measured" } else { "open" },
                    ((ow as f32) * sc).round() as u32,
                    p.height
                ),
                _ => "the game's own palette".to_owned(),
            };
            log.emit_line(&format!(
                "{}\t{}\twindow {}\t{scene}",
                p.id, p.label, p.window
            ))?;
        }
        return Ok(EXIT_OK);
    }
    let Some(romfs_spec) = pos.first() else {
        return Err(PolarError::InvalidInput(
            "no RomFS (or --presets)".to_owned(),
        ));
    };
    if show {
        let root = polar_core::romfs::RomFs::open(romfs_spec, env)?;
        let p = polar_nso_rewrite::scene_res::find(&root, &g)?;
        let scs = p
            .scales()
            .into_iter()
            .map(polar_nso_rewrite::scene_res::fmt_g)
            .collect::<Vec<_>>()
            .join(",");
        log.emit_line(&format!(
            "{}/{}: {} scales {scs} (the profile's); frame dictionary {}, {} bytes, {} decompressed",
            p.path,
            p.member,
            p.words.len(),
            p.head.dict_id,
            p.raw.len(),
            p.sarc.len()
        ))?;
        return Ok(EXIT_OK);
    }
    let Some(out_dir) = pos.get(1) else {
        return Err(PolarError::InvalidInput(
            "no output folder (or --show)".to_owned(),
        ));
    };
    let chosen = if let Some(s) = scale {
        if !(0.05..=1.0).contains(&s) {
            return Err(PolarError::InvalidInput(format!(
                "--scale {s}: outside 0.05..1"
            )));
        }
        Some(vec![polar_nso_rewrite::scene_res::PresetSpec {
            name: name.clone(),
            scale: s,
            mode,
            label: name,
        }])
    } else {
        None
    };
    let made = polar_nso_rewrite::scene_res::make(
        romfs_spec,
        std::path::Path::new(out_dir),
        &g,
        chosen,
        env,
    )?;
    log.emit_line(&format!("done: {} overlays in {out_dir}", made.len()))?;
    Ok(EXIT_OK)
}

fn cmd_loader_census(args: &[String], env: &EnvOverlay, log: &LogSink) -> Result<i32> {
    let mut want: Vec<String> = Vec::new();
    let mut pos: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--sites" {
            let Some(val) = args.get(i + 1) else {
                return Err(PolarError::InvalidInput(
                    "usage: polar-tool loader-census <NSO or image> [--sites name,...]".to_owned(),
                ));
            };
            want = val.split(',').map(ToOwned::to_owned).collect();
            i += 2;
        } else {
            pos.push(&args[i]);
            i += 1;
        }
    }
    if pos.len() != 1 {
        return Err(PolarError::InvalidInput(
            "usage: polar-tool loader-census <NSO or image> [--sites name,...]".to_owned(),
        ));
    }
    let report = polar_nso_rewrite::loader_census::analyze_path(Path::new(pos[0]), env)?;
    for line in report.format_lines(&want) {
        log.emit_line(&line)?;
    }
    Ok(EXIT_OK)
}

fn cmd_nso_code(args: &[String], env: &EnvOverlay, log: &LogSink) -> Result<i32> {
    if args.is_empty() || args.len() > 2 {
        return Err(PolarError::InvalidInput(
            "usage: polar-tool nso-code <NSO or image> [text_end]".to_owned(),
        ));
    }
    let path = &args[0];
    let raw = fs::read(path).map_err(|e| PolarError::io(format!("reading {path}"), e))?;
    let (img, text_end) = if raw.starts_with(b"NSO0") {
        let m = nso::load_with_env(&raw, path, env)?;
        let te = m.text_end();
        (m.image, te)
    } else {
        let Some(te_str) = args.get(1) else {
            return Err(PolarError::InvalidInput(
                "raw image requires text_end argument".to_owned(),
            ));
        };
        let te = if let Some(h) = te_str
            .strip_prefix("0x")
            .or_else(|| te_str.strip_prefix("0X"))
        {
            usize::from_str_radix(h, 16)
        } else {
            te_str.parse::<usize>()
        }
        .map_err(|_| PolarError::InvalidInput(format!("invalid text_end: {te_str}")))?;
        (raw, te)
    };
    let mut md = polar_nso_rewrite::capstone::Arm64Disasm::new(false)?;
    let blocks = polar_nso_rewrite::code::data_blocks(&img, text_end, &mut md)?;
    let total_bytes: usize = blocks.iter().map(|(s, e)| e - s).sum();
    log.emit_line(&format!(
        "{path}: {} data blocks in text, {total_bytes} bytes",
        blocks.len()
    ))?;
    for (s, e) in blocks {
        log.emit_line(&format!("  {s:#x}..{e:#x} ({} bytes)", e - s))?;
    }
    Ok(EXIT_OK)
}

fn cmd_nso_match(args: &[String], env: &EnvOverlay, log: &LogSink) -> Result<i32> {
    if args.len() != 5 {
        return Err(PolarError::InvalidInput(
            "usage: polar-tool nso-match <NSO> <offset> <old> <new> <name>".to_owned(),
        ));
    }
    let m = nso::read_file(&args[0], env)?;
    let off_str = &args[1];
    let off = if let Some(h) = off_str
        .strip_prefix("0x")
        .or_else(|| off_str.strip_prefix("0X"))
    {
        usize::from_str_radix(h, 16)
    } else {
        off_str.parse::<usize>()
    }
    .map_err(|_| PolarError::InvalidInput(format!("invalid offset: {off_str}")))?;
    let mut img = polar_nso_rewrite::match_ir::MatchImage::new(&m.image, m.text_end())
        .map_err(|e| PolarError::InvalidInput(e.to_string()))?;
    let rule = img
        .recipe(off, &args[2], &args[3], &args[4])
        .map_err(|e| PolarError::InvalidInput(e.to_string()))?;
    let json = serde_json::to_string_pretty(&rule)
        .map_err(|e| PolarError::InvalidInput(format!("json encode: {e}")))?;
    log.emit_line(&json)?;
    Ok(EXIT_OK)
}

fn cmd_exefs_patch(args: &[String], log: &LogSink) -> Result<i32> {
    let mut dirs_spec = None;
    let mut bid = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--dirs" => {
                dirs_spec = args.get(i + 1).map(String::as_str);
                i += 2;
            }
            "--bid" => {
                bid = args.get(i + 1).map(String::as_str);
                i += 2;
            }
            _ => {
                return Err(PolarError::InvalidInput(
                    "usage: polar-tool exefs-patch --dirs <spec> --bid <hex>".to_owned(),
                ));
            }
        }
    }
    let (Some(dirs_s), Some(bid_s)) = (dirs_spec, bid) else {
        return Err(PolarError::InvalidInput(
            "usage: polar-tool exefs-patch --dirs <spec> --bid <hex>".to_owned(),
        ));
    };
    let dirs = polar_nso_rewrite::exefs_patch::split_dirs(Some(dirs_s));
    let files = polar_nso_rewrite::exefs_patch::files_for(&dirs, bid_s)?;
    for f in files {
        let disp = polar_nso_rewrite::exefs_patch::display_name(&f.path, &dirs);
        log.emit_line(&format!("{}\t{disp}\t{}", f.fnv64, f.records.len()))?;
    }
    Ok(EXIT_OK)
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
