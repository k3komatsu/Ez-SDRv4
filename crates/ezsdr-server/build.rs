//! RS-38: the commit this build is made from, for `run.build`. Outside this repository's git checkout, or without git, nothing is set and the build goes on.

use std::path::Path;
use std::process::Command;

/// The sources a build compiles, under the workspace root.
const SOURCES: [&str; 3] = ["crates", "Cargo.toml", "Cargo.lock"];

fn git(root: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git").arg("--no-optional-locks").arg("-C").arg(root).args(args).env_remove("GIT_DIR").env_remove("GIT_WORK_TREE").output().ok()?;
    output.status.success().then(|| String::from_utf8_lossy(&output.stdout).trim_end().to_owned())
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // Read when the script runs, not when it is compiled: checkouts that share a target directory share the compiled script.
    let package = std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets it");
    let root = Path::new(&package).join("../..");
    for source in SOURCES {
        println!("cargo:rerun-if-changed={}", root.join(source).display());
    }
    // This package's place in its checkout: in a copy inside another repository (an unpacked archive, a vendored crate) it is another one, and that commit says nothing of these sources.
    if git(Path::new(&package), &["rev-parse", "--show-prefix"]).as_deref() != Some("crates/ezsdr-server/") {
        return;
    }
    let Some(revision) = git(&root, &["rev-parse", "HEAD"]) else { return };
    let Some(status) = git(&root, &[&["status", "--porcelain", "--"][..], &SOURCES[..]].concat()) else { return };
    println!("cargo:rustc-env=EZSDR_GIT_REVISION={revision}");
    println!("cargo:rustc-env=EZSDR_GIT_MODIFIED={}", !status.is_empty());
    // git names the files: in a worktree `.git` is a file. `logs/HEAD` grows with every commit and checkout; a path that does not exist would rebuild every time, so it is left out.
    let branch = git(&root, &["symbolic-ref", "-q", "HEAD"]);
    let watched = ["HEAD", "logs/HEAD", "packed-refs"].into_iter().map(str::to_owned).chain(branch);
    for name in watched {
        if let Some(path) = git(&root, &["rev-parse", "--git-path", &name]) {
            let path = root.join(path);
            if path.exists() {
                println!("cargo:rerun-if-changed={}", path.display());
            }
        }
    }
}
