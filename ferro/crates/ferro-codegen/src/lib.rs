pub mod emit_ir;
pub mod layout;
pub mod libllvm;
pub mod wasm_link;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use emit_ir::{IrEmitter, TargetKind};
use ferro_check::{TypeChecker, TypedProgram};
use ferro_core::blake3::hash;
use ferro_core::diag::{Diagnostic, FileId};
use ferro_core::intern::Interner;
use ferro_mir::build_and_verify_mir;
use ferro_mir::ir::MirModule;
use ferro_mir::prove::ProofStats;
use ferro_resolve::{validate_package_items, SymbolIndex};
use ferro_syntax::ast::{AstArena, ItemId};
use ferro_syntax::parse_source_into;
use libllvm::{LibLlvm, OptLevel};

fn rt_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../rt")
}

fn ensure_native_rt_objects(cc: &str) -> Result<(PathBuf, PathBuf), String> {
    static RT_OBJS: OnceLock<Result<(PathBuf, PathBuf), String>> = OnceLock::new();
    RT_OBJS
        .get_or_init(|| {
            let dir = rt_dir();
            let rt_c = dir.join("ferro_rt.c");
            let rt_h = dir.join("ferro_rt.h");
            let hash_c = dir.join("ferro_hash.c");
            let mut src_bytes = fs::read(&rt_c).map_err(|e| e.to_string())?;
            src_bytes.extend_from_slice(&fs::read(&rt_h).map_err(|e| e.to_string())?);
            src_bytes.extend_from_slice(&fs::read(&hash_c).map_err(|e| e.to_string())?);
            let tag = &hash(&src_bytes).to_hex()[..16];
            let cache_dir = std::env::temp_dir().join("ferro_rt_cache");
            fs::create_dir_all(&cache_dir).map_err(|e| e.to_string())?;
            let rt_o = cache_dir.join(format!("ferro_rt_{tag}.o"));
            let hash_o = cache_dir.join(format!("ferro_hash_{tag}.o"));
            if !rt_o.exists() {
                let out = Command::new(cc)
                    .args(["-std=c11", "-O3", "-c"])
                    .arg(&rt_c)
                    .arg("-o")
                    .arg(&rt_o)
                    .output()
                    .map_err(|e| e.to_string())?;
                if !out.status.success() {
                    return Err(format!("failed to compile ferro_rt.c: {}", String::from_utf8_lossy(&out.stderr)));
                }
            }
            if !hash_o.exists() {
                let out = Command::new(cc)
                    .args(["-std=c11", "-O3", "-c"])
                    .arg(&hash_c)
                    .arg("-o")
                    .arg(&hash_o)
                    .output()
                    .map_err(|e| e.to_string())?;
                if !out.status.success() {
                    return Err(format!("failed to compile ferro_hash.c: {}", String::from_utf8_lossy(&out.stderr)));
                }
            }
            Ok((rt_o, hash_o))
        })
        .clone()
}

fn native_rt_lto_irs() -> Result<(&'static str, &'static str), String> {
    static RT_LTO: OnceLock<Result<(String, String), String>> = OnceLock::new();
    RT_LTO
        .get_or_init(|| {
            let dir = rt_dir();
            let rt_c = dir.join("ferro_rt.c");
            let hash_c = dir.join("ferro_hash.c");
            let clang = ["/opt/homebrew/opt/llvm/bin/clang", "clang-23", "clang"]
                .into_iter()
                .find(|p| !p.starts_with('/') || Path::new(p).exists())
                .unwrap_or("clang");
            let sdk = ["/Library/Developer/CommandLineTools/SDKs/MacOSX.sdk"]
                .into_iter()
                .find(|p| Path::new(p).exists());
            let emit_ll = |c_file: &Path| -> Result<String, String> {
                let mut cmd = Command::new(clang);
                cmd.args([
                    &format!("--target={}", TargetKind::NativeHost.triple()),
                    "-std=c11",
                    "-O3",
                    "-S",
                    "-emit-llvm",
                    "-o",
                    "-",
                ]);
                if let Some(s) = sdk {
                    cmd.args(["-isysroot", s]);
                }
                let out = cmd.arg(c_file).output().map_err(|e| e.to_string())?;
                if !out.status.success() {
                    return Err(format!("LTO IR emit failed: {}", String::from_utf8_lossy(&out.stderr)));
                }
                Ok(strip_target_cpu_attrs(&String::from_utf8_lossy(&out.stdout)))
            };
            Ok((emit_ll(&rt_c)?, emit_ll(&hash_c)?))
        })
        .as_ref()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .map_err(Clone::clone)
}

