fn main() {
    println!("cargo:rerun-if-changed=assets/explore.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon("assets/explore.ico")
            .set("ProductName", "Explore")
            .set("FileDescription", "Explore — File manager")
            .compile()
            .expect("failed to compile the Windows icon resource");
    }
}
