//! Packs the two finished programs into the installer.
use std::path::PathBuf;

fn main() {
    let from = |var: &str, usual: &str| {
        println!("cargo:rerun-if-env-changed={var}");
        let p = std::env::var_os(var).map_or(PathBuf::from(usual), PathBuf::from);
        println!("cargo:rerun-if-changed={}", p.display());
        std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}. Build the notch and the voice program first, see build.ps1", p.display()))
    };
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let mut sizes = vec![];
    for (name, b) in [("notch.z", from("NOTCH_EXE", "../target/release/notch.exe")), ("voice.z", from("NOTCH_VOICE_EXE", "../voice/target/release/notch-voice.exe"))] {
        std::fs::write(out.join(name), miniz_oxide::deflate::compress_to_vec(&b, 10)).unwrap();
        sizes.push(b.len());
    }
    std::fs::write(out.join("sizes.rs"), format!("[{}, {}]", sizes[0], sizes[1])).unwrap();
    println!("cargo:rerun-if-changed=../assets/notch.ico");
    let mut r = winresource::WindowsResource::new();
    r.set_icon("../assets/notch.ico");
    r.set("ProductName", "Notch");
    r.set("FileDescription", "Notch Setup");
    // Never asks for an administrator: everything it does stays in your own account.
    r.set_manifest(r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
<trustInfo xmlns="urn:schemas-microsoft-com:asm.v3"><security><requestedPrivileges><requestedExecutionLevel level="asInvoker" uiAccess="false"/></requestedPrivileges></security></trustInfo>
<compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1"><application><supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/></application></compatibility>
<application xmlns="urn:schemas-microsoft-com:asm.v3"><windowsSettings><longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware></windowsSettings></application>
</assembly>"#);
    r.compile().unwrap();
}
