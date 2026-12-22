//! Build information for the About page (`common/Version.cpp`,
//! `cmake/GIT.cmake`) and the contributor avatars it shows, plus the icon and
//! version info in `rusterino.exe` (`resources/windows.rc`).

use std::path::Path;
use std::process::Command;
use std::{env, fs};

fn git(args: &[&str]) -> Option<std::process::Output> {
    Command::new("git").args(args).output().ok()
}

fn main() {
    // GIT_HASH: overridable with the GIT_HASH environment variable, like
    // cmake/GIT.cmake; "GIT-REPOSITORY-NOT-FOUND" without git.
    println!("cargo:rerun-if-env-changed=GIT_HASH");
    let hash = env::var("GIT_HASH")
        .ok()
        .filter(|h| !h.is_empty())
        .or_else(|| {
            git(&["rev-parse", "--short", "HEAD"])
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        });
    let modified = hash.is_some()
        && git(&["diff", "--quiet", "HEAD", "--", "."]).is_some_and(|o| o.status.code() == Some(1));
    println!(
        "cargo:rustc-env=CHATTERINO_GIT_HASH={}",
        hash.unwrap_or_else(|| "GIT-REPOSITORY-NOT-FOUND".to_owned())
    );
    println!(
        "cargo:rustc-env=CHATTERINO_GIT_MODIFIED={}",
        u8::from(modified)
    );
    // The updater compares builds by commit: the full hash and its commit
    // time (Unix seconds), empty and 0 without git.
    let (full_hash, commit_time) = git(&["log", "-1", "--format=%H %ct", "HEAD"])
        .filter(|o| o.status.success())
        .and_then(|o| {
            let out = String::from_utf8_lossy(&o.stdout).trim().to_owned();
            let (h, t) = out.split_once(' ')?;
            Some((h.to_owned(), t.parse::<i64>().ok()?))
        })
        .unwrap_or_default();
    println!("cargo:rustc-env=CHATTERINO_GIT_FULL_HASH={full_hash}");
    println!("cargo:rustc-env=CHATTERINO_GIT_COMMIT_TIME={commit_time}");
    if Path::new("../../.git/HEAD").exists() {
        println!("cargo:rerun-if-changed=../../.git/HEAD");
        println!("cargo:rerun-if-changed=../../.git/index");
    }

    // The compiler, for the build tags ("built with rustc 1.x").
    let rustc = env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());
    let rustc_version = Command::new(rustc)
        .arg("--version")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .unwrap_or_default();
    println!("cargo:rustc-env=CHATTERINO_RUSTC_VERSION={rustc_version}");

    // `:/avatars/<file>` resources, embedded like Qt's resource system.
    let dir = Path::new("../../resources/avatars");
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut files: Vec<String> = fs::read_dir(dir)
        .map(|entries| {
            entries
                .filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    let manifest = env::var("CARGO_MANIFEST_DIR").expect("set by cargo");
    let mut code = String::from("pub static AVATARS: &[(&str, &[u8])] = &[\n");
    for f in files {
        let path = Path::new(&manifest).join(dir).join(&f);
        code.push_str(&format!(
            "    ({f:?}, include_bytes!({:?})),\n",
            path.display().to_string()
        ));
    }
    code.push_str("];\n");
    let out = Path::new(&env::var("OUT_DIR").expect("set by cargo")).join("avatars.rs");
    fs::write(out, code).expect("write avatars.rs");

    windows_resources();
    windows_stack();
}

/// Embeds the icon and version info, only when
/// `CHATTERINO_WINDOWS_RESOURCES=1` is set (the release workflow sets it):
/// it needs the Windows SDK's `rc.exe`, which a plain `cargo run` shouldn't
/// require.
fn windows_resources() {
    println!("cargo:rerun-if-env-changed=CHATTERINO_WINDOWS_RESOURCES");
    let windows = env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    let wanted = env::var("CHATTERINO_WINDOWS_RESOURCES").as_deref() == Ok("1");
    if !(windows && wanted) {
        return;
    }
    let mut res = winresource::WindowsResource::new();
    res.set_icon("../../resources/icon.ico")
        .set("ProductName", "Rusterino")
        .set("FileDescription", "Rusterino")
        .set("CompanyName", "Chatterino Team")
        .set("LegalCopyright", "MIT License");
    if let Err(err) = res.compile() {
        panic!("could not embed the Windows resources: {err}");
    }
}

/// Gives the main thread 8 MB of stack, as on Linux, instead of 1 MB. Plugins
/// run on it, and three that call each other from as deep inside of Lua as it
/// allows need more than one. It is address space, not memory in use.
fn windows_stack() {
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/STACK:8388608");
    }
}
