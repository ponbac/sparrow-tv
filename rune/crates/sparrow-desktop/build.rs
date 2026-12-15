use std::{error::Error, fs};

fn main() -> Result<(), Box<dyn Error>> {
    const MANIFEST: &str = "../../../app/package.json";
    println!("cargo:rerun-if-changed={MANIFEST}");
    let package: serde_json::Value = serde_json::from_slice(&fs::read(MANIFEST)?)?;
    let version = package["version"]
        .as_str()
        .ok_or("app/package.json has no version")?;
    println!("cargo:rustc-env=SPARROW_PRODUCT_VERSION={version}");
    Ok(())
}
