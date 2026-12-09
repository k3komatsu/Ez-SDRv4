//! UR-35: links libuhd only with the feature `uhd`, from `UHD_LIB_DIR` or else
//! `pkg-config --variable=libdir uhd`; no rpath (GZ-5). The same feature compiles the native Replay layer, `cpp/replay.cpp` (UR-3b), with `$CXX` or
//! `c++` against UHD's headers from `UHD_INCLUDE_DIR` or else `pkg-config --variable=includedir uhd` (`-isystem` unless it is `/usr/include`, so UHD's own warnings stay out of
//! `-Werror`); no `cc` crate, which would add registry packages to the lock (PO-4).

use std::path::PathBuf;
use std::process::Command;

fn pkg_config(variable: &str) -> Option<String> {
    Command::new("pkg-config")
        .arg(format!("--variable={variable}"))
        .arg("uhd")
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        .filter(|dir| !dir.is_empty())
}

/// Compiles `cpp/replay.cpp` into `libezsdr_replay.a` in `OUT_DIR` and tells cargo to link it (before libuhd, which it needs) and libstdc++.
fn build_replay() {
    let include = std::env::var("UHD_INCLUDE_DIR").ok().filter(|dir| !dir.is_empty()).or_else(|| pkg_config("includedir")).map(|dir| dir.trim_end_matches('/').to_owned()).unwrap_or_else(|| {
        panic!("UR-3b: the feature `uhd` needs UHD's headers: set UHD_INCLUDE_DIR to the directory holding `uhd/`, or install UHD with its pkg-config file so that `pkg-config --variable=includedir uhd` finds it")
    });
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    let object = out.join("replay.o");
    let archive = out.join("libezsdr_replay.a");
    let cxx = std::env::var("CXX").ok().filter(|cxx| !cxx.is_empty()).unwrap_or_else(|| "c++".to_owned());
    let mut compile = Command::new(&cxx);
    compile.args(["-std=c++17", "-O2", "-fPIC", "-Wall", "-Wextra", "-Werror"]);
    // `-isystem /usr/include` (a distro UHD) moves the system directory ahead of libstdc++'s own and breaks `#include_next`: the compiler already searches it.
    if include != "/usr/include" {
        compile.args(["-isystem", &include]);
    }
    let compiled = compile.args(["-c", "cpp/replay.cpp", "-o"]).arg(&object).status().unwrap_or_else(|e| panic!("UR-3b: cannot run the C++ compiler `{cxx}` (set CXX): {e}"));
    assert!(compiled.success(), "UR-3b: compiling cpp/replay.cpp with `{cxx}` failed");
    let _ = std::fs::remove_file(&archive);
    let archived = Command::new("ar").arg("rcs").arg(&archive).arg(&object).status().unwrap_or_else(|e| panic!("UR-3b: cannot run `ar`: {e}"));
    assert!(archived.success(), "UR-3b: `ar` failed");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=ezsdr_replay");
    println!("cargo:rustc-link-lib=dylib=stdc++");
}

fn main() {
    println!("cargo:rerun-if-env-changed=UHD_LIB_DIR");
    println!("cargo:rerun-if-env-changed=UHD_INCLUDE_DIR");
    println!("cargo:rerun-if-env-changed=CXX");
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_PATH");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=cpp/replay.cpp");
    println!("cargo:rerun-if-changed=cpp/replay.h");
    if std::env::var_os("CARGO_FEATURE_UHD").is_none() {
        return;
    }
    build_replay();
    let dir = std::env::var("UHD_LIB_DIR").ok().filter(|dir| !dir.is_empty()).or_else(|| pkg_config("libdir"));
    let Some(dir) = dir else {
        panic!(
            "UR-35: the feature `uhd` needs libuhd: set UHD_LIB_DIR to the directory holding it, \
             or install UHD with its pkg-config file so that `pkg-config --variable=libdir uhd` finds it"
        );
    };
    println!("cargo:rustc-link-search=native={dir}");
    println!("cargo:rustc-link-lib=dylib=uhd");
}
