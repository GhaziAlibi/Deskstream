//! Puts the icon into the program for Windows.

use std::{env, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // Only where the tool for it is known, as in the releases. It works without the icon too.
    if env::var("CARGO_CFG_WINDOWS").is_err() || env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("gnu") {
        return;
    }
    let icon = "../../deploy/windows/deskstream.ico";
    println!("cargo:rerun-if-changed={icon}");
    let out = env::var("OUT_DIR").unwrap();
    let (rc, o) = (format!("{out}/icon.rc"), format!("{out}/icon.o"));
    std::fs::write(&rc, format!("1 ICON \"{icon}\"\n")).unwrap();
    let ok = Command::new("x86_64-w64-mingw32-windres").args([&rc, &o]).status().is_ok_and(|s| s.success());
    if ok {
        println!("cargo:rustc-link-arg-bins={o}");
    } else {
        println!("cargo:warning=no icon: x86_64-w64-mingw32-windres did not work");
    }
}
