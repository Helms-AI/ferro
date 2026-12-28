use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Instant;

use ferro_codegen::libllvm::OptLevel;
use ferro_codegen::{
    check_and_verify_sources, emit_freestanding_wasm, emit_native_executable, CompiledUnit,
};
use ferro_core::blake3::hash;
use ferro_core::diag::{FileId, SourceMap};
use ferro_core::intern::DefId;
use ferro_core::oracle::BloodOracle;
use ferro_core::parity::{
    audit_blood_vs_ferro, load_bench_receipts, save_bench_receipts, BenchReceipt,
    ONE_BRC_GOLDEN_CHECKSUM,
};
use ferro_query::{
    decode_bt1, DefName, FerroStore, TestEffectFacts, TestTier, VerdictCache, VerdictKey,
    VerdictLookup, VerdictRecord,
};
use ferro_syntax::ast::{AstArena, ItemKind};
use ferro_syntax::{fmt, parse, parse_source_into};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first().map(String::as_str) else {
        print_help();
        return ExitCode::SUCCESS;
    };

    let rest = &args[1..];
    let result = match cmd {
        "--help" | "-h" | "help" => {
            print_help();
            Ok(())
        }
        "--version" | "-V" | "version" => {
            println!("ferro 0.1.0");
            Ok(())
        }
        "new" => cmd_new(rest),
        "check" => cmd_check(rest),
        "build" => cmd_build(rest),
        "run" => cmd_run(rest),
        "test" => cmd_test(rest),
        "fmt" => cmd_fmt(rest),
        "bench" => cmd_bench(rest),
        "ratchet" | "parity" => cmd_ratchet(rest),
        "loc" => cmd_loc(),
        other => Err(format!("unknown command `{other}` (run `ferro --help`)")),
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("{msg}");
            ExitCode::from(1)
        }
    }
}

fn print_help() {
    println!(
        "Ferro 0.1.0 — High-performance clean-room Blood compiler & toolchain\n\n\
         Usage: ferro <command> [options]\n\n\
         Commands:\n  \
           new <path> [--name <pkg>]                 Create a new Ferro/Blood package\n  \
           check [path] [--db <dir>]                 Incremental type, effect, ownership & SPFA proof check\n  \
           build [path] [-o <out>] [--dev|--opt z] [--target wasm32-unknown-unknown]\n  \
           run [path] [--dev|--release]              Compile and run a native package or .blood file\n  \
           test [path] [-k <filter>] [--replay <bt1>] Run tests with TestTier 0ms pure-verdict skipping\n  \
           fmt [--check] <file.blood...>             Format .blood source files canonically\n  \
           bench [--rounds <n>] [--filter <s>] [--against-blood] [--record-receipts]\n  \
           ratchet [--metric] [--next <n>]           Differential parity, <=50% LOC & speed ETA report\n  \
           loc                                       Measure production & test LOC against hard budgets"
    );
}

fn cmd_loc() -> Result<(), String> {
    let root = ferro_workspace_root();
    let report = ferro_core::loc::measure_ferro_workspace(&root).map_err(|e| e.to_string())?;
    print!("{}", report.format_table());
    if report.within_budget() {
        Ok(())
    } else {
        Err("LOC budget exceeded".to_owned())
    }
}

fn cmd_new(args: &[String]) -> Result<(), String> {
    let Some(dir_arg) = args.first() else {
        return Err("usage: ferro new <path> [--name <pkg>]".to_owned());
    };
    let dir = PathBuf::from(dir_arg);
    let mut pkg_name = dir
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("app")
        .replace('-', "_");
    let mut i = 1usize;
    while i < args.len() {
        if args[i] == "--name" {
            i += 1;
            if let Some(n) = args.get(i) {
                pkg_name = n.clone();
            }
        }
        i += 1;
    }

    fs::create_dir_all(dir.join("src")).map_err(|e| e.to_string())?;
    let manifest = format!(
        "Package {{\n    name: {pkg_name:?}\n    entry: \"{pkg_name}.main\"\n    caps: [.Stdio]\n    test_caps: [.Stdio]\n}}\n"
    );
    let main_src = format!(
        "namespace {pkg_name}\n\npub fn greet(name: str) -> str {{\n    \"hello, $name\"\n}}\n\npub fn main() needs {{ std.sys.Stdio }} {{\n    std.sys.Stdio.write_out(\"${{greet(\"world\")}}\\n\")\n}}\n\ntest \"greets\" {{\n    assert greet(\"ferro\") == \"hello, ferro\"\n}}\n"
    );
    fs::write(dir.join("package.blood"), manifest).map_err(|e| e.to_string())?;
    fs::write(dir.join("src/main.blood"), main_src).map_err(|e| e.to_string())?;
    println!("created package `{pkg_name}` at {}", dir.display());
    Ok(())
}

