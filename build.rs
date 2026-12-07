// Compiles res/accountswitcher.rc (icon, manifest, and version information from Cargo.toml) with
// the Windows SDK's rc.exe and links it into the tray app. Without rc.exe on PATH (load
// scripts/env.ps1) the build continues without them, and such a build can't be updated.
use std::path::PathBuf;
use std::process::Command;

fn main() {
    for f in ["res/accountswitcher.rc", "res/accountswitcher.ico", "res/app.manifest", "Cargo.toml"] {
        println!("cargo:rerun-if-changed={f}");
    }
    // The DLLs the app links to load from System32 only, never from the folder it was downloaded to.
    println!("cargo:rustc-link-arg-bin=accountswitcher=/DEPENDENTLOADFLAG:0x800");
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let version = std::env::var("CARGO_PKG_VERSION").expect("CARGO_PKG_VERSION");
    let parts: Vec<u16> = version.split('.').map(|p| p.parse().expect("MAJOR.MINOR.PATCH")).collect();
    let [major, minor, patch] = parts[..] else { panic!("the version must be MAJOR.MINOR.PATCH") };
    let info = format!(
        r#"1 VERSIONINFO
FILEVERSION {major},{minor},{patch},0
PRODUCTVERSION {major},{minor},{patch},0
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904b0"
        BEGIN
            VALUE "FileDescription", "AccountSwitcher"
            VALUE "FileVersion", "{version}"
            VALUE "InternalName", "accountswitcher"
            VALUE "OriginalFilename", "accountswitcher.exe"
            VALUE "ProductName", "AccountSwitcher"
            VALUE "ProductVersion", "{version}"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x409, 1200
    END
END
"#
    );
    std::fs::write(out_dir.join("version.rc"), info).expect("write version.rc");
    let out = out_dir.join("accountswitcher.res");
    let ok = Command::new("rc.exe")
        .args(["/nologo", "/i"])
        .arg(&out_dir)
        .arg("/fo")
        .arg(&out)
        .arg("res/accountswitcher.rc")
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if ok {
        println!("cargo:rustc-link-arg-bin=accountswitcher={}", out.display());
    } else {
        println!(
            "cargo:warning=rc.exe not found or failed: accountswitcher.exe is built without its icon and manifest"
        );
    }

    // The tests' stand-in names Deceive as its product, as the real Deceive.exe does, because the
    // app only accepts a program that does. The other roles it plays never read it.
    let fake_info = r#"1 VERSIONINFO
FILEVERSION 1,18,0,0
PRODUCTVERSION 1,18,0,0
FILEOS 0x40004L
FILETYPE 0x1L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "000004b0"
        BEGIN
            VALUE "FileDescription", "Test stand-in"
            VALUE "ProductName", "Deceive"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0, 1200
    END
END
"#;
    let fake_rc = out_dir.join("fakeriot.rc");
    std::fs::write(&fake_rc, fake_info).expect("write fakeriot.rc");
    let fake_res = out_dir.join("fakeriot.res");
    let fake_ok = Command::new("rc.exe")
        .args(["/nologo", "/fo"])
        .arg(&fake_res)
        .arg(&fake_rc)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if fake_ok {
        println!("cargo:rustc-link-arg-bin=fakeriot={}", fake_res.display());
    }
}
