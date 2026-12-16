use std::env;

fn main() {
    if env::var_os("CARGO_FEATURE_LOOPBACK_UPDATE").is_some() {
        println!("cargo:rerun-if-env-changed=SPARROW_LOOPBACK_UPDATE_BASE_URL");
        let base = env::var_os("SPARROW_LOOPBACK_UPDATE_BASE_URL")
            .and_then(|value| value.into_string().ok())
            .unwrap_or_default();
        println!("cargo:rustc-env=SPARROW_LOOPBACK_UPDATE_BASE_URL={base}");
    }
}
