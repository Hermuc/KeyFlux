//! 给 `KeyFlux-CommandInput.exe` 嵌入 DPI 感知清单（PerMonitorV2）。
//!
//! # 为什么用清单
//!
//! winsafe 0.0.29 没有 `SetProcessDpiAwarenessContext` / `SetProcessDpiAwareness`
//! 的安全封装，而本 crate 与 `kf-win` 均禁止 unsafe；Windows 官方推荐以应用
//! 清单声明 `PerMonitorV2`，进程启动即生效且自动覆盖所有线程。
//!
//! # 为什么手写 rc.exe
//!
//! 与 `launcher/build.rs` 同口径：不引第三方构建依赖，直接调用 Windows SDK 的
//! `rc.exe` 编译 `.rc` 资源并交给链接器（`cargo:rustc-link-arg-bins`）。

use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=keyflux-command-input.manifest");
    println!("cargo:rerun-if-changed=keyflux-command-input.rc");
    println!("cargo:rerun-if-changed=build.rs");

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let res_path = out_dir.join("keyflux-command-input.res");
    let rc_exe = find_rc().unwrap_or_else(|| PathBuf::from("rc.exe"));

    let status = Command::new(&rc_exe)
        .args([
            "/nologo",
            "/fo",
            &res_path.to_string_lossy(),
            "keyflux-command-input.rc",
        ])
        .status()
        .unwrap_or_else(|error| panic!("执行 rc.exe 失败: {error}"));
    if !status.success() {
        panic!("rc.exe 编译 DPI 清单失败（退出码 {:?}）", status.code());
    }
    println!("cargo:rustc-link-arg-bins={}", res_path.display());
}

/// 在常见位置找 `rc.exe`：环境变量 `RC` → Windows SDK `bin\<ver>\x64`。
fn find_rc() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("RC") {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    let kits = PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut best: Option<(Vec<u32>, PathBuf)> = None;
    if let Ok(entries) = std::fs::read_dir(&kits) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let ver: Vec<u32> = name
                .split('.')
                .filter_map(|part| part.parse::<u32>().ok())
                .collect();
            if ver.len() < 3 {
                continue;
            }
            let candidate = entry.path().join("x64").join("rc.exe");
            if candidate.is_file() && best.as_ref().map(|(v, _)| &ver > v).unwrap_or(true) {
                best = Some((ver, candidate));
            }
        }
    }
    best.map(|(_, path)| path)
}
