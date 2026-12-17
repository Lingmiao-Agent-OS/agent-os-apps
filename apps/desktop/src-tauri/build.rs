fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        link_employee_crypto();
    }
    tauri_build::build()
}

// Use the platform CryptoKit API for a file-backed Secure Enclave key. Compile
// into the host binary so no helper process or separately signed dylib is needed.
fn link_employee_crypto() {
    use std::{env, path::PathBuf, process::Command};
    let source = "src/catalog/account/store/EmployeeSession.swift";
    println!("cargo:rerun-if-changed={source}");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let arch = match env::var("CARGO_CFG_TARGET_ARCH").unwrap().as_str() {
        "aarch64" => "arm64",
        "x86_64" => "x86_64",
        _ => panic!("unsupported macOS architecture"),
    };
    let sdk = Command::new("xcrun")
        .args(["--sdk", "macosx", "--show-sdk-path"])
        .output()
        .unwrap();
    assert!(sdk.status.success(), "macOS SDK required");
    let sdk = String::from_utf8(sdk.stdout).unwrap();
    let sdk = sdk.trim();
    let result = Command::new("xcrun")
        .args([
            "--sdk",
            "macosx",
            "swiftc",
            "-target",
            &format!("{arch}-apple-macosx11.0"),
            "-sdk",
            sdk,
            "-parse-as-library",
            "-O",
            "-emit-library",
            "-static",
            "-module-name",
            "EmployeeSession",
            source,
            "-o",
        ])
        .arg(out.join("libEmployeeSession.a"))
        .status()
        .expect("swiftc is required for macOS");
    assert!(
        result.success(),
        "failed to compile employee session encryption"
    );
    // Swift autolinks compatibility libraries from the active Xcode toolchain.
    let compiler = Command::new("xcrun")
        .args(["--find", "swiftc"])
        .output()
        .unwrap();
    assert!(compiler.status.success(), "swiftc not found");
    let compiler = String::from_utf8(compiler.stdout).unwrap();
    let swift_libs = std::path::Path::new(compiler.trim())
        .parent()
        .unwrap()
        .join("../lib/swift/macosx");
    println!("cargo:rustc-link-search=native={}", swift_libs.display());
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-search=native={sdk}/usr/lib/swift");
    println!("cargo:rustc-link-search=native=/usr/lib/swift");
    println!("cargo:rustc-link-lib=static=EmployeeSession");
    println!("cargo:rustc-link-lib=framework=CryptoKit");
    println!("cargo:rustc-link-lib=framework=Security");
    println!("cargo:rustc-link-lib=framework=Foundation");
    println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
}
