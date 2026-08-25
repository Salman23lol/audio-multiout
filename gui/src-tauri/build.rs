use std::path::PathBuf;
use std::process::Command;

fn main() {
    manifest_for_tests();
    tauri_build::build()
}

/// Give this crate's test binaries a manifest asking for common controls v6.
///
/// `TaskDialogIndirect` — which the menu crate under Tauri's tray calls — lives
/// only in the side-by-side comctl32, and a process is given that one only if
/// its manifest asks for it. The app gets such a manifest from `tauri-build`;
/// a `cargo test` binary gets rustc's default, which does not ask, so the
/// loader cannot resolve the import and kills the process before `main`. The
/// symptom is `STATUS_ENTRYPOINT_NOT_FOUND` and an entire test binary that
/// never runs — which looks exactly like a suite that passes.
///
/// Only the GNU toolchain needs this: MSVC resolves the same import through an
/// import library that does not bind it at load time.
fn manifest_for_tests() {
    println!("cargo:rerun-if-changed=tests-support/tests.rc");
    println!("cargo:rerun-if-changed=tests-support/tests.manifest");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("gnu")
    {
        return;
    }

    let out = PathBuf::from(std::env::var("OUT_DIR").expect("cargo sets OUT_DIR"));
    let object = out.join("tests_manifest.o");
    let source = PathBuf::from("tests-support");

    // Whatever `windres` the linker's toolchain ships with. Not found is not
    // an error: it only means this build cannot run the crate's own tests, and
    // failing the build over that would stop the app being built at all.
    let windres = std::env::var("WINDRES").unwrap_or_else(|_| "windres".into());
    let compiled = Command::new(&windres)
        .current_dir(&source)
        .arg("tests.rc")
        .args(["-O", "coff", "-o"])
        .arg(&object)
        .status();

    match compiled {
        Ok(status) if status.success() => {
            println!("cargo:rustc-link-arg={}", object.display());
        }
        Ok(status) => {
            println!("cargo:warning=windres failed ({status}); this crate's tests will not run");
        }
        Err(e) => {
            println!(
                "cargo:warning=could not run {windres} ({e}); this crate's tests will not run"
            );
        }
    }
}
