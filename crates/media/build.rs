fn main() {
    println!("cargo:rerun-if-changed=src/linux.c");
    println!("cargo:rerun-if-changed=src/kms.c");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("linux") {
        return;
    }
    let mut cc = cc::Build::new();
    cc.file("src/linux.c").file("src/kms.c").flag("-std=gnu11").flag("-Wall").flag("-Wno-missing-braces").flag("-Wno-unused-parameter");
    for lib in ["libavcodec", "libavfilter", "libavutil", "libswscale", "libpipewire-0.3", "libdrm"] {
        let found = pkg_config::probe_library(lib).unwrap_or_else(|e| {
            panic!("{lib} development files are needed (Arch: ffmpeg pipewire; Debian: lib{}-dev)\n{e}", lib.trim_start_matches("lib"))
        });
        // System headers trip warnings that are not ours to fix.
        for p in found.include_paths {
            cc.flag("-isystem").flag(p.to_str().unwrap());
        }
    }
    cc.compile("dslinux");
}
