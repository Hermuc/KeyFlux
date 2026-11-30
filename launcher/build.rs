//! 给启动器嵌入图标与版本信息。
//!
//! # 为什么需要 build.rs
//!
//! Windows 的 exe 图标来自 PE 资源的 `RT_GROUP_ICON`，不是文件旁边的 .ico。
//! Rust 编译器不会自动嵌入，必须自己生成资源脚本并交给链接器。
//!
//! # 为什么不用 `winres` crate
//!
//! `winres` 要额外依赖；本启动器只有「一个图标 + 几行版本信息」，
//! 手写 `.rc` + 调 `rc.exe` 更轻，也不引入供应链风险。
//!
//! # `rc.exe` 从哪来
//!
//! Windows SDK 自带（`Windows Kits\10\bin\<ver>\x64\rc.exe`）。
//! 找不到就**跳过**并打印提示，不让构建失败 —— 图标缺失不影响功能。

use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=keyflux.ico");
    println!("cargo:rerun-if-changed=app.rc");

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let res_path = out_dir.join("app.res");

    let Some(rc_exe) = find_rc() else {
        println!("cargo:warning=找不到 rc.exe，跳过图标嵌入（exe 会没有图标）");
        return;
    };

    let status = Command::new(&rc_exe)
        .args(["/nologo", "/fo", &res_path.to_string_lossy(), "app.rc"])
        .status();

    match status {
        Ok(s) if s.success() => {
            println!("cargo:rustc-link-arg={}", res_path.display());
        }
        Ok(s) => println!("cargo:warning=rc.exe 退出码 {:?}，图标未嵌入", s.code()),
        Err(e) => println!("cargo:warning=rc.exe 执行失败: {e}"),
    }
}

/// 在常见位置找 `rc.exe`。
///
/// 优先用环境变量 `RC`（CI 或自定义 SDK 时可覆盖）。
fn find_rc() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("RC") {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }

    // `Windows Kits\10\bin\<version>\x64\rc.exe`，取版本号最大的那个。
    let kits = PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut best: Option<(Vec<u32>, PathBuf)> = None;
    if let Ok(entries) = std::fs::read_dir(&kits) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let ver: Vec<u32> = name
                .split('.')
                .filter_map(|x| x.parse::<u32>().ok())
                .collect();
            if ver.len() < 3 {
                continue;
            }
            let candidate = e.path().join("x64").join("rc.exe");
            if candidate.is_file() && best.as_ref().map(|(v, _)| &ver > v).unwrap_or(true) {
                best = Some((ver, candidate));
            }
        }
    }
    best.map(|(_, p)| p)
}