fn strip_target_cpu_attrs(ir: &str) -> String {
    let mut out = String::with_capacity(ir.len());
    for line in ir.lines() {
        if line.starts_with("attributes #") {
            let mut cur = line.to_owned();
            for key in ["\"target-cpu\"=\"", "\"target-features\"=\"", "\"tune-cpu\"=\""] {
                while let Some(pos) = cur.find(key) {
                    let after_key = pos + key.len();
                    if let Some(end_q) = cur[after_key..].find('"') {
                        cur.replace_range(pos..=after_key + end_q, "");
                    } else {
                        break;
                    }
                }
            }
            out.push_str(&cur);
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}

fn wasm_hash_ir() -> Result<&'static str, String> {
    static WASM_HASH_IR: OnceLock<Result<String, String>> = OnceLock::new();
    WASM_HASH_IR
        .get_or_init(|| {
            let hash_c = rt_dir().join("ferro_hash.c");
            let clang = ["/opt/homebrew/opt/llvm/bin/clang", "clang-23", "clang"]
                .into_iter()
                .find(|p| !p.starts_with('/') || Path::new(p).exists())
                .unwrap_or("clang");
            let out = Command::new(clang)
                .args([
                    "--target=wasm32-unknown-unknown",
                    "-std=c11",
                    "-O2",
                    "-msimd128",
                    "-mbulk-memory",
                    "-msign-ext",
                    "-ffreestanding",
                    "-nostdlib",
                    "-fno-builtin",
                    "-S",
                    "-emit-llvm",
                    "-o",
                    "-",
                ])
                .arg(&hash_c)
                .output()
                .map_err(|e| format!("failed to emit wasm hash IR via `{clang}`: {e}"))?;
            if !out.status.success() {
                return Err(format!(
                    "clang wasm IR emission failed: {}",
                    String::from_utf8_lossy(&out.stderr)
                ));
            }
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        })
        .as_deref()
        .map_err(Clone::clone)
}

pub struct CompiledUnit {
    pub arena: AstArena,
    pub interner: Interner,
    pub index: SymbolIndex,
    pub typed: TypedProgram,
    pub mir: MirModule,
    pub proof_stats: ProofStats,
    pub items: Vec<ItemId>,
}

/// Runs the full frontend + typechecker + unified MIR ownership verifier + Interval/SPFA prover.
pub fn check_and_verify_sources(
    pkg_name: &str,
    sources: &[(FileId, &str)],
) -> Result<CompiledUnit, Vec<Diagnostic>> {
    let mut arena = AstArena::new();
    let mut interner = Interner::new();
    let mut items = Vec::new();
    for &(fid, src) in sources {
        match parse_source_into(fid, src, &mut arena, &mut interner) {
            Ok(file_items) => items.extend(file_items),
            Err(d) => return Err(vec![d]),
        }
    }

    let mut index = SymbolIndex::new();
    index.index_package(pkg_name, &arena, &interner, &items)?;
    validate_package_items(pkg_name, &arena, &interner, &items, &index)?;

    let typed = TypeChecker::new(pkg_name, &arena, &interner, &index).check_items(&items)?;
    let (mir, proof_stats) =
        build_and_verify_mir(pkg_name, &arena, &interner, &index, &typed, &items)?;

    Ok(CompiledUnit {
        arena,
        interner,
        index,
        typed,
        mir,
        proof_stats,
        items,
    })
}

/// Compiles a verified `CompiledUnit` via in-process `dlopen(libLLVM)` into a native executable.
pub fn emit_native_executable(
    unit: &CompiledUnit,
    out_bin: &Path,
    opt: OptLevel,
    test_runner_mode: bool,
) -> Result<(), String> {
    let target = TargetKind::NativeHost;
    let emitter = IrEmitter::new(&unit.typed, target);
    let ir = emitter.emit_module(&unit.mir, test_runner_mode);

    let llvm = LibLlvm::global()?;
    let generic_cpu = std::env::var("FERRO_CPU").ok().as_deref() == Some("generic");
    let cpu = if generic_cpu || llvm.host_cpu_name().is_empty() {
        target.cpu()
    } else {
        llvm.host_cpu_name()
    };
    let features = if generic_cpu {
        target.features()
    } else {
        llvm.host_cpu_features()
    };
    let use_full_lto = opt == OptLevel::O3 && native_rt_lto_irs().is_ok();
    let obj_bytes = if use_full_lto {
        let (rt_ll, hash_ll) = native_rt_lto_irs()?;
        llvm.compile_ir_with_extras(&ir, &[rt_ll, hash_ll], target.triple(), cpu, features, opt)?
    } else {
        llvm.compile_ir_to_object(&ir, target.triple(), cpu, features, opt)?
    };

    if let Some(parent) = out_bin.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let obj_path = out_bin.with_extension("ferro.o");
    fs::write(&obj_path, &obj_bytes).map_err(|e| e.to_string())?;

    let cc = std::env::var("FERRO_CC").unwrap_or_else(|_| "/usr/bin/clang".to_owned());
    let mut cmd = Command::new(&cc);
    cmd.arg(&obj_path);
    if !use_full_lto {
        let (rt_o, hash_o) = ensure_native_rt_objects(&cc)?;
        cmd.arg(&rt_o).arg(&hash_o);
    }
    cmd.arg("-o")
        .arg(out_bin)
        .arg("-lm")
        .arg("-lpthread");
    if opt == OptLevel::O3 {
        cmd.arg("-Wl,-dead_strip");
    }
    let status = cmd
        .output()
        .map_err(|e| format!("failed to invoke system linker `{cc}`: {e}"))?;
    let _ = fs::remove_file(&obj_path);
    if !status.status.success() {
        return Err(format!(
            "native link failed: {}",
            String::from_utf8_lossy(&status.stderr)
        ));
    }
    Ok(())
}

/// Compiles a verified `CompiledUnit` 100% in-memory via `dlopen(libLLVM)` + `wasm_link`
/// into a stripped, zero-import freestanding `wasm32-unknown-unknown` `.wasm` binary.
pub fn emit_freestanding_wasm(
    unit: &CompiledUnit,
    opt: OptLevel,
    explicit_exports: &[&str],
) -> Result<Vec<u8>, String> {
    let target = TargetKind::Wasm32Freestanding;
    let size_attrs = match opt {
        OptLevel::Oz => " minsize optsize",
        OptLevel::Os => " optsize",
        _ => "",
    };
    let mut ir = IrEmitter::new(&unit.typed, target).emit_module(&unit.mir, false);
    ir.push_str(&format!(
        "\nattributes #0 = {{ nounwind{size_attrs} \"target-features\"=\"{}\" }}\nattributes #1 = {{ nocallback nofree nosync nounwind speculatable willreturn memory(none) }}\nattributes #2 = {{ cold noreturn nounwind }}\n",
        target.features()
    ));

    let extra_hash = if ir.contains("@ferro_rt_blake3") || ir.contains("@ferro_rt_sha256") {
        Some(wasm_hash_ir()?)
    } else {
        None
    };

    let llvm = LibLlvm::global()?;
    let obj_bytes = llvm.compile_ir_with_extra(
        &ir,
        extra_hash,
        target.triple(),
        target.cpu(),
        target.features(),
        opt,
    )?;

    wasm_link::link_freestanding_wasm_object(&obj_bytes, explicit_exports)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compiles_and_executes_native_mach_o_binary_with_golden_bvr_parity() {
        // Exact `row_service_dispatch` (`1238993384745835304`) & `row_heapsort` (`12501212581290341983`)
        // & `hello.blood` string interpolation compiled through in-process `dlopen(libLLVM.dylib)`!
        let src = r#"
namespace verify_native

pub service Scorer {
    fn score(acc: u64, x: u64) -> u64
}

@overflow(wrap)
priv fn scorer_mix(acc: u64, x: u64, bias: u64) -> u64 {
    let t: u64 = (acc ^ (x * bias)) + 0x517cc1b727220a95u64
    (t ^ (t >> 27)) * 0x94d049bb133111ebu64
}

pub layer MixScorer: Scorer {
    let bias: u64 = 0x9e3779b97f4a7c15u64
    @overflow(wrap)
    fn score(acc: u64, x: u64) -> u64 {
        scorer_mix(acc, x, bias)
    }
}

@overflow(wrap)
priv fn run_scorer_loop(n: u64, seed: u64) -> u64 needs { Scorer } {
    let acc: u64 = seed
    let i: u64 = 0
    while i < n {
        acc = Scorer.score(acc, i + (acc >> 33))
        i = i + 1
    }
    acc
}

pub fn greet(name: str) -> str {
    "hello, $name"
}

pub fn main() -> u8 {
    let ck: u64 = provide { MixScorer } {
        run_scorer_loop(2000000u64, 0xcbf29ce484222325u64)
    }
    assert ck == 1238993384745835304u64
    std.sys.Stdio.write_out("${greet("ferro")}\n")
    0u8
}
"#;
        let unit = check_and_verify_sources("verify_native", &[(FileId(0), src)])
            .expect("must typecheck & verify MIR");
        let bin_path = std::env::temp_dir()
            .join(format!("ferro_native_test_{}", std::process::id()));
        emit_native_executable(&unit, &bin_path, OptLevel::O3, false)
            .expect("in-process libLLVM native compile must succeed");

        let output = Command::new(&bin_path)
            .output()
            .expect("must execute compiled native Ferro binary");
        let _ = fs::remove_file(&bin_path);

        assert!(
            output.status.success(),
            "native Ferro binary trapped or exited nonzero: {:?}",
            output.status
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "hello, ferro\n"
        );
    }

    #[test]
    fn compiles_and_executes_stage0_host_intrinsics() {
        let src = r#"
namespace verify_stage0_host

pub fn main() -> i32 {
    let ac: u64 = std.sys.Env.argc()
    assert ac == 3u64
    let a1: str = std.sys.Env.arg(1u64)
    assert a1 == "--hello"
    let a2: str = std.sys.Env.arg(2u64)
    assert a2 == "world"
    let oob: str = std.sys.Env.arg(99u64)
    assert oob == ""

    let pv: str = std.sys.Env.var("PATH")
    assert pv.len() > 0u64
    let mv: str = std.sys.Env.var("FERRO_S0_UNSET_KEY")
    assert mv == ""

    let wd: str = std.sys.Env.cwd()
    assert wd.len() > 0u64

    let base: str = "/tmp/ferro_stage0_e2e_test"
    let nested: str = "/tmp/ferro_stage0_e2e_test/sub"
    let f1: str = "/tmp/ferro_stage0_e2e_test/b.txt"
    let f2: str = "/tmp/ferro_stage0_e2e_test/a.txt"
    assert std.sys.Fs.mkdir_all(nested)
    assert std.sys.Fs.exists(nested)
    assert std.sys.Fs.is_dir(nested)
    assert std.sys.Fs.write_str(f1, "payload")
    assert std.sys.Fs.write_str(f2, "alpha")
    assert std.sys.Fs.exists(f1)
    assert !std.sys.Fs.is_dir(f1)
    assert std.sys.Fs.read_str(f1) == "payload"
    assert std.sys.Fs.list_dir(base) == "a.txt\nb.txt\nsub"
    assert std.sys.Fs.remove(f1)
    assert std.sys.Fs.remove(f2)
    assert std.sys.Fs.remove(nested)
    assert std.sys.Fs.remove(base)
    assert !std.sys.Fs.exists(base)

    assert std.sys.Process.exec_sh("true") == 0i32
    assert std.sys.Process.exec_sh("exit 5") == 5i32
    assert std.sys.Process.capture_sh("printf 'ok!'") == "ok!"

    let buf: str = ""
    buf.push_byte(65u8)
    buf.push_byte(66u8)
    assert buf == "AB"

    let b: Bytes = std.bytes.from_str("hello-bytes")
    let s: str = std.bytes.to_str(b.view_of())
    assert s == "hello-bytes"

    std.sys.Stdio.write_err("err-line\n")
    std.sys.Stdio.write_out("out-line\n")
    0i32
}
"#;
        let unit = check_and_verify_sources("verify_stage0_host", &[(FileId(0), src)])
            .expect("verify_stage0_host must typecheck & verify MIR");
        let ir = emit_ir::IrEmitter::new(&unit.typed, emit_ir::TargetKind::NativeHost)
            .emit_module(&unit.mir, false);
        assert!(
            ir.contains("call void @ferro_rt_init_args(i32 %argc, ptr %argv)"),
            "emit_native_entry_main must call ferro_rt_init_args(argc, argv)"
        );

        let bin_path = std::env::temp_dir()
            .join(format!("ferro_stage0_host_test_{}", std::process::id()));
        emit_native_executable(&unit, &bin_path, OptLevel::O0, false)
            .expect("stage0 native compile must succeed");

        let output = Command::new(&bin_path)
            .args(["--hello", "world"])
            .output()
            .expect("must execute compiled stage0 host binary");
        let _ = fs::remove_file(&bin_path);

        assert!(
            output.status.success(),
            "stage0 host binary failed: status={:?} stdout={:?} stderr={:?}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&output.stdout), "out-line\n");
        assert_eq!(String::from_utf8_lossy(&output.stderr), "err-line\n");
    }

    #[test]
    fn compiles_and_executes_zero_import_freestanding_wasm32_in_node_v8() {
        // Freestanding WASM32 module with `[u8]` slice `(ptr, len)` ABI + zero imports + zero custom sections!
        let src = r#"
namespace wasm_probe

@overflow(wrap)
@export
pub fn b_bench_fnv(data: [u8], seed: u32, iters: u32) -> u64 {
    let h: u64 = 0xcbf29ce484222325u64 ^ seed.to_u64()
    for _r in 0..iters.to_u64() {
        for i in 0..data.len() {
            h = (h ^ data[i].to_u64()) * 0x100000001b3u64
        }
    }
    h
}
"#;
        let unit = check_and_verify_sources("wasm_probe", &[(FileId(0), src)])
            .expect("wasm_probe must verify");
        assert_eq!(
            unit.proof_stats.bounds_elided, 1,
            "SPFA prover must elide bounds check inside WASM inner loop"
        );
        let wasm_bytes = emit_freestanding_wasm(
            &unit,
            OptLevel::Oz,
            &["b_bench_fnv", "blood_alloc", "blood_free"],
        )
        .expect("in-process libLLVM + wasm_link must emit freestanding .wasm");

        let wasm_path = std::env::temp_dir().join(format!("ferro_wasm_test_{}.wasm", std::process::id()));
        fs::write(&wasm_path, &wasm_bytes).unwrap();

        // Execute directly in Node v24 V8 verifying all Blood WASM anti-cheat gates!
        let js = format!(
            r#"
const fs = require('node:fs');
const bytes = fs.readFileSync({:?});
const mod = new WebAssembly.Module(bytes);
if (WebAssembly.Module.imports(mod).length !== 0) throw new Error('expected 0 imports');
if (WebAssembly.Module.customSections(mod, 'name').length !== 0) throw new Error('expected 0 name sections');
const inst = new WebAssembly.Instance(mod, {{}});
const ptr = inst.exports.blood_alloc(5, 8);
new Uint8Array(inst.exports.memory.buffer, ptr, 5).set([102, 101, 114, 114, 111]);
const res = BigInt.asUintN(64, inst.exports.b_bench_fnv(ptr, 5, 0, 1));
console.log(res.toString());
"#,
            wasm_path
        );
        let out = Command::new("/opt/homebrew/bin/node")
            .arg("-e")
            .arg(&js)
            .output()
            .expect("node must run freestanding wasm");
        let _ = fs::remove_file(&wasm_path);

        assert!(
            out.status.success(),
            "node V8 rejected freestanding wasm: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        // Verify exact FNV-1a 64 digest of b"ferro"
        let mut expected_fnv: u64 = 0xcbf29ce484222325;
        for &b in b"ferro" {
            expected_fnv = (expected_fnv ^ u64::from(b)).wrapping_mul(0x100000001b3);
        }
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            expected_fnv.to_string()
        );
    }
}
