fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    #[cfg(target_os = "windows")]
    windows();
}

#[cfg(target_os = "windows")]
fn windows() {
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
