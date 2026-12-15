use std::{env, fs, path::Path};

fn main() {
    let manifest_dir = env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is set");
    // Rune's hot-reload mirror contains only Cargo packages.
    println!("cargo:rerun-if-env-changed=SPARROW_DEV_PACKAGE_JSON");
    let package_json = env::var_os("SPARROW_DEV_PACKAGE_JSON")
        .filter(|_| env::var("PROFILE").as_deref() == Ok("debug"))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| Path::new(&manifest_dir).join("../../app/package.json"));
    println!("cargo:rerun-if-changed={}", package_json.display());

    let profile = env::var("PROFILE").unwrap_or_default();
    let loopback_feature = env::var_os("CARGO_FEATURE_LOOPBACK_UPDATE").is_some();
    println!("cargo:rerun-if-env-changed=SPARROW_LOOPBACK_PRODUCT_VERSION");
    let version_override = env::var("SPARROW_LOOPBACK_PRODUCT_VERSION")
        .ok()
        .filter(|v| !v.is_empty());

    if profile == "release" {
        assert!(
            !loopback_feature,
            "loopback-update feature is forbidden in release builds of sparrow-desktop"
        );
        assert!(
            version_override.is_none(),
            "SPARROW_LOOPBACK_PRODUCT_VERSION is forbidden in release builds of sparrow-desktop"
        );
    }

    let version = if loopback_feature {
        version_override.unwrap_or_else(|| read_package_version(&package_json))
    } else {
        read_package_version(&package_json)
    };

    assert!(
        is_valid_semver(&version),
        "app/package.json must contain a valid Zippa SemVer, found {version:?}"
    );
    println!("cargo:rustc-env=SPARROW_PRODUCT_VERSION={version}");
}

fn read_package_version(path: &Path) -> String {
    let contents = fs::read_to_string(path).expect("failed to read app/package.json");
    let parsed: serde_json::Value =
        serde_json::from_str(&contents).expect("app/package.json must be valid JSON");
    parsed
        .get("version")
        .and_then(serde_json::Value::as_str)
        .expect("app/package.json is missing a top-level string \"version\" field")
        .to_owned()
}

fn is_valid_semver(input: &str) -> bool {
    let mut parts = input.split('.');
    let (Some(a), Some(b), Some(c), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    let parse = |part: &str| -> Option<u16> {
        if part.is_empty() || part.len() > 3 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        if part.len() > 1 && part.starts_with('0') {
            return None;
        }
        part.parse::<u16>().ok().filter(|&v| v <= 999)
    };
    matches!((parse(a), parse(b), parse(c)), (Some(ma), Some(mi), Some(pa)) if ma + mi + pa > 0)
}
