//! Embeds the Windows manifest (DPI awareness), the icon and the version block
//! into the binary.
//!
//! The manifest requests `asInvoker`: the app starts unelevated, so PAC mode
//! (registry-only takeover) works without any UAC prompt. Hosts mode needs an
//! elevated token; the GUI relaunches itself with the "runas" verb when the
//! user asks for it, which prompts for elevation exactly once, on demand.
//! at every start and was effectively Hosts-only.)
//!
//! Only the release profile gets the resources. A debug binary stays runnable
//! without elevation, which is what makes the WSL-side smoke tests (hosts write
//! refused → PAC fallback) possible.
//!
//! Two toolchains are supported, because CI (MSVC) and the local WSL cross-build
//! (GNU) differ. Both embed the manifest by *linking a compiled resource object*:
//! GNU uses `windres`, MSVC uses the Windows SDK resource compiler `rc.exe`.
//! Handing `/MANIFESTINPUT` to the linker through link args is deliberately
//! avoided: MSVC's `link.exe` only honours it directly after its own
//! `/MANIFEST:EMBED`, and cargo does not guarantee that adjacency — CI builds
//! silently dropped the flag (LNK4044) and shipped a binary without the UAC
//! prompt.
//!
//! ## Encoding and versioning
//!
//! `win/gha.rc` is UTF-8 and contains Chinese strings (`ProductName`,
//! `FileDescription`). Resource compilers decode a script without a code page
//! pragma using the machine's ANSI code page, so on a zh-CN box the UTF-8 bytes
//! are read as GBK and Task Manager shows "GitHub涓€閿姞閫?" instead of
//! "GitHub一键加速". The pragma lives in the script itself (so a standalone
//! compile is correct too) and is repeated in the generated copy below.
//!
//! The script is not compiled in place: a copy in `OUT_DIR` gets the version
//! from `Cargo.toml` stamped in, because a hand-written literal in the script
//! drifted away from the crate version on every release bump.
//!
//! Because neither compiler warns about a mangled string, the compiled object is
//! inspected afterwards: the UTF-16 product name must be present or the build
//! fails. That turns an invisible shipping bug into a build error.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Product name as it must appear in the compiled resources. Read by Task
/// Manager's process list and by the Properties > Details dialog.
const PRODUCT_NAME: &str = "GitHub一键加速";

fn main() {
    // `assets/icon.png` is the source artwork the ICO was rendered from, not an
    // input of this build: the resource script only ever reads `win/gha.ico`.
    // Regenerating the ICO is a manual step, so a PNG edit must not trigger a
    // rebuild here.
    println!("cargo:rerun-if-changed=win/gha.manifest");
    println!("cargo:rerun-if-changed=win/gha.rc");
    println!("cargo:rerun-if-changed=win/gha.ico");
    for key in [
        "CARGO_PKG_VERSION",
        "CARGO_PKG_VERSION_MAJOR",
        "CARGO_PKG_VERSION_MINOR",
        "CARGO_PKG_VERSION_PATCH",
    ] {
        println!("cargo:rerun-if-env-changed={key}");
    }

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    if std::env::var("PROFILE").as_deref() != Ok("release") {
        println!("cargo:warning=debug build: Windows manifest not embedded (no UAC prompt)");
        return;
    }

    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let object = out_dir.join("gha_resources.o");
    let include = manifest_dir.join("win");

    let script = match write_resource_script(&include.join("gha.rc"), &out_dir) {
        Ok(path) => path,
        Err(error) => fail(&format!("cannot generate the resource script: {error}")),
    };

    let is_msvc = std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");

    let (tool, args): (String, Vec<String>) = if is_msvc {
        // rc.exe ships with the Windows SDK that every GitHub windows-* runner
        // installs alongside Visual Studio.
        let rc = find_sdk_rc().unwrap_or_else(|| "rc.exe".to_string());
        (
            rc,
            vec![
                "/I".to_string(),
                include.to_string_lossy().into_owned(),
                "/Fo".to_string(),
                object.to_string_lossy().into_owned(),
                script.to_string_lossy().into_owned(),
            ],
        )
    } else {
        let tool = std::env::var("WINDRES").unwrap_or_else(|_| {
            let target = std::env::var("TARGET").unwrap_or_default();
            if target.contains("windows-gnu") {
                "x86_64-w64-mingw32-windres".to_string()
            } else {
                "windres".to_string()
            }
        });
        (
            tool,
            vec![
                "-I".to_string(),
                include.to_string_lossy().into_owned(),
                script.to_string_lossy().into_owned(),
                "-O".to_string(),
                "coff".to_string(),
                "-o".to_string(),
                object.to_string_lossy().into_owned(),
            ],
        )
    };

    let status = Command::new(&tool)
        .args(&args)
        // The script references "gha.manifest" and "gha.ico" by relative path.
        // The generated copy lives in OUT_DIR, so run the compiler from win\ to
        // keep those resolvable without baking absolute paths into the script.
        .current_dir(&include)
        .status();

    match status {
        Ok(status) if status.success() => {
            if let Err(error) = verify_product_name(&object) {
                fail(&format!(
                    "{error}; the resource strings were decoded with the wrong code page"
                ));
            }
            println!("cargo:rustc-link-arg={}", object.display());
        }
        // Defect #15: a release Windows build without the manifest silently
        // loses the UAC prompt, so a failure here is a hard error, not a
        // warning that leaves a broken binary behind.
        Ok(status) => fail(&format!(
            "{tool} failed with {status}; the manifest must be embedded in release builds"
        )),
        Err(error) => fail(&format!(
            "{tool} not available ({error}); the manifest must be embedded in release builds"
        )),
    }
}

