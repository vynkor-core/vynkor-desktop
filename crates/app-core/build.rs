fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    // The core, rather than the Slint window, owns the CoreAudio capture.
    // Embed its purpose string as well as declaring it in the outer bundle.
    let info = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap())
        .join("../../packaging/macos/CoreInfo.plist");
    println!("cargo:rerun-if-changed={}", info.display());
    println!(
        "cargo:rustc-link-arg-bin=vynkor-desktop=-Wl,-sectcreate,__TEXT,__info_plist,{}",
        info.display()
    );
}
