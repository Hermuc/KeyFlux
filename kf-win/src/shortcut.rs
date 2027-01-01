//! `.lnk` 快捷方式目标解析。
//!
//! # 快捷方式解析为什么要 COM
//!
//! `.lnk` 是二进制文件，目标路径只存在于 Shell 的链接数据里。
//! Windows 只提供 `IShellLink` 一条官方路径 —— 自己解二进制格式等于重写
//! 一份不完整的解析器。
//!
//! # 失败一律返回 None（不 panic、不报错）
//!
//! 解析不出目标就当作「这不是程序目标」，调用方会直接启动它 ——
//! 这正是修复前的行为，属于**不劣化**的兜底。

/// 读 `.lnk` 的真实目标路径（不做变量展开，空目标返回 `None`）。
///
/// # 失败路径
///
/// COM 未初始化、不是合法链接、目标为空 ——
/// 全部返回 `None`，由调用方决定退化方式。
pub fn shortcut_target_path(path: &str) -> Option<String> {
    use winsafe::{self as w, co, prelude::*};

    // 🔴 引擎线程可能已由别的模块初始化过 COM：
    //    * 同模式重复初始化 → 返回 S_FALSE（guard 配对释放）
    //    * 不同模式已初始化 → RPC_E_CHANGED_MODE，但已有 apartment 仍可用；
    //      winsafe 的 guard 会无条件 CoUninitialize，必须 forget 以免破坏已有 apartment。
    let com = w::CoInitializeEx(co::COINIT::APARTMENTTHREADED).ok()?;
    if com.hr() == co::HRESULT::RPC_E_CHANGED_MODE {
        std::mem::forget(com);
    }

    let link = w::CoCreateInstance::<w::IShellLink>(
        &co::CLSID::ShellLink,
        None::<&w::IUnknown>,
        co::CLSCTX::INPROC_SERVER,
    )
    .ok()?;
    let file: w::IPersistFile = link.QueryInterface().ok()?;
    file.Load(path, co::STGM::READ).ok()?;
    let target = link.GetPath(None, co::SLGP::default()).ok()?;
    if target.trim().is_empty() {
        return None;
    }
    Some(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 不存在的快捷方式不能崩，返回 None。
    #[test]
    fn missing_shortcut_returns_none() {
        assert!(shortcut_target_path(r"C:\definitely\not\here\PiliPlus.lnk").is_none());
    }
}
