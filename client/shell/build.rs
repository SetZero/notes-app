fn main() {
    // One style on every platform, so the app looks the same everywhere.
    // Debug builds carry element names, which the in-process UI tests
    // (src/tests.rs) need to find elements.
    let debug = std::env::var("PROFILE").is_ok_and(|p| p == "debug");
    let config = slint_build::CompilerConfiguration::new()
        .with_style("fluent".into())
        .with_debug_info(debug);
    slint_build::compile_with_config("ui/app.slint", config).expect("the .slint files compile");
}
