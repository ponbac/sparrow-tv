fn main() {
    // dx resolves patches against the original executable, including Rust
    // standard library symbols that the original view may not call.
    #[cfg(feature = "hot")]
    println!("cargo:rustc-link-arg=-Wl,--no-gc-sections");
}
