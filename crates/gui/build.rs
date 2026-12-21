//! Gives the Windows executable its icon, version details and manifest.

#[path = "src/icon.rs"]
mod icon;

const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <!-- Windows 10 and 11 -->
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2, PerMonitor</dpiAwareness>
    </windowsSettings>
  </application>
</assembly>
"#;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/icon.rs");
    println!("cargo:rerun-if-env-changed=DODPI_BUILT_IN_SERVICE");
    println!("cargo:rustc-check-cfg=cfg(built_in_service)");
    if let Ok(service) = std::env::var("DODPI_BUILT_IN_SERVICE") {
        println!("cargo:rustc-cfg=built_in_service");
        println!("cargo:rerun-if-changed={service}");
    }
    if std::env::var("CARGO_CFG_TARGET_OS")? != "windows" {
        return Ok(());
    }

    let mut icons = ico::IconDir::new(ico::ResourceType::Icon);
    for size in [16, 20, 24, 32, 40, 48, 64, 256] {
        let image = ico::IconImage::from_rgba_data(size, size, icon::rgba(size));
        icons.add_entry(ico::IconDirEntry::encode(&image)?);
    }
    let path = std::path::Path::new(&std::env::var("OUT_DIR")?).join("icon.ico");
    icons.write(std::fs::File::create(&path)?)?;

    winresource::WindowsResource::new()
        .set_icon(&path.to_string_lossy())
        .set_manifest(MANIFEST)
        .set("ProductName", "DODPI")
        .set("FileDescription", "DODPI")
        .set("OriginalFilename", "dodpi.exe")
        .compile_for("dodpi")?;
    Ok(())
}
