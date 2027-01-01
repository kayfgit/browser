//! Build steps for the browser:
//!
//! 1. Embed a Windows application manifest declaring PerMonitorV2 DPI awareness.
//!
//!    Without a DPI-awareness manifest, Windows treats a GUI exe as DPI-unaware and
//!    applies a compatibility shim (`__COMPAT_LAYER=HIGHDPIAWARE`). The WebView2
//!    runtime (117+) detects that shim and, to dodge a DPI-related launch bug,
//!    launches its engine processes via `explorer.exe` instead of parenting them to
//!    us. Declaring PerMonitorV2 suppresses the shim, so WebView2 parents its whole
//!    process tree under the browser.
//!
//! 2. Pack `extensions/` (the bundled uBlock Origin Lite) into a gzipped tar in
//!    `OUT_DIR`, which `bundled_extensions.rs` embeds and unpacks on first run. That
//!    keeps the installed browser a self-contained pair of executables. The archive's
//!    hash goes into `BUNDLED_EXTENSIONS_HASH` so a changed bundle gets re-extracted.
//!    `_metadata` folders are skipped: Chromium writes its own indexes there whenever it
//!    loads an unpacked extension, so they're per-machine output, not part of the bundle.
//!
//! 3. Pack `conpty/` (Microsoft's ConPTY: conpty.dll + OpenConsole.exe, see
//!    `update-conpty.ps1`) the same way, for `bundled_conpty.rs`; its hash goes into
//!    `BUNDLED_CONPTY_HASH` and names the folder it unpacks into.
//!
//! 4. Compile the WebKit engine's part that runs inside WebKit's page processes
//!    (`src/engines/webkit/bundle.rs`, which needs nothing but the standard library) into a
//!    DLL, which `engines::webkit::host` embeds and puts beside the engine.
//!
//! 5. Read the versions of the libraries `:version` names (wry, tao) from the
//!    workspace's `Cargo.lock` into `DEP_VERSION_WRY` / `DEP_VERSION_TAO`, so the page
//!    can't fall behind an upgrade.

use std::collections::hash_map::DefaultHasher;
use std::hash::Hasher;
use std::path::Path;

fn main() {
    #[cfg(windows)]
    {
        use embed_manifest::manifest::DpiAwareness;
        use embed_manifest::{embed_manifest, new_manifest};

        embed_manifest(
            new_manifest("kayf.browser.Shell").dpi_awareness(DpiAwareness::PerMonitorV2),
        )
        .expect("embed application manifest");
    }
    pack_extensions();
    pack_conpty();
    compile_webkit_bundle();
    dependency_versions();
    println!("cargo:rerun-if-changed=build.rs");
}

fn pack_extensions() {
    let src = Path::new("extensions");
    println!("cargo:rerun-if-changed=extensions");
    let out = Path::new(&std::env::var("OUT_DIR").unwrap()).join("extensions.tar.gz");

    let file = std::fs::File::create(&out).expect("create extensions archive");
    let gz = flate2::write::GzEncoder::new(file, flate2::Compression::best());
    let mut tar = tar::Builder::new(gz);
    // Deterministic headers (no mtimes/owners) so the hash only changes when the
    // extension's content does.
    tar.mode(tar::HeaderMode::Deterministic);
    if src.is_dir() {
        let mut dirs: Vec<_> = std::fs::read_dir(src)
            .expect("read extensions dir")
            .flatten()
            .filter(|e| e.path().is_dir())
            .collect();
        dirs.sort_by_key(|e| e.file_name());
        for entry in dirs {
            append_tree(&mut tar, &entry.path(), Path::new(&entry.file_name()));
        }
    }
    tar.into_inner()
        .and_then(|gz| gz.finish())
        .expect("finish extensions archive");

    let bytes = std::fs::read(&out).expect("read extensions archive");
    let mut hasher = DefaultHasher::new();
    hasher.write(&bytes);
    println!(
        "cargo:rustc-env=BUNDLED_EXTENSIONS_HASH={:016x}",
        hasher.finish()
    );
}

