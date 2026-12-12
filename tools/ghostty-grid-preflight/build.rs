use std::{env, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=JTERM_GHOSTTY_FIXTURE");
    println!("cargo:rerun-if-env-changed=JTERM_GHOSTTY_LIB");
    for var in ["JTERM_GHOSTTY_FIXTURE", "JTERM_GHOSTTY_LIB"] {
        let directory = PathBuf::from(env::var_os(var).expect("verified library directory"));
        assert!(directory.is_absolute() && directory.is_dir());
        println!("cargo:rustc-link-search=native={}", directory.display());
    }
    println!("cargo:rustc-link-lib=static=jterm_ghostty_probe");
    println!("cargo:rustc-link-lib=dylib=ghostty-vt");
}