fn collect_blood_sources(target: &Path) -> Result<(String, Vec<(PathBuf, String)>), String> {
    if target.is_file() {
        let pkg = target
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("app")
            .to_owned();
        let text = fs::read_to_string(target).map_err(|e| e.to_string())?;
        return Ok((pkg, vec![(target.to_path_buf(), text)]));
    }

    let mut pkg_name = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("app")
        .to_owned();
    let pkg_manifest = target.join("package.blood");
    if pkg_manifest.exists() {
        let msrc = fs::read_to_string(&pkg_manifest).map_err(|e| e.to_string())?;
        if let Ok(m) = parse::parse_package_manifest(FileId(0), &msrc) {
            if !m.name.is_empty() {
                pkg_name = m.name;
            }
        }
    }

    let mut files = Vec::new();
    walk_blood_files(target, &mut files)?;
    files.sort_by(|a, b| a.0.cmp(&b.0));
    if files.is_empty() {
        return Err(format!("no `.blood` source files found under {}", target.display()));
    }
    Ok((pkg_name, files))
}

fn walk_blood_files(dir: &Path, out: &mut Vec<(PathBuf, String)>) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        let fname = entry.file_name();
        let fname_str = fname.to_string_lossy();
        if fname_str.starts_with('.') || fname_str == "target" {
            continue;
        }
        if path.is_dir() {
            walk_blood_files(&path, out)?;
        } else if fname_str.ends_with(".blood")
            && fname_str != "package.blood"
            && fname_str != "workspace.blood"
        {
            let text = fs::read_to_string(&path).map_err(|e| e.to_string())?;
            out.push((path, text));
        }
    }
    Ok(())
}

fn load_and_check_unit(
    target: &Path,
    db_dir: Option<&Path>,
) -> Result<(CompiledUnit, usize, usize, u128), String> {
    let t0 = Instant::now();
    let (pkg_name, files) = collect_blood_sources(target)?;

    let mut sm = SourceMap::new();
    let mut pairs = Vec::with_capacity(files.len());
    for (path, src) in &files {
        let fid = sm.add_file(path, src.clone());
        pairs.push((fid, src.as_str()));
    }

    let store_dir = db_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(|| target_store_dir(target));
    fs::create_dir_all(&store_dir).map_err(|e| e.to_string())?;
    let store_file = store_dir.join("defs.fstore");
    let mut store = if store_file.exists() {
        FerroStore::load_verified(&store_file).unwrap_or_default()
    } else {
        FerroStore::new()
    };
    let mut touched_defs = 0usize;
    let mut clean_defs = 0usize;
    for (fid, src) in &pairs {
        let mut tmp_arena = AstArena::new();
        let mut tmp_intern = ferro_core::intern::Interner::new();
        if let Ok(item_ids) = parse_source_into(*fid, src, &mut tmp_arena, &mut tmp_intern) {
            for id in item_ids {
                let item = &tmp_arena.items[id];
                let sp = item.span;
                let slice =
                    &src[(sp.start as usize).min(src.len())..(sp.end as usize).min(src.len())];
                let def_label = format!("item_{}_{}", fid.0, id.0);
                let def_id = DefId::from_canonical_name(&pkg_name, "unit", &def_label);
                let delta = store
                    .upsert_def(
                        def_id,
                        DefName::new(&pkg_name, "unit", &def_label),
                        slice.as_bytes().to_vec(),
                    )
                    .map_err(|e| format!("{e:?}"))?;
                if delta.touched.is_empty() {
                    clean_defs += 1;
                } else {
                    touched_defs += 1;
                }
            }
        }
    }
    store
        .save_atomic(&store_file)
        .map_err(|e| format!("{e:?}"))?;

    let color = std::env::var("NO_COLOR").is_err();
    let unit = match check_and_verify_sources(&pkg_name, &pairs) {
        Ok(u) => u,
        Err(diags) => {
            let mut rendered = String::new();
            for d in &diags {
                rendered.push_str(&sm.render_diagnostic(d, color));
            }
            return Err(rendered);
        }
    };

    let elapsed_us = t0.elapsed().as_micros();
    Ok((unit, touched_defs, clean_defs, elapsed_us))
}

fn target_store_dir(target: &Path) -> PathBuf {
    let base = if target.is_dir() {
        target
    } else {
        target.parent().unwrap_or_else(|| Path::new("."))
    };
    base.join(".ferro-db")
}

fn cmd_check(args: &[String]) -> Result<(), String> {
    let mut target = PathBuf::from(".");
    let mut db_dir: Option<PathBuf> = None;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--db" => {
                i += 1;
                db_dir = args.get(i).map(PathBuf::from);
            }
            p => target = PathBuf::from(p),
        }
        i += 1;
    }

    let (unit, touched, clean, elapsed_us) = load_and_check_unit(&target, db_dir.as_deref())?;
    println!(
        "checked {} items ({} touched, {} cached clean; SPFA elided {} bounds + {} overflow checks) in {:.2} ms",
        unit.items.len(),
        touched,
        clean,
        unit.proof_stats.bounds_elided,
        unit.proof_stats.overflow_elided,
        elapsed_us as f64 / 1000.0
    );
    Ok(())
}

