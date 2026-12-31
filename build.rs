use std::{env, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed=Cargo.lock");
    println!("cargo:rerun-if-env-changed=SOURCE_DATE_EPOCH");

    let mut date = Command::new("date");
    date.arg("-u");
    if let Some(epoch) = env::var_os("SOURCE_DATE_EPOCH") {
        let epoch = epoch
            .to_str()
            .and_then(|value| value.parse::<u64>().ok())
            .expect("SOURCE_DATE_EPOCH must be a nonnegative Unix timestamp in seconds");
        date.arg(format!("--date=@{epoch}"));
    }
    let output = date
        .arg("+%Y-%m-%dT%H:%M:%SZ")
        .output()
        .expect("could not run date to determine the build timestamp");
    assert!(
        output.status.success(),
        "could not format the build timestamp: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    let timestamp = std::str::from_utf8(&output.stdout).expect("date returned invalid UTF-8");
    println!("cargo:rustc-env=DRMGREET_BUILD_TIME={}", timestamp.trim());
}
