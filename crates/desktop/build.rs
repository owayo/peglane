fn main() {
    println!("cargo:rerun-if-changed=locales");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=assets/peglane.ico");
        println!("cargo:rerun-if-changed=assets/peglane-transparent.ico");
        println!("cargo:rerun-if-changed=assets/peglane.rc");
        embed_resource::compile(
            "assets/peglane.rc",
            embed_resource::ParamsIncludeDirs(["assets"]),
        )
        .manifest_required()
        .expect("Failed to embed the Peglane desktop icon");
    }
}
