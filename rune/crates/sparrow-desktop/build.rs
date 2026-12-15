fn main() {
    const MANIFEST: &str = "../../../app/package.json";
    println!("cargo:rerun-if-changed={MANIFEST}");
    let package: serde_json::Value =
        serde_json::from_slice(&std::fs::read(MANIFEST).unwrap()).unwrap();
    println!(
        "cargo:rustc-env=SPARROW_PRODUCT_VERSION={}",
        package["version"].as_str().unwrap()
    );
}
