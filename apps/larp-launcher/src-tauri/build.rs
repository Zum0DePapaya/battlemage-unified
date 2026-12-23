use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    embed_locales();
    limit_imports_to_system32();
    tauri_build::build();
}

/// Restricts static DLL imports to System32 (`LOAD_LIBRARY_SEARCH_SYSTEM32` = `0x800`),
/// preventing mod proxy DLLs (`winmm.dll`, `dxgi.dll`, `d3d12.dll`, `version.dll`) beside
/// the launcher executable from being loaded into the launcher process. Process-local only;
/// child processes (`larp.exe`) keep normal DLL search behavior.
fn limit_imports_to_system32() {
    let target = |key: &str| std::env::var(key).unwrap_or_default();
    if target("CARGO_CFG_TARGET_OS") == "windows" && target("CARGO_CFG_TARGET_ENV") == "msvc" {
        println!("cargo:rustc-link-arg-bin=larp-launcher=/DEPENDENTLOADFLAG:0x800");
    }
}

fn embed_locales() {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let locales_dir = manifest_dir.join("..").join("..").join("..").join("locales");
    println!("cargo:rerun-if-changed={}", locales_dir.display());

    let mut files: Vec<PathBuf> = fs::read_dir(&locales_dir)
        .unwrap_or_else(|e| panic!("failed to read locales dir {}: {e}", locales_dir.display()))
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("json"))
        .collect();
    files.sort();

    assert_eq!(
        files.len(),
        11,
        "expected exactly 11 locale catalogs in {}, found {}",
        locales_dir.display(),
        files.len()
    );

    let mut generated = String::from("pub const CATALOGS: &[(&str, &str)] = &[\n");
    for path in &files {
        println!("cargo:rerun-if-changed={}", path.display());
        let text = fs::read_to_string(path)
            .unwrap_or_else(|e| panic!("locale {} is not valid UTF-8: {e}", path.display()));
        let parsed: serde_json::Value = serde_json::from_str(&text)
            .unwrap_or_else(|e| panic!("locale {} is not valid JSON: {e}", path.display()));
        let tag = parsed
            .get("tag")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| panic!("locale {} missing non-empty string 'tag'", path.display()));
        assert!(
            parsed.get("messages").and_then(|v| v.as_object()).is_some(),
            "locale {} missing 'messages' object",
            path.display()
        );
        generated.push_str(&format!("    ({tag:?}, {text:?}),\n"));
    }
    generated.push_str("];\n");

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let dest = Path::new(&out_dir).join("embedded_locales.rs");
    fs::write(&dest, generated)
        .unwrap_or_else(|e| panic!("failed to write {}: {e}", dest.display()));
}
