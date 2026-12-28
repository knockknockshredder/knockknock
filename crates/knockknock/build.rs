fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    #[cfg(target_os = "windows")]
    windows();
}

#[cfg(target_os = "windows")]
fn windows() {
    // The portable app runs from folders that other programs can write to. The
    // libraries it is linked with come only from System32 (0x800), never from
    // beside the .exe, which matters most when it runs as administrator.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
    }
    println!("cargo:rerun-if-changed=icons/icon.ico");
    let mut resource = winresource::WindowsResource::new();
    resource.set_icon("icons/icon.ico");
    resource.set("ProductName", "KnockKnock Shredder");
    resource.set("FileDescription", "KnockKnock Shredder");
    resource.set("CompanyName", "KnockKnock Contributors");
    resource.set("OriginalFilename", "KnockKnock-Shredder.exe");
    resource
        .compile()
        .unwrap_or_else(|error| panic!("failed to embed Windows resources: {error}"));
}
