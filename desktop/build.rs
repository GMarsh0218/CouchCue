fn main() {
    #[cfg(target_os = "windows")]
    {
        if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
            // Match macOS/Linux 8 MiB main-thread stack so debug UI trees never overflow the 1 MiB MSVC default.
            println!("cargo:rustc-link-arg=/STACK:8388608");
        }
        println!("cargo:rerun-if-changed=../public/couch-cue.ico");
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../public/couch-cue.ico");
        res.set("ProductName", "Couch Cue");
        res.set("FileDescription", "Couch Cue native desktop app");
        res.set("OriginalFilename", "Couch Cue.exe");
        if let Err(err) = res.compile() {
            println!("cargo:warning=Could not embed Windows icon resource: {err}");
        }
    }
}