fn pack_conpty() {
    let src = Path::new("conpty");
    println!("cargo:rerun-if-changed=conpty");
    let out = Path::new(&std::env::var("OUT_DIR").unwrap()).join("conpty.tar.gz");
    let file = std::fs::File::create(&out).expect("create conpty archive");
    let gz = flate2::write::GzEncoder::new(file, flate2::Compression::best());
    let mut tar = tar::Builder::new(gz);
    tar.mode(tar::HeaderMode::Deterministic);
    // Only the two binaries ship; VERSION stays in the repo.
    for name in ["conpty.dll", "OpenConsole.exe"] {
        let path = src.join(name);
        if path.is_file() {
            tar.append_path_with_name(&path, name)
                .expect("pack conpty file");
        }
    }
    tar.into_inner()
        .and_then(|gz| gz.finish())
        .expect("finish conpty archive");
    let bytes = std::fs::read(&out).expect("read conpty archive");
    let mut hasher = DefaultHasher::new();
    hasher.write(&bytes);
    println!(
        "cargo:rustc-env=BUNDLED_CONPTY_HASH={:016x}",
        hasher.finish()
    );
}

/// WebKit loads a library into its page processes, so this can't be part of the browser's
/// own executable, and Cargo can't build a DLL for another crate to embed.
fn compile_webkit_bundle() {
    let source = "src/engines/webkit/bundle.rs";
    println!("cargo:rerun-if-changed={source}");
    let env = |name: &str| std::env::var(name).expect("set by Cargo");
    let target = env("TARGET");
    if !target.contains("windows") {
        return;
    }
    let out = Path::new(&env("OUT_DIR")).join("webkit_bundle.dll");
    let done = std::process::Command::new(env("RUSTC"))
        .args(["--crate-type", "cdylib", "--crate-name", "webkit_bundle"])
        .args(["--edition", "2021", "--target", &target])
        // Small, and the same file for every build of the same source.
        .args([
            "-C",
            "opt-level=s",
            "-C",
            "panic=abort",
            "-C",
            "strip=symbols",
        ])
        .args(["-C", "link-arg=/Brepro", "-C", "target-feature=+crt-static"])
        .arg("-o")
        .arg(&out)
        .arg(source)
        .status()
        .expect("run rustc for the WebKit bundle");
    assert!(done.success(), "compiling {source} failed");
}

/// `DEP_VERSION_WRY` / `DEP_VERSION_TAO` from the workspace `Cargo.lock` (`?` if the
/// lock file or the package can't be found).
fn dependency_versions() {
    let lock = Path::new("../../Cargo.lock");
    println!("cargo:rerun-if-changed=../../Cargo.lock");
    let text = std::fs::read_to_string(lock).unwrap_or_default();
    for (name, var) in [("wry", "DEP_VERSION_WRY"), ("tao", "DEP_VERSION_TAO")] {
        let version = locked_version(&text, name).unwrap_or("?");
        println!("cargo:rustc-env={var}={version}");
    }
}

/// The version of package `name` in a `Cargo.lock`: the `version = "…"` line right after
/// its `name = "…"` line (the first one, if several versions are locked).
fn locked_version<'a>(lock: &'a str, name: &str) -> Option<&'a str> {
    let wanted = format!("name = \"{name}\"");
    let mut lines = lock.lines();
    while let Some(line) = lines.next() {
        if line.trim() == wanted {
            let next = lines.next()?.trim();
            return next.strip_prefix("version = \"")?.strip_suffix('"');
        }
    }
    None
}

/// Add `dir` to the archive as `name`, in sorted order (so the archive, and its hash, only
/// change when the files do), leaving out Chromium's `_metadata` output.
fn append_tree<W: std::io::Write>(tar: &mut tar::Builder<W>, dir: &Path, name: &Path) {
    tar.append_dir(name, dir).expect("pack extension folder");
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .expect("read extension folder")
        .flatten()
        .filter(|e| e.file_name() != "_metadata")
        .collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let (path, inner) = (entry.path(), name.join(entry.file_name()));
        if path.is_dir() {
            append_tree(tar, &path, &inner);
        } else {
            tar.append_path_with_name(&path, &inner)
                .expect("pack extension file");
        }
    }
}