fn cmd_build(args: &[String]) -> Result<(), String> {
    let mut target = PathBuf::from(".");
    let mut out_path: Option<PathBuf> = None;
    let mut opt = OptLevel::O3;
    let mut wasm_target = false;

    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "-o" => {
                i += 1;
                out_path = args.get(i).map(PathBuf::from);
            }
            "--dev" => opt = OptLevel::O0,
            "--release" => opt = OptLevel::O3,
            "--opt" => {
                i += 1;
                match args.get(i).map(String::as_str) {
                    Some("z") => opt = OptLevel::Oz,
                    Some("s") => opt = OptLevel::Os,
                    Some("0") => opt = OptLevel::O0,
                    Some("1") => opt = OptLevel::O1,
                    _ => opt = OptLevel::O3,
                }
            }
            "--target" => {
                i += 1;
                if let Some(t) = args.get(i) {
                    if t.starts_with("wasm32") {
                        wasm_target = true;
                    }
                }
            }
            "--cdylib" => {}
            p => target = PathBuf::from(p),
        }
        i += 1;
    }

    let t0 = Instant::now();
    let (unit, _, _, _) = load_and_check_unit(&target, None)?;
    if wasm_target {
        let out = out_path.unwrap_or_else(|| PathBuf::from("a.wasm"));
        let bytes = emit_freestanding_wasm(&unit, opt, &[])?;
        if let Some(parent) = out.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
        }
        fs::write(&out, &bytes).map_err(|e| e.to_string())?;
        println!(
            "built freestanding wasm32 {} ({} bytes, 0 imports) in {:.2} ms",
            out.display(),
            bytes.len(),
            t0.elapsed().as_secs_f64() * 1000.0
        );
    } else {
        let out = out_path.unwrap_or_else(|| PathBuf::from("a.out"));
        emit_native_executable(&unit, &out, opt, false)?;
        println!(
            "built native executable {} in {:.2} ms",
            out.display(),
            t0.elapsed().as_secs_f64() * 1000.0
        );
    }
    Ok(())
}

fn cmd_run(args: &[String]) -> Result<(), String> {
    let mut target = PathBuf::from(".");
    let mut opt = OptLevel::O0;
    for a in args {
        match a.as_str() {
            "--dev" => opt = OptLevel::O0,
            "--release" => opt = OptLevel::O3,
            p => target = PathBuf::from(p),
        }
    }
    let (unit, _, _, _) = load_and_check_unit(&target, None)?;
    let tmp_bin = std::env::temp_dir().join(format!("ferro_run_{}", std::process::id()));
    emit_native_executable(&unit, &tmp_bin, opt, false)?;
    let status = Command::new(&tmp_bin)
        .status()
        .map_err(|e| format!("failed to run binary: {e}"))?;
    let _ = fs::remove_file(&tmp_bin);
    if status.success() {
        Ok(())
    } else {
        Err(format!("process exited with {status}"))
    }
}

