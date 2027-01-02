//! Gives Bloom.exe its icon and the version Windows shows.

fn main() {
    println!("cargo:rerun-if-changed=../../packaging/windows/bloom.ico");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows") {
        winresource::WindowsResource::new()
            .set_icon("../../packaging/windows/bloom.ico")
            .set("ProductName", "Bloom")
            .set("FileDescription", "Bloom")
            .compile()
            .expect("the icon and version of Bloom.exe");
    }
}
