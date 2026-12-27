//! Tells the program for which platform it was built, because an update has to load the archive for the same one.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let target = std::env::var("TARGET").expect("Cargo sets TARGET");
    println!("cargo:rustc-env=PERSUADER_SERVER_TARGET={target}");
}
