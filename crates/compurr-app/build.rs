//! Compiles `res/app.rc` (manifest, version block, icon) into the executable.

fn main() {
    println!("cargo:rerun-if-changed=res/app.rc");
    println!("cargo:rerun-if-changed=res/compurr.manifest");
    println!("cargo:rerun-if-changed=../../assets/win/compurr.ico");
    // The version block follows the workspace version.
    let macros = [
        format!("VER_MAJOR={}", env!("CARGO_PKG_VERSION_MAJOR")),
        format!("VER_MINOR={}", env!("CARGO_PKG_VERSION_MINOR")),
        format!("VER_PATCH={}", env!("CARGO_PKG_VERSION_PATCH")),
    ];
    embed_resource::compile("res/app.rc", &macros).manifest_required().unwrap();
}