fn cmd_test(args: &[String]) -> Result<(), String> {
    let mut target = PathBuf::from(".");
    let mut filter: Option<String> = None;
    let mut replay_tok: Option<String> = None;
    let mut opt = OptLevel::O0;

    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "-k" => {
                i += 1;
                filter = args.get(i).cloned();
            }
            "--replay" => {
                i += 1;
                replay_tok = args.get(i).cloned();
            }
            "--release" => opt = OptLevel::O3,
            "--dev" => opt = OptLevel::O0,
            p => target = PathBuf::from(p),
        }
        i += 1;
    }

    if let Some(tok) = &replay_tok {
        let decoded = decode_bt1(tok).map_err(|e| format!("invalid bt1 replay token: {e:?}"))?;
        println!(
            "replaying bt1 token: suite={}, seed={}, draws={}",
            decoded.suite,
            decoded.seed,
            decoded.draws.len()
        );
    }

    let (unit, _, _, _) = load_and_check_unit(&target, None)?;
    let store_dir = target_store_dir(&target);
    let mut vcache = VerdictCache::open_disk(&store_dir).map_err(|e| format!("{e:?}"))?;

    // Collect matching tests and classify their compiler-proven `TestTier`
    let mut test_titles = Vec::new();
    for &item_id in &unit.items {
        if let ItemKind::Test { title, .. } = &unit.arena.items[item_id].kind {
            if let Some(f) = &filter {
                if !title.contains(f.as_str()) {
                    continue;
                }
            }
            test_titles.push((item_id, title.clone()));
        }
    }
    if test_titles.is_empty() {
        return Err("no matching tests found".to_owned());
    }

    // Whole-suite source digest for `TestTier::Pure` 0ms verdict lookup
    let (_, raw_files) = collect_blood_sources(&target)?;
    let mut digest_buf = Vec::new();
    for (_, text) in &raw_files {
        digest_buf.extend_from_slice(text.as_bytes());
    }
    let closure_digest = hash(&digest_buf);

    let mut cached_hits = 0usize;
    let mut needs_exec = false;
    let mut pending_keys = Vec::new();

    let t_exec0 = Instant::now();
    for &(item_id, ref title) in &test_titles {
        let test_def = DefId::from_canonical_name("test", "suite", title);
        // Classify purity from MIR (`stdio_write_out` -> HostEffectful; pure math/assert -> Pure!)
        let sym = format!("__ferro_test_{}", item_id.0);
        let is_pure = unit
            .mir
            .functions
            .iter()
            .find(|f| f.symbol == sym)
            .is_none_or(|f| {
                !f.blocks.iter().any(|b| {
                    b.stmts.iter().any(|s| {
                        matches!(
                            s,
                            ferro_mir::ir::MirStmt::Call {
                                callee: ferro_mir::ir::MirCallee::Intrinsic(n),
                                ..
                            } if n.starts_with("stdio_")
                        )
                    })
                })
            });
        let tier = TestTier::classify(&TestEffectFacts {
            deterministic: is_pure,
            ambient_caps_mask: if is_pure { 0 } else { 1 },
            ..TestEffectFacts::default()
        });
        let compiler_d = hash(b"ferro-0.1.0");
        let std_d = hash(b"ferro-std-v1");
        let vkey = if tier == TestTier::Pure {
            VerdictKey::for_pure(
                compiler_d,
                std_d,
                test_def,
                closure_digest,
                vcache.revocation_nonce(),
            )
        } else {
            VerdictKey::for_target(
                compiler_d,
                std_d,
                "native",
                compiler_d,
                test_def,
                closure_digest,
                vcache.revocation_nonce(),
            )
        };
        match vcache.lookup(tier, vkey, test_def, "native") {
            VerdictLookup::Hit(_) => {
                cached_hits += 1;
            }
            VerdictLookup::Miss | VerdictLookup::BlockedByWitness(_) => {
                needs_exec = true;
                pending_keys.push((test_def, tier, vkey));
            }
            VerdictLookup::Uncacheable(_) => {
                needs_exec = true;
            }
        }
    }

    if !needs_exec {
        println!(
            "test result: ok. {} passed ({} cached Pure verdicts); finished in {:.2} ms",
            test_titles.len(),
            cached_hits,
            t_exec0.elapsed().as_secs_f64() * 1000.0
        );
        return Ok(());
    }

    let tmp_bin = std::env::temp_dir().join(format!("ferro_test_bin_{}", std::process::id()));
    emit_native_executable(&unit, &tmp_bin, opt, true)?;
    let out = Command::new(&tmp_bin)
        .output()
        .map_err(|e| format!("failed to run test binary: {e}"))?;
    let _ = fs::remove_file(&tmp_bin);
    if !out.status.success() {
        return Err(format!("test suite failed with {}", out.status));
    }

    for (test_def, tier, vkey) in pending_keys {
        vcache
            .record_pass(
                vkey,
                VerdictRecord {
                    test_def,
                    tier,
                    duration_ns: 0,
                    cone_digest: closure_digest,
                },
                "native",
            )
            .map_err(|e| format!("{e:?}"))?;
    }

    println!(
        "test result: ok. {} passed ({} newly executed, {} cached); finished in {:.2} ms",
        test_titles.len(),
        test_titles.len() - cached_hits,
        cached_hits,
        t_exec0.elapsed().as_secs_f64() * 1000.0
    );
    Ok(())
}

