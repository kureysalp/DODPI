fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        // This program runs as administrator from wherever it was unpacked.
        // Load its libraries from System32 only, never from that folder.
        println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
        // One function there is really in cryptbase.dll, and the flag does not
        // cover such a detour while the program is being loaded. Later it does.
        println!("cargo:rustc-link-arg-bins=/DELAYLOAD:advapi32.dll");
        println!("cargo:rustc-link-arg-bins=delayimp.lib");
    }
}
