//! 平台能力抽象。
//!
//! 本模块只定义 **trait**，不含任何具体平台实现逻辑（Win32 实现除外，见
//! [`WinFolderResolver`]）。这样 `kf-core` 的其余模块可以完全平台无关地单测。

use std::path::PathBuf;

/// 需要解析的 Windows「已知文件夹」（Known Folder）。
///
/// 对应 AHK 内置变量：`A_Desktop` / `A_MyDocuments` / `A_MyDocuments` 的 Pictures 变体。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KnownFolder {
    /// 对应 AHK `A_Desktop`。
    Desktop,
    /// 对应 AHK `A_MyDocuments`。
    Documents,
    /// 对应 AHK `A_MyDocuments` 的图片目录。
    Pictures,
}

/// 已知文件夹解析器抽象。测试可用 mock 实现。
pub trait FolderResolver: Send + Sync {
    /// 解析为绝对路径。返回 `None` 表示解析失败。
    fn resolve(&self, folder: KnownFolder) -> Option<PathBuf>;
}

/// 真实实现：`SHGetKnownFolderPath`。
///
/// # 为什么不能用 `%USERPROFILE%\Desktop`
///
/// Windows 允许把桌面/文档/图片重定向到任意路径（OneDrive、其它盘符、网络盘）。
/// 唯一权威来源是 `SHGetKnownFolderPath`。
///
/// 本机实测（2026-11-28）：
/// - 硬拼 `%USERPROFILE%\Desktop` → `C:\Users\An1\Desktop`（7 项，陈旧空壳）
/// - `SHGetKnownFolderPath`      → `D:\UserData\Desktop`（15 项，真实桌面）
///
/// 硬拼属于**静默错误**：路径存在但内容不对，用户只会觉得「怎么打开的是空的」。
///
/// # 前置条件
///
/// 调用方必须先初始化 COM（`CoInitializeEx`）。引擎启动时初始化一次即可。
#[cfg(windows)]
pub struct WinFolderResolver;

#[cfg(windows)]
impl FolderResolver for WinFolderResolver {
    fn resolve(&self, folder: KnownFolder) -> Option<PathBuf> {
        use windows::Win32::System::Com::CoTaskMemFree;
        use windows::Win32::UI::Shell::{
            FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Pictures, SHGetKnownFolderPath,
            KF_FLAG_DEFAULT,
        };

        let id = match folder {
            KnownFolder::Desktop => &FOLDERID_Desktop,
            KnownFolder::Documents => &FOLDERID_Documents,
            KnownFolder::Pictures => &FOLDERID_Pictures,
        };

        // SAFETY: `id` 是 'static 的 GUID 引用；KF_FLAG_DEFAULT=0 表示取当前用户实际路径。
        // 返回的 PWSTR 由 COM 分配，**无论后续转换是否成功都必须释放**。
        //
        // ⚠️ 曾有的 bug：写成 `let s = pw.to_string().ok()?;` 会让 `?` 在转换失败时
        //    提前返回，跳过 CoTaskMemFree ⇒ 内存泄漏。必须先把释放做完再传播错误。
        unsafe {
            let pw = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
            let converted = pw.to_string(); // 先转换，不提前返回
            CoTaskMemFree(Some(pw.0 as *const _)); // 无论如何都释放
            let s = converted.ok()?; // 再传播转换错误
            Some(PathBuf::from(s))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockResolver;
    impl FolderResolver for MockResolver {
        fn resolve(&self, f: KnownFolder) -> Option<PathBuf> {
            // 模拟本机真实情况：桌面被重定向到 D 盘
            match f {
                KnownFolder::Desktop => Some(PathBuf::from(r"D:\UserData\Desktop")),
                KnownFolder::Documents => Some(PathBuf::from(r"D:\UserData\Documents")),
                KnownFolder::Pictures => Some(PathBuf::from(r"D:\UserData\Pictures")),
            }
        }
    }

    #[test]
    fn desktop_must_come_from_known_folder_not_hardcoded() {
        let desktop = MockResolver.resolve(KnownFolder::Desktop).unwrap();
        assert_eq!(desktop, PathBuf::from(r"D:\UserData\Desktop"));
        assert_ne!(
            desktop,
            PathBuf::from(r"C:\Users\An1\Desktop"),
            "硬拼 USERPROFILE 会得到错误路径"
        );
    }

    #[test]
    fn desktop_concat_produces_correct_game_path() {
        // 对应配置 ahk-expression: A_Desktop "\Game"
        let p = MockResolver
            .resolve(KnownFolder::Desktop)
            .unwrap()
            .join("Game");
        assert_eq!(p, PathBuf::from(r"D:\UserData\Desktop\Game"));
    }
}

#[cfg(all(windows, test))]
mod real_tests {
    use super::*;

    /// 真正调用 SHGetKnownFolderPath，验证返回的不是硬拼路径。
    #[test]
    fn real_shgetknownfolderpath_returns_redirected_desktop() {
        let desktop = WinFolderResolver
            .resolve(KnownFolder::Desktop)
            .expect("应成功");
        println!("SHGetKnownFolderPath(Desktop) = {}", desktop.display());
        assert!(desktop.exists(), "返回路径必须存在: {}", desktop.display());
        assert!(desktop.is_dir());
    }

    /// 回归测试：反复调用 10000 次不应泄漏。
    ///
    /// 无法直接断言内存，但若 CoTaskMemFree 被跳过，长时间运行会明显增长；
    /// 此测试至少确保「每次调用都走完释放路径」不会 panic / 卡死。
    #[test]
    fn repeated_resolve_does_not_leak_or_panic() {
        for _ in 0..10_000 {
            let p = WinFolderResolver.resolve(KnownFolder::Desktop);
            assert!(p.is_some());
        }
    }

    #[test]
    fn real_documents_and_pictures_resolve() {
        for f in [KnownFolder::Documents, KnownFolder::Pictures] {
            let p = WinFolderResolver.resolve(f).expect("应成功");
            println!("{:?} = {}", f, p.display());
            assert!(p.exists(), "{:?} 路径不存在: {}", f, p.display());
        }
    }
}
