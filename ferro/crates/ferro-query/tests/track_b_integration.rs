use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn ferro_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn blood_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../blood")
}

#[test]
fn native_c_runtime_compiles_warning_free_and_passes_all_unit_tests() {
    let root = ferro_root();
    let bin = std::env::temp_dir().join(format!("ferro_rt_it_{}", std::process::id()));
    let compile = Command::new("clang")
        .args(["-std=c11", "-O3", "-Wall", "-Wextra", "-Werror", "-pthread"])
        .arg(root.join("rt/ferro_rt.c"))
        .arg(root.join("rt/ferro_hash.c"))
        .arg(root.join("rt/ferro_rt_tests.c"))
        .arg("-o")
        .arg(&bin)
        .output()
        .expect("clang must be available");
    assert!(
        compile.status.success(),
        "clang failed:\n{}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let run = Command::new(&bin).output().expect("run ferro_rt_tests");
    let _ = fs::remove_file(&bin);
    assert!(
        run.status.success(),
        "ferro_rt_tests failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn freestanding_wasm32_runtime_verifies_and_lowers_to_tiny_object() {
    let root = ferro_root();
    let ll = root.join("rt/ferro_wasm_rt.ll");
    let opt = Path::new("/opt/homebrew/opt/llvm/bin/opt");
    let llc = Path::new("/opt/homebrew/opt/llvm/bin/llc");
    assert!(opt.exists() && llc.exists(), "Homebrew LLVM 23 tools expected");

    let verify = Command::new(opt)
        .args(["-passes=verify", "-disable-output"])
        .arg(&ll)
        .output()
        .expect("run opt verify");
    assert!(
        verify.status.success(),
        "opt verify failed:\n{}",
        String::from_utf8_lossy(&verify.stderr)
    );

    let obj = std::env::temp_dir().join(format!("ferro_wasm_rt_it_{}.o", std::process::id()));
    let emit = Command::new(llc)
        .args(["-mtriple=wasm32-unknown-unknown", "-O3", "-filetype=obj"])
        .arg(&ll)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("run llc wasm32");
    assert!(
        emit.status.success(),
        "llc wasm32 failed:\n{}",
        String::from_utf8_lossy(&emit.stderr)
    );
    let obj_bytes = fs::metadata(&obj).expect("stat .o").len();
    let _ = fs::remove_file(&obj);
    assert!(
        obj_bytes > 0 && obj_bytes < 2048,
        "expected tiny freestanding wasm32 runtime .o (<2048 B), got {obj_bytes} B"
    );
}

#[test]
fn std_prelude_and_all_22_blood_kernels_exist_and_rust_twins_match_blood_oracle() {
    let root = ferro_root();
    let prelude = fs::read_to_string(root.join("std/prelude.blood")).expect("read std/prelude.blood");
    for required in [
        "enum Option<T>",
        "enum Result<T, E>",
        "enum Ordering",
        "struct Vec<T>",
        "struct Map<K, V>",
        "struct Bytes",
        "struct Box<T>",
        "service Arena",
        "struct NotFound",
        "struct Malformed",
        "struct Overflow",
        "struct IoError",
        "bundle Host",
        "service Stdio",
        "service Fs",
        "service Env",
        "service Clock",
        "struct Tape",
    ] {
        assert!(prelude.contains(required), "std/prelude.blood missing `{required}`");
    }

    let expected_kernels = [
        "vec_sum_i64", "bytes_eq", "u64_to_str", "str_to_u64", "bitset_and", "str_push",
        "vec_sort_u64", "bytes_push", "vec_index_write", "vec_push_pop", "vec_push",
        "heapsort", "nbody", "particles", "hashmap", "ast_enum_fold", "fails_propagate",
        "service_dispatch", "blake3_16mb", "utf8_validate_16mb", "wire_varint_codec",
        "sha256_16mb", "one_brc_1m", "wasm_blake3_4mb", "wasm_sha256_4mb",
        "wasm_csv_count", "wasm_csv_parse",
    ];
    for k in expected_kernels {
        let p = root.join(format!("bench/kernels/{k}.blood"));
        assert!(p.exists(), "missing kernel {}", p.display());
    }

    let twins_bin = std::env::temp_dir().join(format!("ferro_twins_it_{}", std::process::id()));
    let c_twins = Command::new("rustc")
        .args(["-O", "-D", "warnings"])
        .arg(root.join("bench/rust_twins/src/main.rs"))
        .arg("-o")
        .arg(&twins_bin)
        .output()
        .expect("compile rust_twins");
    assert!(
        c_twins.status.success(),
        "rustc rust_twins failed:\n{}",
        String::from_utf8_lossy(&c_twins.stderr)
    );

    let verify = Command::new(&twins_bin)
        .arg("--verify-oracle")
        .arg(blood_root())
        .output()
        .expect("run rust_twins --verify-oracle");
    assert!(
        verify.status.success(),
        "rust_twins oracle parity failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&verify.stdout),
        String::from_utf8_lossy(&verify.stderr)
    );

    // Compile and exercise ABBA runner: both parity pass AND fail-closed mismatch refusal!
    let abba_bin = std::env::temp_dir().join(format!("ferro_abba_it_{}", std::process::id()));
    let c_abba = Command::new("rustc")
        .args(["-O", "-D", "warnings"])
        .arg(root.join("bench/abba.rs"))
        .arg("-o")
        .arg(&abba_bin)
        .output()
        .expect("compile abba.rs");
    assert!(
        c_abba.status.success(),
        "rustc abba failed:\n{}",
        String::from_utf8_lossy(&c_abba.stderr)
    );

    let cmd = format!("{} --only service_dispatch --iters 1", twins_bin.display());
    let pass = Command::new(&abba_bin)
        .args([
            "--a-name", "twin_a", "--a-cmd", &cmd,
            "--b-name", "twin_b", "--b-cmd", &cmd,
            "--expected", "1238993384745835304",
            "--rounds", "1",
        ])
        .output()
        .expect("run abba pass");
    assert!(
        pass.status.success(),
        "abba pass failed:\n{}",
        String::from_utf8_lossy(&pass.stderr)
    );

    let fail_gate = Command::new(&abba_bin)
        .args([
            "--a-name", "twin_a", "--a-cmd", &cmd,
            "--b-name", "twin_b", "--b-cmd", &cmd,
            "--expected", "999999",
            "--rounds", "1",
        ])
        .output()
        .expect("run abba mismatch");
    assert!(!fail_gate.status.success(), "abba MUST refuse mismatched checksums");

    let _ = fs::remove_file(&twins_bin);
    let _ = fs::remove_file(&abba_bin);
}
