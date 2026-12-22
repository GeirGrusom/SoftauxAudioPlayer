//! Compiles the Slint markup in `ui/` into the Rust code `src/lib.rs`
//! includes.

fn main() {
    // Tests find controls by their accessible names, which needs the
    // generated code to say where each element came from. A release build
    // does without.
    let release = std::env::var("PROFILE").as_deref() == Ok("release");
    let config = slint_build::CompilerConfiguration::new()
        .with_style("fluent".into())
        // The fonts are compiled into the player. Left to itself the
        // compiler notes where they are on the machine that builds, which
        // is nowhere on the listener's.
        .embed_resources(slint_build::EmbedResourcesKind::EmbedFiles)
        .with_debug_info(!release);
    slint_build::compile_with_config("ui/app.slint", config).expect("the Slint markup compiles");
}