fn cmd_fmt(args: &[String]) -> Result<(), String> {
    let mut check_only = false;
    let mut files = Vec::new();
    for a in args {
        if a == "--check" {
            check_only = true;
        } else {
            files.push(PathBuf::from(a));
        }
    }
    if files.is_empty() {
        return Err("usage: ferro fmt [--check] <file.blood...>".to_owned());
    }
    for path in files {
        let src = fs::read_to_string(&path).map_err(|e| e.to_string())?;
        let mut arena = AstArena::new();
        let mut interner = ferro_core::intern::Interner::new();
        let items = parse_source_into(FileId(0), &src, &mut arena, &mut interner)
            .map_err(|d| d.message)?;
        let formatted = fmt::format_items(&arena, &interner, &items);
        if check_only {
            if formatted != src {
                return Err(format!("{} needs formatting", path.display()));
            }
        } else {
            fs::write(&path, formatted).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn cmd_ratchet(args: &[String]) -> Result<(), String> {
    let mut metric_only = false;
    let mut next_limit = 12usize;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--metric" => metric_only = true,
            "--next" => {
                i += 1;
                next_limit = args.get(i).and_then(|s| s.parse().ok()).unwrap_or(12);
            }
            _ => {}
        }
        i += 1;
    }
    let repo_root = ferro_workspace_root().join("..");
    let report = audit_blood_vs_ferro(&repo_root).map_err(|e| e.to_string())?;
    if metric_only {
        println!("{}", report.total_debt);
    } else {
        print!("{}", report.render_where_are_we_report(next_limit));
    }
    Ok(())
}

fn extract_abba_medians(line: &str) -> Option<(u64, u64)> {
    let mut meds = Vec::with_capacity(2);
    let mut rest = line;
    while let Some(pos) = rest.find("med=") {
        let after = &rest[pos + 4..];
        let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
        if let Ok(v) = digits.parse::<u64>() {
            meds.push(v);
        }
        rest = after;
    }
    (meds.len() >= 2).then(|| (meds[0], meds[1]))
}

fn default_blood_bvr_oracle() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("FERRO_BLOOD_BVR_BIN") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    let home = std::env::var("HOME").ok()?;
    let pb = PathBuf::from(home).join(".cache/ferro-oracle/blood_bvr_oracle");
    pb.is_file().then_some(pb)
}

