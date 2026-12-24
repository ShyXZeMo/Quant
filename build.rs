use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=deploy/windows/quantxzemo.ico");
    println!("cargo:rerun-if-changed=deploy/windows/icon.rc");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let msvc = env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    let icon = out.join(if msvc { "icon.res" } else { "icon.o" });
    let mut command = if msvc {
        let mut rc = Command::new("rc.exe");
        rc.args(["/nologo", "/fo"])
            .arg(&icon)
            .arg("deploy/windows/icon.rc");
        rc
    } else {
        let mut rc = Command::new(env::var_os("WINDRES").unwrap_or_else(|| "windres".into()));
        rc.args(["-O", "coff", "deploy/windows/icon.rc"]).arg(&icon);
        rc
    };
    match command.status() {
        Ok(status) if status.success() => {
            println!("cargo:rustc-link-arg-bin=quantxzemo={}", icon.display())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => println!(
            "cargo:warning=Windows resource compiler unavailable, skipping executable icon"
        ),
        _ => panic!("Windows icon compilation failed"),
    }
}
