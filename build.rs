fn main() {
    println!("cargo:rerun-if-changed=assets/app_icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let ico_path = std::path::Path::new("assets/app_icon.ico");
        if ico_path.exists() {
            let mut res = winresource::WindowsResource::new();
            res.set_icon("assets/app_icon.ico");
            if let Err(e) = res.compile() {
                println!("cargo:warning=Failed to embed Windows icon resource: {}", e);
            }
        }
    }
}
