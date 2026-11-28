use std::process::Command;

fn main() {
    // ggml's Metal backend uses `@available(...)`, which needs clang's
    // `__isPlatformVersionAtLeast` from libclang_rt.osx.a. rustc links with
    // -nodefaultlibs, so add the clang runtime explicitly (matters for
    // `--target` / universal builds).
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        if let Ok(out) = Command::new("clang").arg("--print-runtime-dir").output() {
            let dir = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !dir.is_empty() && std::path::Path::new(&dir).join("libclang_rt.osx.a").exists() {
                println!("cargo:rustc-link-search=native={dir}");
                println!("cargo:rustc-link-lib=static=clang_rt.osx");
            }
        }
    }
    tauri_build::build()
}
