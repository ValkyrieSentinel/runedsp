//! Builds RuneDSP's Zig engine (`../zig_dsp`) into a static library for the
//! built-in synth. Only runs with the `builtin-synth` feature (on by default).
//! Needs `zig` on PATH, or set ZIG to its path.

use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=ZIG");
    if env::var_os("CARGO_FEATURE_BUILTIN_SYNTH").is_none() {
        return;
    }

    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let zig_dir = manifest.join("..").join("zig_dsp").join("src");
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let lib = out_dir.join("librunedsp_builtin.a");
    let zig = env::var("ZIG").unwrap_or_else(|_| "zig".to_string());

    let output = Command::new(&zig)
        .arg("build-lib")
        .arg(zig_dir.join("lib.zig"))
        .args(["-O", "ReleaseFast", "-lc"])
        .arg(format!("-femit-bin={}", lib.display()))
        .output()
        .unwrap_or_else(|e| {
            panic!("cannot run `{zig}` ({e}). Install Zig, or build without the built-in synth: --no-default-features --features jack")
        });
    if !output.status.success() {
        panic!(
            "\n=== ZIG COMPILATION FAILED ===\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=runedsp_builtin");
    println!("cargo:rerun-if-changed={}", zig_dir.display());
    if let Ok(entries) = std::fs::read_dir(&zig_dir) {
        for e in entries.flatten() {
            println!("cargo:rerun-if-changed={}", e.path().display());
        }
    }
}
