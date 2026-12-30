use std::{env, path::PathBuf, process::Command};

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("linux") {
        return;
    }
    println!("cargo:rerun-if-changed=android/tailnet");
    println!("cargo:rerun-if-env-changed=GO");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo build directory"));
    let go = env::var_os("GO").unwrap_or_else(|| "go".into());
    let status = Command::new(go)
        .current_dir("android/tailnet")
        .env("CGO_ENABLED", "1")
        .args([
            "build",
            "-mod=readonly",
            "-tags",
            "ts_omit_logtail",
            "-trimpath",
            "-buildmode=c-archive",
            "-o",
        ])
        .arg(out.join("liborbts.a"))
        .arg(".")
        .status()
        .expect("Go is required to build Orb’s Linux transport");
    assert!(status.success(), "Orb’s Linux transport failed to build");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=orbts");
}
