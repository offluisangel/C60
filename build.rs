fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    const ICON: &str = "assets/icono.ico";
    println!("cargo:rerun-if-changed={ICON}");

    winresource::WindowsResource::new()
        .set_icon(ICON)
        .compile()
        .expect("failed to embed the C60 Windows executable icon");
}
