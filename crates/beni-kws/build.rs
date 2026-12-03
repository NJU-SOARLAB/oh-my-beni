use std::env;
use std::path::PathBuf;

fn main() {
    println!("cargo::rustc-check-cfg=cfg(has_sherpa_onnx)");
    println!("cargo:rerun-if-env-changed=SHERPA_ONNX_DEPS_DIR");
    println!("cargo:rerun-if-env-changed=BENI_DISABLE_SHERPA_KWS");

    if env::var("BENI_DISABLE_SHERPA_KWS").as_deref() == Ok("1") {
        return;
    }

    let target = env::var("TARGET").unwrap_or_default();
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if !matches!(target_os.as_str(), "macos" | "ios") {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let workspace_root = manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .unwrap_or(&manifest_dir)
        .to_path_buf();

    let deps_dir = env::var("SHERPA_ONNX_DEPS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| workspace_root.join("target").join("sherpa-deps"));

    let (sherpa_fw_dir, ort_fw_dir) = if target_os == "macos" {
        (
            deps_dir.join("macos-xcfw/sherpa-onnx.xcframework/macos-arm64_x86_64"),
            deps_dir.join("ort-macos-xcfw/onnxruntime.xcframework/macos-arm64_x86_64"),
        )
    } else if target.contains("sim") {
        (
            deps_dir.join("ios-xcfw/sherpa-onnx.xcframework/ios-arm64_x86_64-simulator"),
            deps_dir.join("ort-ios-xcfw/onnxruntime.xcframework/ios-arm64_x86_64-simulator"),
        )
    } else {
        (
            deps_dir.join("ios-xcfw/sherpa-onnx.xcframework/ios-arm64"),
            deps_dir.join("ort-ios-xcfw/onnxruntime.xcframework/ios-arm64"),
        )
    };

    let sherpa_present = sherpa_fw_dir.join("SherpaOnnxC.framework").exists();
    let ort_present = ort_fw_dir.join("onnxruntime.framework").exists();
    if !sherpa_present || !ort_present {
        println!(
            "cargo:warning=beni-kws: Sherpa-ONNX/ONNXRuntime static frameworks not found under {} for target {}; compiling with fallback stub (run scripts/fetch_sherpa_kws.sh to enable native KWS + Silero VAD)",
            deps_dir.display(),
            target
        );
        return;
    }

    println!("cargo:rustc-cfg=has_sherpa_onnx");
    println!(
        "cargo:rustc-link-search=framework={}",
        sherpa_fw_dir.display()
    );
    println!("cargo:rustc-link-search=framework={}", ort_fw_dir.display());
    println!("cargo:rustc-link-lib=framework=SherpaOnnxC");
    println!("cargo:rustc-link-lib=framework=onnxruntime");
    println!("cargo:rustc-link-lib=c++");
    println!("cargo:rustc-link-lib=framework=Foundation");
    println!("cargo:rustc-link-lib=framework=CoreML");
    println!("cargo:rustc-link-lib=framework=Accelerate");
}
