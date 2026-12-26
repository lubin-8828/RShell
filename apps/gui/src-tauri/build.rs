fn main() {
    // Embed the latest built frontend: rebuild when dist assets change.
    println!("cargo:rerun-if-changed=../dist/index.html");
    println!("cargo:rerun-if-changed=../dist/assets");
    tauri_build::build()
}
