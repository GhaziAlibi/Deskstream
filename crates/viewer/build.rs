fn main() {
    println!("cargo:rerun-if-changed=build.rs");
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
    if std::env::var("CARGO_CFG_WINDOWS").is_ok() && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu") {
        windows();
    }
}

/// Puts the icon into the program, and the manifest that keeps it from opening a console of its own. It
/// works without them too.
fn windows() {
    let (icon, manifest) = ("../../deploy/windows/deskstream.ico", "deskstream-view.manifest");
    println!("cargo:rerun-if-changed={icon}");
    println!("cargo:rerun-if-changed={manifest}");
    let out = std::env::var("OUT_DIR").unwrap();
    let (rc, o) = (format!("{out}/view.rc"), format!("{out}/view.o"));
    std::fs::write(&rc, format!("1 ICON \"{icon}\"\n1 24 \"{manifest}\"\n")).unwrap();
    let ok = std::process::Command::new("x86_64-w64-mingw32-windres").args([&rc, &o]).status().is_ok_and(|s| s.success());
    if ok {
        println!("cargo:rustc-link-arg-bins={o}");
    } else {
        println!("cargo:warning=no icon and no manifest: x86_64-w64-mingw32-windres did not work");
    }
}
