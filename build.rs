use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=assets/DF.ico");
    println!("cargo:rerun-if-changed=assets/icon.rc");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    println!("cargo:rerun-if-changed=assets/DF-cli.ico");
    println!("cargo:rerun-if-changed=assets/cli.rc");
    for (binary, rc) in [
        ("deformer", "assets/cli.rc"),
        ("deformer-gui", "assets/icon.rc"),
    ] {
        let out = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join(format!("{binary}.res"));
        let status = if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
            Command::new("rc.exe").arg("/fo").arg(&out).arg(rc).status()
        } else {
            Command::new("windres")
                .args(["-O", "coff", rc])
                .arg(&out)
                .status()
        };
        assert!(status.expect("Windows resource compiler").success());
        println!("cargo:rustc-link-arg-bin={binary}={}", out.display());
    }
}
