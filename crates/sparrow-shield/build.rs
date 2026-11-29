use std::env;

fn main() {
    if env::var_os("CARGO_FEATURE_LOOPBACK_UPDATE").is_some() {
        println!("cargo:rerun-if-env-changed=SPARROW_LOOPBACK_UPDATE_BASE_URL");
        let base = env::var("SPARROW_LOOPBACK_UPDATE_BASE_URL").unwrap_or_default();
        println!("cargo:rustc-env=SPARROW_LOOPBACK_UPDATE_BASE_URL={base}");
    }
}
