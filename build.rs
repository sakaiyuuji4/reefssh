fn main() {
    println!("cargo:rerun-if-changed=ui/app.ico");
    println!("cargo:rerun-if-changed=ui/windows.rc");
    if std::env::var("TARGET").unwrap().ends_with("windows-gnu") {
        let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("icon.o");
        let ok = std::process::Command::new("windres")
            .args(["-i", "ui/windows.rc", "-O", "coff", "-o"])
            .arg(&out)
            .status()
            .is_ok_and(|s| s.success());
        if ok {
            println!("cargo:rustc-link-arg={}", out.display());
        } else {
            println!("cargo:warning=windres unavailable, omitting Windows executable icon");
        }
    }
}
