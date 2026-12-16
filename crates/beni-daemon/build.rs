use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=native/macos_asr.swift");
    println!("cargo:rustc-check-cfg=cfg(has_macos_cli_asr)");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos")
        || env::var_os("CARGO_FEATURE_DESKTOP_DSH").is_none()
    {
        return;
    }
    let target = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64-apple-macosx15.0",
        Ok("x86_64") => "x86_64-apple-macosx15.0",
        _ => return,
    };
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("beni-macos-asr");
    let built = Command::new("xcrun")
        .args([
            "--sdk",
            "macosx",
            "swiftc",
            "-parse-as-library",
            "-O",
            "-target",
            target,
        ])
        .arg("native/macos_asr.swift")
        .arg("-o")
        .arg(output)
        .output();
    if built.is_ok_and(|result| result.status.success()) {
        println!("cargo:rustc-cfg=has_macos_cli_asr");
    } else {
        println!(
            "cargo:warning=Optional on-device CLI ASR unavailable (requires the macOS 26 Swift SDK)"
        );
    }
}
