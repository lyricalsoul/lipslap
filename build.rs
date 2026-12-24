//! Builds our C files. Needs `libx264-dev` and `libavformat-dev`.
fn main() {
    let mut build = cc::Build::new();
    for library in ["x264", "libavformat"] {
        let found = pkg_config::probe_library(library).unwrap_or_else(|e| panic!("{library} with its headers is required: {e}"));
        build.includes(&found.include_paths);
    }
    for file in ["src/generator/x264.c", "src/generator/mp4.c"] {
        build.file(file);
        println!("cargo:rerun-if-changed={file}");
    }
    build.warnings(true).compile("lipslap_video");
    // has to come after our static lib, the linker resolves symbols left to right
    for library in ["x264", "avformat", "avcodec", "avutil"] {
        println!("cargo:rustc-link-lib={library}");
    }
}
