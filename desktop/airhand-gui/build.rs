fn main() {
    println!("cargo:rerun-if-changed=airhand-gui.manifest");
    println!("cargo:rerun-if-changed=airhand-gui.rc");

    #[cfg(target_os = "windows")]
    {
        // 仅在 release 正式构建时嵌入 requireAdministrator 清单，避免影响 cargo test 与日常开发调试
        let profile = std::env::var("PROFILE").unwrap_or_default();
        if profile != "release" {
            return;
        }
        let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
        let manifest_dir = std::path::PathBuf::from(
            std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"),
        );
        if target_env == "msvc" {
            let manifest = manifest_dir.join("airhand-gui.manifest");
            println!("cargo:rustc-link-arg-bin=airhand-gui=/MANIFEST:EMBED");
            println!("cargo:rustc-link-arg-bin=airhand-gui=/MANIFESTUAC:NO");
            println!(
                "cargo:rustc-link-arg-bin=airhand-gui=/MANIFESTINPUT:{}",
                manifest.display()
            );
        } else if target_env == "gnu" {
            let out_dir = std::path::PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
            let res_obj = out_dir.join("airhand-gui-manifest.o");
            let rc_file = manifest_dir.join("airhand-gui.rc");
            let status = std::process::Command::new("windres")
                .current_dir(&manifest_dir)
                .args([
                    "-i",
                    rc_file.to_str().unwrap(),
                    "-O",
                    "coff",
                    "-o",
                    res_obj.to_str().unwrap(),
                ])
                .status();
            match status {
                Ok(s) if s.success() => {
                    println!("cargo:rustc-link-arg-bin=airhand-gui={}", res_obj.display());
                }
                other => {
                    println!(
                        "cargo:warning=windres failed to embed UAC manifest ({other:?}); binary will not auto-elevate"
                    );
                }
            }
        }
    }
}
