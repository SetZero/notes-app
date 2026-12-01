//! On Windows, puts the app's icon and name into notes.exe, so Explorer,
//! the Start menu and Windows Search show them.

fn main() {
    println!("cargo:rerun-if-changed=assets/notes.ico");
    // Only a Windows host can embed the resources (winresource is a
    // Windows-only build dependency), and only for a Windows target.
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut resource = winresource::WindowsResource::new();
        resource
            .set_icon("assets/notes.ico")
            .set("ProductName", "Notes")
            .set("FileDescription", "Notes")
            .set("CompanyName", "notes.magical.rocks");
        if let Err(error) = resource.compile() {
            panic!("could not embed the icon: {error}");
        }
    }
}
