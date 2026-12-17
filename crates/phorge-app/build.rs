//! Windows: embeds the icon and version info in phorge.exe, so Explorer,
//! the taskbar, shortcuts and Task Manager show the Phorge logo and name.

fn main() {
    println!("cargo:rerun-if-changed=../../packaging/windows/phorge.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut res = winresource::WindowsResource::new();
    res.set_icon("../../packaging/windows/phorge.ico")
        .set("FileDescription", "Phorge")
        .set("ProductName", "Phorge")
        .set("OriginalFilename", "phorge.exe")
        .set("LegalCopyright", "MIT licence");
    // A missing resource compiler must not break the build: the exe then
    // just has the default icon.
    if let Err(e) = res.compile() {
        println!("cargo:warning=no icon embedded in phorge.exe: {e}");
    }
}