/// Writes `win/gha.rc` plus a generated header into `OUT_DIR` and returns it.
///
/// The header re-states `#pragma code_page(65001)` and defines the version
/// macros from `Cargo.toml`, so the resource version follows the crate version
/// automatically. Reading the script as UTF-8 is intentional: an ANSI-encoded
/// script fails here instead of producing mojibake in the binary.
fn write_resource_script(source: &Path, out_dir: &Path) -> std::io::Result<PathBuf> {
    let text = std::fs::read_to_string(source)?;
    let (major, minor, patch, version) = package_version();
    let header = format!(
        "// Generated by build.rs from win/gha.rc -- do not edit.\n\
         #pragma code_page(65001)\n\
         #define GHA_VERSION_MAJOR {major}\n\
         #define GHA_VERSION_MINOR {minor}\n\
         #define GHA_VERSION_PATCH {patch}\n\
         #define GHA_VERSION_STR \"{version}\"\n"
    );
    let path = out_dir.join("gha.rc");
    std::fs::write(&path, header + &text)?;
    Ok(path)
}

/// Reads the crate version as `(major, minor, patch, "major.minor.patch")`.
///
/// Cargo exposes the components separately, so no parsing of the dotted string
/// is needed; the fallbacks only matter when the script is run outside cargo.
fn package_version() -> (String, String, String, String) {
    let component = |name: &str| std::env::var(name).unwrap_or_else(|_| "0".to_string());
    let major = component("CARGO_PKG_VERSION_MAJOR");
    let minor = component("CARGO_PKG_VERSION_MINOR");
    let patch = component("CARGO_PKG_VERSION_PATCH");
    let version =
        std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| format!("{major}.{minor}.{patch}"));
    (major, minor, patch, version)
}

/// Confirms the compiled resource really carries `PRODUCT_NAME` as UTF-16.
///
/// Covers both outputs: `windres` emits a COFF object, `rc.exe` a `.res`, and
/// both store `StringFileInfo` values in UTF-16LE. A code page mismatch shortens
/// the string (bytes get paired up as wide characters), so an exact byte match
/// is a sharp test.
fn verify_product_name(object: &Path) -> Result<(), String> {
    let bytes = std::fs::read(object)
        .map_err(|error| format!("cannot read {}: {error}", object.display()))?;
    let needle: Vec<u8> = PRODUCT_NAME
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    if bytes.windows(needle.len()).any(|window| window == needle) {
        Ok(())
    } else {
        Err(format!(
            "{} does not contain the product name as UTF-16",
            object.display()
        ))
    }
}

/// Reports a build-stopping error in the form cargo renders nicely.
fn fail(message: &str) -> ! {
    println!("cargo:error={message}");
    std::process::exit(1);
}

/// Locates the Windows SDK resource compiler `rc.exe` without PATH.
///
/// `rc.exe` is not always on PATH even when the SDK is installed; the usual
/// locations are `Windows Kits\10\bin\<version>\x64\rc.exe`. Highest SDK
/// version wins (newer SDKs keep the tool compatible).
fn find_sdk_rc() -> Option<String> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(x86) = env_kit_root("ProgramFiles(x86)") {
        roots.push(
            PathBuf::from(x86)
                .join("Windows Kits")
                .join("10")
                .join("bin"),
        );
    }
    if let Some(x64) = env_kit_root("ProgramFiles") {
        roots.push(
            PathBuf::from(x64)
                .join("Windows Kits")
                .join("10")
                .join("bin"),
        );
    }

    let mut candidates: Vec<(String, PathBuf)> = Vec::new();
    for root in roots {
        let Ok(entries) = std::fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            // SDK layout: bin\<SDK version>\<arch>\rc.exe
            if let Some(version) = path.file_name().and_then(|n| n.to_str()) {
                if version.chars().all(|c| c.is_ascii_digit() || c == '.') {
                    let rc = path.join("x64").join("rc.exe");
                    if rc.is_file() {
                        candidates.push((version.to_string(), rc));
                    }
                }
            }
        }
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0));
    candidates
        .first()
        .map(|(_, rc)| rc.to_string_lossy().into_owned())
}

fn env_kit_root(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}
