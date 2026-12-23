//! Builds x264.c. Needs `libx264-dev`.
fn main() {
    let x264 = pkg_config::probe_library("x264").expect("libx264 with its headers is required");
    cc::Build::new().file("src/generator/x264.c").includes(&x264.include_paths).warnings(true).compile("lipslap_x264");
    // has to come after our static lib, the linker resolves symbols left to right
    println!("cargo:rustc-link-lib=x264");
    println!("cargo:rerun-if-changed=src/generator/x264.c");
}
