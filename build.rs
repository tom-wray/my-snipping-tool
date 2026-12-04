// Embeds the icon, the application manifest and version info into Snip.exe.
// The version comes from Cargo.toml, so releasing only needs that one number changed.
// Resource compilation needs the Windows SDK, so it only happens when building on Windows.

fn main() {
    println!("cargo:rerun-if-changed=assets/app.manifest");
    println!("cargo:rerun-if-changed=assets/snip.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") || !cfg!(windows) {
        return;
    }
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap().replace('\\', "\\\\");
    let ver = |k: &str| std::env::var(k).unwrap();
    let (major, minor, patch) = (ver("CARGO_PKG_VERSION_MAJOR"), ver("CARGO_PKG_VERSION_MINOR"), ver("CARGO_PKG_VERSION_PATCH"));
    let version = ver("CARGO_PKG_VERSION");
    let rc = format!(
        r#"#define RT_MANIFEST 24
1 ICON "{dir}\\assets\\snip.ico"
1 RT_MANIFEST "{dir}\\assets\\app.manifest"

1 VERSIONINFO
FILEVERSION {major},{minor},{patch},0
PRODUCTVERSION {major},{minor},{patch},0
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "CompanyName", "Tom Wray"
      VALUE "FileDescription", "Snip screenshot tool"
      VALUE "ProductName", "Snip"
      VALUE "FileVersion", "{version}"
      VALUE "ProductVersion", "{version}"
      VALUE "InternalName", "Snip"
      VALUE "OriginalFilename", "Snip.exe"
      VALUE "LegalCopyright", "Copyright (c) 2026 Tom Wray. MIT License."
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    );
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("app.rc");
    std::fs::write(&out, rc).unwrap();
    embed_resource::compile(&out, embed_resource::NONE).manifest_required().unwrap();
}
