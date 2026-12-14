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
    let lib = out_dir.join(static_lib_file("runedsp_builtin"));
    let zig = env::var("ZIG").unwrap_or_else(|_| "zig".to_string());

    let output = Command::new(&zig)
        .arg("build-lib")
        .arg(zig_dir.join("lib.zig"))
        .args(["-O", "ReleaseFast", "-lc"])
        .args(zig_target_args())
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
    // with MSVC, fprintf (the engine's debug log) lives in this library
    if env::var("TARGET").unwrap_or_default().contains("msvc") {
        println!("cargo:rustc-link-lib=legacy_stdio_definitions");
    }
    println!("cargo:rerun-if-changed={}", zig_dir.display());
    if let Ok(entries) = std::fs::read_dir(&zig_dir) {
        for e in entries.flatten() {
            println!("cargo:rerun-if-changed={}", e.path().display());
        }
    }
}

/// Zig's name for the target Cargo builds for, and the CPU to build for.
/// Native builds keep Zig's defaults (this machine's CPU) unless ZIG_CPU is
/// set; release builds set it (e.g. ZIG_CPU=x86_64_v2) so the program runs on
/// other computers too. Windows needs the MSVC ABI to link with Rust.
fn zig_target_args() -> Vec<String> {
    let target = env::var("TARGET").unwrap_or_default();
    let host = env::var("HOST").unwrap_or_default();
    let mut args = Vec::new();
    let arch = target.split('-').next().unwrap_or("");
    let os = if target.contains("windows-msvc") {
        Some("windows-msvc")
    } else if target.contains("windows-gnu") {
        Some("windows-gnu")
    } else if target.contains("apple-darwin") {
        Some("macos")
    } else if target.contains("linux-gnu") {
        Some("linux-gnu")
    } else {
        None
    };
    // macOS: build for the same oldest version the Rust side links for
    println!("cargo:rerun-if-env-changed=MACOSX_DEPLOYMENT_TARGET");
    let mac_min = env::var("MACOSX_DEPLOYMENT_TARGET")
        .ok()
        .filter(|v| !v.is_empty() && target.contains("apple-darwin"));
    let explicit = target != host || target.contains("windows-msvc") || mac_min.is_some();
    if let (true, Some(os)) = (explicit, os) {
        args.push("-target".to_string());
        match &mac_min {
            Some(v) => args.push(format!("{arch}-{os}.{v}")),
            None => args.push(format!("{arch}-{os}")),
        }
    }
    println!("cargo:rerun-if-env-changed=ZIG_CPU");
    if let Some(cpu) = env::var("ZIG_CPU").ok().filter(|c| !c.is_empty()) {
        args.push(format!("-mcpu={cpu}"));
    }
    args
}

/// The static library's file name: `NAME.lib` for MSVC, `libNAME.a` elsewhere.
fn static_lib_file(name: &str) -> String {
    if env::var("TARGET").unwrap_or_default().contains("msvc") {
        format!("{name}.lib")
    } else {
        format!("lib{name}.a")
    }
}
