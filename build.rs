use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR is not set"));
    
    let zig_src = "zig_dsp/src/lib.zig";
    let output_lib = out_dir.join(static_lib_file("zig_dsp"));

    let zig = env::var("ZIG").unwrap_or_else(|_| "zig".to_string());
    println!("cargo:rerun-if-env-changed=ZIG");
    let output = Command::new(&zig)
        .arg("build-lib")
        .arg(zig_src)
        .arg("-O")
        .arg("ReleaseFast")
        .arg("-lc")  // ✅ Потрібно для std.heap.c_allocator
        .args(zig_target_args())
        .arg(format!("-femit-bin={}", output_lib.display()))
        .output()
        .expect("Failed to execute 'zig'. Make sure 'zig' is in PATH.");

    if !output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        
        panic!(
            "\n=== ZIG COMPILATION FAILED ===\nSTDOUT:\n{}\nSTDERR:\n{}\n==============================\n",
            stdout, stderr
        );
    }

    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=zig_dsp");
    // with MSVC, fprintf (the engine's debug log) lives in this library
    if env::var("TARGET").unwrap_or_default().contains("msvc") {
        println!("cargo:rustc-link-lib=legacy_stdio_definitions");
    }
    
   
    println!("cargo:rerun-if-changed=zig_dsp/src/lib.zig");
    println!("cargo:rerun-if-changed=zig_dsp/src/poly.zig");
    println!("cargo:rerun-if-changed=zig_dsp/src/engine.zig");
    println!("cargo:rerun-if-changed=zig_dsp/src/filter.zig");
    println!("cargo:rerun-if-changed=zig_dsp/src/ladder.zig");
    println!("cargo:rerun-if-changed=zig_dsp/src/shaper.zig");
    println!("cargo:rerun-if-changed=zig_dsp/src/envelope.zig");
    println!("cargo:rerun-if-changed=zig_dsp/src/lfo.zig");
    println!("cargo:rerun-if-changed=zig_dsp/src/wavetable.zig");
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
