fn main() {
    println!("cargo:rerun-if-changed=src/gamepad_native.m");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    cc::Build::new()
        .file("src/gamepad_native.m")
        .flag("-fobjc-arc")
        .flag("-fblocks")
        .compile("piulink_gamepad_bridge");
    for framework in ["Foundation", "CoreFoundation", "IOKit", "Security"] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
}
