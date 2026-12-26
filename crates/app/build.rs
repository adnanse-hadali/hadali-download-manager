use std::{env, path::PathBuf, process::Command};

fn main() {
    // The same style everywhere, so the app looks alike on Linux and Windows.
    let config = slint_build::CompilerConfiguration::new().with_style("fluent".into());
    slint_build::compile_with_config("ui/app.slint", config).unwrap();

    // The icon of hdm.exe.
    if env::var("CARGO_CFG_WINDOWS").is_ok() {
        println!("cargo:rerun-if-changed=../../packaging/hdm.ico");
        let object = PathBuf::from(env::var("OUT_DIR").unwrap()).join("icon.o");
        let done = Command::new("x86_64-w64-mingw32-windres").args(["../../packaging/hdm.rc", "-o"]).arg(&object).status();
        if done.is_ok_and(|s| s.success()) {
            println!("cargo:rustc-link-arg-bins={}", object.display());
        } else {
            println!("cargo:warning=hdm.exe is built without its icon");
        }
    }
}
