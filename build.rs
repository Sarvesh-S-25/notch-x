fn main() {
    println!("cargo:rerun-if-changed=assets/notch.ico");
    if std::path::Path::new("assets/notch.ico").exists() {
        let mut r = winresource::WindowsResource::new();
        r.set_icon("assets/notch.ico");
        r.set("ProductName", "Notch");
        // Layered child windows, which the moving wallpaper is, need a program that says it knows Windows 8 and up.
        r.set_manifest(r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
<compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1"><application><supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/></application></compatibility>
<application xmlns="urn:schemas-microsoft-com:asm.v3"><windowsSettings><longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware></windowsSettings></application>
</assembly>"#);
        r.set("FileDescription", "Notch");
        let _ = r.compile();
    }
}
