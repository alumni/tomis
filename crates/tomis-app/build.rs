//! Puts the icon into the Windows executable.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=../../packaging/icons/tomis.ico");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        embed_resource::compile("tomis.rc", embed_resource::NONE)
            .manifest_required()
            .expect("the icon can't be added to the executable");
    }
}
