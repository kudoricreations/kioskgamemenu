fn main() {
    cc::Build::new().file("src/fbdev.c").compile("kiosk_fbdev");
    println!("cargo:rerun-if-changed=src/fbdev.c");
    cc::Build::new().file("src/evdev.c").compile("kiosk_evdev");
    println!("cargo:rerun-if-changed=src/evdev.c");
    // Puts src/kms_format.rs's ioctl in the dynamic symbol table, where shared
    // libraries find it first. Executables export nothing by default.
    println!("cargo:rustc-link-arg-bins=-Wl,--export-dynamic-symbol=ioctl");
    println!("cargo:rerun-if-changed=build.rs");
}
