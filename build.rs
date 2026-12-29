fn main() {
    // Debug info lets the tests find controls by name; release builds leave it out.
    let debug = std::env::var("PROFILE").is_ok_and(|p| p == "debug");
    let config = slint_build::CompilerConfiguration::new()
        .with_style("fluent".into())
        .with_debug_info(debug)
        .with_bundled_translations("translations")
        .with_default_translation_context(slint_build::DefaultTranslationContext::None);
    // The release tag (YYYYMMdd-HHmm), given by install.sh and tools/package.sh.
    let version = std::env::var("RESGUARD_VERSION").ok().filter(|v| !v.is_empty());
    println!("cargo:rerun-if-env-changed=RESGUARD_VERSION");
    println!("cargo:rustc-env=RESGUARD_VERSION={}", version.as_deref().unwrap_or("development"));
    println!("cargo:rerun-if-changed=translations");
    slint_build::compile_with_config("ui/app.slint", config).expect("Slint UI must compile");
}
