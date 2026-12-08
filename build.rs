//! Exposes the compile target so `system1 install` knows which release archive to download.

fn main() {
    let target = std::env::var("TARGET").expect("cargo sets TARGET for build scripts");
    println!("cargo:rustc-env=TARGET={target}");
}
