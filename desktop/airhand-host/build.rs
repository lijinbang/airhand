fn main() {
    // Media Foundation 延迟加载：Windows N/KN 版（未装媒体功能包）没有 mfplat.dll，
    // 延迟加载后程序仍能启动，并自动回退到软件编码。
    let target = std::env::var("TARGET").unwrap_or_default();
    if target.contains("windows-msvc") {
        println!("cargo:rustc-link-arg=/DELAYLOAD:mfplat.dll");
        println!("cargo:rustc-link-arg=/IGNORE:4199");
        println!("cargo:rustc-link-lib=delayimp");
    }
    let mic = "src/host/mic";
    match std::env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("macos") => {
            let output = "src/host/audio/output.c";
            println!("cargo:rerun-if-changed={output}");
            cc::Build::new().file(output).compile("airhand_output");
            println!("cargo:rerun-if-changed={mic}/pcm.h");
            println!("cargo:rerun-if-changed={mic}/tap.m");
            cc::Build::new()
                .std("gnu11")
                .flag("-fobjc-arc")
                .flag("-fblocks")
                .file(format!("{mic}/tap.m"))
                .compile("airhand_mic");
            let vd = "src/host/virtual_display/mac.m";
            println!("cargo:rerun-if-changed={vd}");
            cc::Build::new()
                .std("gnu11")
                .flag("-fobjc-arc")
                .flag("-fblocks")
                .file(vd)
                .compile("airhand_vd");
            let curtain = "src/host/virtual_display/curtain.m";
            let annotation = "src/host/annotation/macos.m";
            println!("cargo:rerun-if-changed={curtain}");
            println!("cargo:rerun-if-changed={annotation}");
            cc::Build::new()
                .std("gnu11")
                .flag("-fobjc-arc")
                .flag("-fblocks")
                .file(curtain)
                .file(annotation)
                .compile("airhand_curtain");
            awdl_helper();
            for framework in [
                "AppKit",
                "AVFAudio",
                "CoreAudio",
                "CoreGraphics",
                "Foundation",
            ] {
                println!("cargo:rustc-link-lib=framework={framework}");
            }
        }
        Ok("linux") => {
            println!("cargo:rerun-if-changed={mic}/pcm.h");
            println!("cargo:rerun-if-changed={mic}/pipewire.c");
            let pw = pkg_config::Config::new()
                .cargo_metadata(false)
                .atleast_version("0.3.49")
                .probe("libpipewire-0.3")
                .expect("install libpipewire-0.3-dev to build the virtual microphone");
            cc::Build::new()
                .std("gnu11")
                .includes(pw.include_paths)
                .file(format!("{mic}/pipewire.c"))
                .compile("airhand_mic");
            for path in pw.link_paths {
                println!("cargo:rustc-link-search=native={}", path.display());
            }
            for lib in pw.libs {
                println!("cargo:rustc-link-lib={lib}");
            }
        }
        _ => {}
    }
}

fn awdl_helper() {
    let src = "src/awdl/helper.c";
    println!("cargo:rerun-if-changed={src}");
    let out =
        std::path::PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR")).join("airhand-awdl");
    let compiler = cc::Build::new()
        .std("gnu11")
        .opt_level(2)
        .debug(false)
        .warnings(true)
        .get_compiler();
    let status = compiler
        .to_command()
        .arg(src)
        .arg("-o")
        .arg(&out)
        .args(["-Wl,-dead_strip", "-Wl,-S", "-Wl,-x"])
        .status()
        .expect("run the C compiler for the AWDL helper");
    assert!(status.success(), "compiling {src} failed");
}