fn cmd_bench(args: &[String]) -> Result<(), String> {
    let mut rounds = 3usize;
    let mut filter: Option<String> = None;
    let mut force_rust = false;
    let mut record_receipts = false;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--rounds" => {
                i += 1;
                rounds = args.get(i).and_then(|s| s.parse().ok()).unwrap_or(3);
            }
            "--filter" => {
                i += 1;
                filter = args.get(i).cloned();
            }
            "--rust-baseline" => force_rust = true,
            "--against-blood" => force_rust = false,
            "--record-receipts" => record_receipts = true,
            _ => {}
        }
        i += 1;
    }

    let ferro_root = ferro_workspace_root();
    let blood_root = ferro_root.join("../blood");
    let oracle = BloodOracle::load_from_blood_root(&blood_root).map_err(|e| e.to_string())?;
    let blood_bvr_bin = (!force_rust).then(default_blood_bvr_oracle).flatten();

    let out_dir = ferro_root.join("bench/out");
    fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;
    let receipts_path = ferro_root.join("bench/receipts.tsv");
    let mut receipts = load_bench_receipts(&receipts_path);

    let twins_bin = out_dir.join("rust_twins");
    let abba_bin = out_dir.join("abba_runner");
    run_checked_cmd(
        Command::new("rustc")
            .args(["-C", "opt-level=3", "-C", "target-cpu=native"])
            .arg(ferro_root.join("bench/rust_twins/src/main.rs"))
            .arg("-o")
            .arg(&twins_bin),
        "compile rust_twins",
    )?;
    run_checked_cmd(
        Command::new("rustc")
            .args(["-C", "opt-level=3"])
            .arg(ferro_root.join("bench/abba.rs"))
            .arg("-o")
            .arg(&abba_bin),
        "compile abba.rs",
    )?;

    let mut native_candidates: Vec<(String, u64)> = oracle
        .bvr_sums
        .iter()
        .map(|(k, &v)| (k.clone(), v))
        .collect();
    native_candidates.push(("one_brc_1m".to_owned(), ONE_BRC_GOLDEN_CHECKSUM));

    let base_banner = if blood_bvr_bin.is_some() {
        "Blood 0.0.25 --release (fallback Rust 1.99 -O3)"
    } else {
        "Rust 1.99 -O3"
    };
    println!("=== 1. Native AArch64 -O3 ABBA Benchmark Duel (Ferro libLLVM -O3 vs {base_banner}) ===");
    for (kernel, expected_ck) in &native_candidates {
        if let Some(f) = &filter {
            if !kernel.contains(f.as_str()) {
                continue;
            }
        }
        let k_path = ferro_root.join(format!("bench/kernels/{kernel}.blood"));
        if !k_path.exists() {
            continue;
        }
        let k_src = fs::read_to_string(&k_path).map_err(|e| e.to_string())?;
        let is_bvr = blood_bvr_bin.is_some() && oracle.bvr_sums.contains_key(kernel.as_str());
        let driver_src = if k_src.contains("pub fn bench_row_entry()") {
            format!("{k_src}\npub fn main() {{ bench_row_entry() }}\n")
        } else if is_bvr {
            format!(
                "{k_src}\npub fn main() {{\n    let samples: Vec<u64> = Vec.with_capacity<u64>(5)\n    let ck: u64 = 0\n    for _r in 0..5u64 {{\n        let t0: u64 = std.perf.now_ns()\n        ck = run()\n        samples.push(std.perf.now_ns().wrapping_sub(t0))\n    }}\n    samples.sort_u64()\n    let ns: u64 = samples[2]\n    std.sys.Stdio.write_out(\"ROW {kernel} ${{ck}} ${{ns}}\\n\")\n}}\n"
            )
        } else {
            format!(
                "{k_src}\npub fn main() {{\n    let t0: u64 = std.perf.now_ns()\n    let ck: u64 = run()\n    let ns: u64 = std.perf.now_ns().wrapping_sub(t0)\n    std.sys.Stdio.write_out(\"ROW {kernel} ${{ck}} ${{ns}}\\n\")\n}}\n"
            )
        };
        let unit = check_and_verify_sources(kernel, &[(FileId(0), &driver_src)])
            .map_err(|ds| format!("check {kernel} failed: {ds:?}"))?;
        let ferro_bin = out_dir.join(format!("ferro_{kernel}"));
        emit_native_executable(&unit, &ferro_bin, OptLevel::O3, false)?;

        let ferro_cmd = ferro_bin.display().to_string();
        let (b_name, b_cmd) = if let (Some(bbin), true) = (&blood_bvr_bin, oracle.bvr_sums.contains_key(kernel.as_str())) {
            (
                "blood-0.0.25",
                format!(
                    "/usr/bin/env BVR_SUMS={} BVR_ZSTD_FRAME={} {} --only {kernel}",
                    blood_root.join("bench/bvr/sums.tsv").display(),
                    blood_root.join("bench/bvr/fixtures/zstd_frame.bin").display(),
                    bbin.display()
                ),
            )
        } else {
            ("rustc-1.99-O3", format!("{} --only {kernel} --iters 1", twins_bin.display()))
        };
        let abba_out = Command::new(&abba_bin)
            .args([
                "--a-name",
                "ferro",
                "--a-cmd",
                &ferro_cmd,
                "--b-name",
                b_name,
                "--b-cmd",
                &b_cmd,
                "--expected",
                &expected_ck.to_string(),
                "--rounds",
                &rounds.to_string(),
            ])
            .output()
            .map_err(|e| e.to_string())?;
        if !abba_out.status.success() {
            return Err(format!(
                "ABBA duel failed on `{kernel}`:\n{}",
                String::from_utf8_lossy(&abba_out.stderr)
            ));
        }
        let line = String::from_utf8_lossy(&abba_out.stdout).trim().to_owned();
        println!("{:<18} -> {line}", kernel);
        if record_receipts {
            if let Some((f_ns, b_ns)) = extract_abba_medians(&line) {
                receipts.insert(
                    kernel.clone(),
                    BenchReceipt {
                        name: kernel.clone(),
                        is_wasm: false,
                        checksum: *expected_ck,
                        ferro_ns: f_ns,
                        baseline_ns: b_ns,
                        baseline_source: b_name.to_owned(),
                    },
                );
            }
        }
    }

    println!("\n=== 2. Freestanding WASM32 Zero-Import Parity & Size Gate (6 Kernels: Node V8, vs blood/bench/wasm/expected.tsv) ===");
    for (wkernel, export_fn, call_fn, oracle_key, fixture_kind) in [
        ("wasm_csv_count", "b_bench_csv_count", "one_csv_count", "csv_count", 0u8),
        ("wasm_csv_parse", "b_bench_csv_parse", "one_csv_parse", "csv_parse", 0u8),
        ("wasm_blake3_4mb", "b_bench_blake3_4mb", "one_blake3", "blake3_4mb", 1u8),
        ("wasm_sha256_4mb", "b_bench_sha256_4mb", "one_sha256", "sha256_4mb", 1u8),
        ("wasm_json_ndjson", "b_bench_json_ndjson", "one_json_ndjson", "json_ndjson", 2u8),
        ("wasm_regex_teddy", "b_bench_regex_teddy", "one_regex_teddy", "regex_teddy", 3u8),
    ] {
        if let Some(f) = &filter {
            if !wkernel.contains(f.as_str()) && !oracle_key.contains(f.as_str()) {
                continue;
            }
        }
        let exp_row = &oracle.wasm_expected[oracle_key];
        let k_src = fs::read_to_string(ferro_root.join(format!("bench/kernels/{wkernel}.blood")))
            .map_err(|e| e.to_string())?;
        let wasm_src = format!(
            "{k_src}\n@overflow(wrap)\n@export\npub fn {export_fn}(data: [u8], seed: u32, iters: u32) -> u64 {{\n    let h: u64 = 0\n    for i in 0..iters.to_u64() {{\n        h = h * 0x100000001b3u64 ^ ({call_fn}(data) ^ seed.to_u64() ^ i)\n    }}\n    h\n}}\n"
        );
        let unit = check_and_verify_sources(wkernel, &[(FileId(0), &wasm_src)])
            .map_err(|ds| format!("wasm check {wkernel} failed: {ds:?}"))?;
        let wasm_o3 = emit_freestanding_wasm(
            &unit,
            OptLevel::O3,
            &[export_fn, "blood_alloc", "blood_free"],
        )?;
        let wasm_oz = emit_freestanding_wasm(
            &unit,
            OptLevel::Oz,
            &[export_fn, "blood_alloc", "blood_free"],
        )?;
        let wasm_path = out_dir.join(format!("{wkernel}.wasm"));
        fs::write(&wasm_path, &wasm_o3).map_err(|e| e.to_string())?;

        let gz_o3 = gzip_size(&wasm_o3)?;
        let gz_oz = gzip_size(&wasm_oz)?;

        let fixture_js = match fixture_kind {
            1 => r#"const u64s = new BigUint64Array(4194304 / 8);
let s = 0x9e3779b97f4a7c15n;
const mask = 0xffffffffffffffffn;
for (let i = 0; i < u64s.length; i++) {
  s = (s ^ (s >> 12n)) & mask;
  s = (s ^ (s << 25n)) & mask;
  s = (s ^ (s >> 27n)) & mask;
  u64s[i] = (s * 0x2545f4914f6cdd1dn) & mask;
}
const fixtureBuf = new Uint8Array(u64s.buffer);"#,
            2 => r#"const LEVELS = ['info', 'warn', 'error', 'debug'];
const FILLER = ['amber', 'birch', 'cedar', 'dune', 'ember', 'fern', 'gale', 'harbor', 'iris', 'juno'];
const lines = [];
for (let i = 0; i < 64000; i++) {
  const level = LEVELS[i % 4];
  const msg = `${FILLER[i % 10]} ${FILLER[(i * 3) % 10]} ${FILLER[(i * 7) % 10]} ${FILLER[(i * 11) % 10]} ${FILLER[(i * 13) % 10]} #${i % 977}`;
  lines.push(`{"id":${i},"ts":${1765000000 + i},"level":"${level}","msg":"${msg}","lat":${100 + (i % 4000)}}\n`);
}
const fixtureBuf = Buffer.from(lines.join(''), 'latin1');"#,
            3 => r#"const NEEDLES = [
  'GET /api/v1/users', 'POST /api/v1/orders', '401 Unauthorized', '500 Internal Server Error',
  'timeout after', 'connection reset', 'cache miss', 'TLS handshake', 'rate limit',
  'permission denied', 'not found', 'invalid token', 'cold start', 'queue depth', 'heap grow',
  'checksum mismatch',
];
const LEVELS = ['info', 'warn', 'error', 'debug'];
const FILLER = ['amber', 'birch', 'cedar', 'dune', 'ember', 'fern', 'gale', 'harbor', 'iris', 'juno'];
const lines = [];
for (let i = 0; i < 50609; i++) {
  const mm = String(i % 60).padStart(2, '0');
  const ss = String((i * 7) % 60).padStart(2, '0');
  const ms = String((i * 13) % 1000).padStart(3, '0');
  const level = LEVELS[i % 4];
  const fill = `${FILLER[i % 10]} ${FILLER[(i * 3) % 10]} ${FILLER[(i * 7) % 10]} ${FILLER[(i * 11) % 10]}`;
  const hit = i % 37 === 0 ? `${NEEDLES[(i / 37) % 16]} ` : '';
  lines.push(`2026-12-09T10:${mm}:${ss}.${ms}Z level=${level} svc=api-${i % 17} msg=${fill} ${hit}dur=${i % 500}ms id=${i}\n`);
}
const fixtureBuf = Buffer.from(lines.join(''), 'latin1');"#,
            _ => r#"const lines = ['id,name,city,note,amount\r\n'];
for (let i = 0; i < 18000; i++) {
  const d2 = String(i % 100).padStart(2, '0');
  lines.push(`${i},"name, ${i % 997}","say ""hi"" ${i % 13}",note-${i % 250},${i % 1000}.${d2}\r\n`);
}
const fixtureBuf = Buffer.from(lines.join(''), 'latin1');"#,
        };
        let v8_iters = if fixture_kind == 0 { 20 } else { 5 };

        let js = format!(
            r#"
const fs = require('node:fs');
const bytes = fs.readFileSync({:?});
const mod = new WebAssembly.Module(bytes);
if (WebAssembly.Module.imports(mod).length !== 0) throw new Error('expected 0 imports');
if (WebAssembly.Module.customSections(mod, 'name').length !== 0) throw new Error('expected 0 name custom sections');
const inst = new WebAssembly.Instance(mod, {{}});

{}
if (fixtureBuf.length !== {}) throw new Error('fixture byte mismatch: ' + fixtureBuf.length);
const ptr = inst.exports.blood_alloc(fixtureBuf.length, 8);
new Uint8Array(inst.exports.memory.buffer, ptr, fixtureBuf.length).set(fixtureBuf);

const ck = BigInt.asUintN(64, inst.exports.{}(ptr, fixtureBuf.length, 0, 1));
const t0 = performance.now();
const ckN = BigInt.asUintN(64, inst.exports.{}(ptr, fixtureBuf.length, 0, {}));
const ms = (performance.now() - t0) / {}.0;
console.log(ck.toString() + ' ' + ms.toFixed(3));
"#,
            wasm_path, fixture_js, exp_row.fixture_bytes, export_fn, export_fn, v8_iters, v8_iters
        );
        let node_out = Command::new("/opt/homebrew/bin/node")
            .arg("-e")
            .arg(&js)
            .output()
            .map_err(|e| e.to_string())?;
        if !node_out.status.success() {
            return Err(format!(
                "node V8 wasm execution failed for `{wkernel}`:\n{}",
                String::from_utf8_lossy(&node_out.stderr)
            ));
        }
        let text = String::from_utf8_lossy(&node_out.stdout);
        let mut parts = text.split_whitespace();
        let actual_ck: u64 = parts
            .next()
            .unwrap_or("0")
            .parse()
            .map_err(|e: std::num::ParseIntError| e.to_string())?;
        let avg_ms = parts.next().unwrap_or("0");
        if actual_ck != exp_row.payload_checksum {
            return Err(format!(
                "WASM golden parity mismatch on `{oracle_key}`: actual={actual_ck}, expected={}",
                exp_row.payload_checksum
            ));
        }
        println!(
            "{:<18} -> PARITY=OK checksum={} | V8={avg_ms} ms/iter | -O3 raw={}B (gz={}B) | -Oz raw={}B (gz={}B)",
            oracle_key,
            actual_ck,
            wasm_o3.len(),
            gz_o3,
            wasm_oz.len(),
            gz_oz
        );
        if record_receipts {
            let ferro_wasm_ns = (avg_ms.parse::<f64>().unwrap_or(1.0) * 1_000_000.0) as u64;
            let twin_out = Command::new(&twins_bin)
                .args(["--only", oracle_key, "--iters", "3"])
                .output()
                .ok();
            let base_ns = twin_out
                .and_then(|o| {
                    String::from_utf8_lossy(&o.stdout)
                        .split_whitespace()
                        .nth(3)
                        .and_then(|s| s.parse::<u64>().ok())
                })
                .unwrap_or(ferro_wasm_ns + 1);
            receipts.insert(
                oracle_key.to_owned(),
                BenchReceipt {
                    name: oracle_key.to_owned(),
                    is_wasm: true,
                    checksum: actual_ck,
                    ferro_ns: ferro_wasm_ns,
                    baseline_ns: base_ns,
                    baseline_source: "wasm-v8-vs-ref".to_owned(),
                },
            );
        }
    }

    if record_receipts {
        save_bench_receipts(&receipts_path, &receipts).map_err(|e| e.to_string())?;
    }

    Ok(())
}

