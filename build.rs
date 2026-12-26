//! Embeds the icon and version information into the executable.

fn main() {
    println!("cargo::rerun-if-changed=assets/openapex.ico");
    println!("cargo::rerun-if-changed=build.rs");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_none() {
        return;
    }
    let mut resource = winresource::WindowsResource::new();
    // GPUI and the tray icon load the icon with ID 1.
    resource.set_icon_with_id("assets/openapex.ico", "1");
    resource.set("ProductName", "OpenApex");
    resource.set("FileDescription", "OpenApex");
    resource.set("LegalCopyright", "MIT OR Apache-2.0");
    if let Err(error) = resource.compile() {
        panic!("cannot embed the icon: {error}");
    }
}
