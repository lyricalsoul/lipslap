//! Compiles the small C file that talks to libx264 (`libx264-dev` to build).
fn main() {
    let x264 = pkg_config::probe_library("x264").expect("libx264 with its headers is required");
    cc::Build::new().file("src/generator/x264.c").includes(&x264.include_paths).warnings(true).compile("lipslap_x264");
    // again, after the static library that needs it: the linker resolves names left to right.
    println!("cargo:rustc-link-lib=x264");
    println!("cargo:rerun-if-changed=src/generator/x264.c");
}