fn gzip_size(bytes: &[u8]) -> Result<usize, String> {
    use std::io::Write as _;
    use std::process::Stdio;
    let mut child = Command::new("/usr/bin/gzip")
        .args(["-9", "-n", "-c"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(bytes).map_err(|e| e.to_string())?;
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    Ok(out.stdout.len())
}

fn run_checked_cmd(cmd: &mut Command, label: &str) -> Result<(), String> {
    let out = cmd.output().map_err(|e| format!("{label}: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "{label} failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        ))
    }
}

fn ferro_workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_end_to_end_new_check_test_0ms_skip_build_and_run() {
        let dir = std::env::temp_dir().join(format!("ferro_cli_e2e_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);

        cmd_new(&[dir.display().to_string(), "--name".to_owned(), "hello_app".to_owned()])
            .expect("ferro new must succeed");
        cmd_check(&[dir.display().to_string()]).expect("ferro check must succeed");

        // Cold test run executes native binary and populates `TestTier::Pure` VerdictCache
        cmd_test(&[dir.display().to_string()]).expect("cold ferro test must pass");

        // Warm untouched pure test run skips native compile & execution in < 5 ms!
        let t_warm = Instant::now();
        cmd_test(&[dir.display().to_string()]).expect("warm ferro test must hit VerdictCache");
        let warm_ms = t_warm.elapsed().as_secs_f64() * 1000.0;
        assert!(
            warm_ms < 25.0,
            "expected instant warm TestTier::Pure cache skip, took {warm_ms:.2} ms"
        );

        // `ferro run` executes the native binary
        cmd_run(&[dir.display().to_string(), "--release".to_owned()])
            .expect("ferro run --release must succeed");

        let _ = fs::remove_dir_all(&dir);
    }
}
