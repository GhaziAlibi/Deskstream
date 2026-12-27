fn main() {
    println!("cargo:rerun-if-changed=src/decode.c");
    #[cfg(target_os = "linux")]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        let mut cc = cc::Build::new();
        cc.file("src/decode.c").flag("-std=gnu11").flag("-Wall").flag("-Wno-missing-braces");
        for lib in ["libavcodec", "libavutil", "libva"] {
            let found = pkg_config::probe_library(lib)
                .unwrap_or_else(|e| panic!("{lib} development files are needed (Arch: ffmpeg libva; Debian: {lib}-dev)\n{e}"));
            for p in found.include_paths {
                cc.flag("-isystem").flag(p.to_str().unwrap());
            }
        }
        cc.compile("dsdecode");
    }
}
