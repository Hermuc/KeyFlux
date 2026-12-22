//! `bilibili://` 协议关联状态模型（面板侧 DTO）。
//!
//! wire 字段与 `settings.exe` 的 `GET/POST /api/protocol/bilibili*` 响应一致：
//! `registered` / `command` / `exe` / `isPiliPlus` / `piliplusExe`。

use serde::{Deserialize, Serialize};

/// `bilibili://` 协议注册状态快照。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProtocolStatus {
    /// 是否读到了非空的协议 command。
    #[serde(default)]
    pub registered: bool,
    /// 注册表里 command 的原文。
    #[serde(default)]
    pub command: String,
    /// 从 command 解析出的可执行文件路径（解析不出为空串）。
    #[serde(default)]
    pub exe: String,
    /// command 指向的可执行文件名是否为 `piliplus.exe`（不要求文件存在）。
    #[serde(default)]
    pub is_pili_plus: bool,
    /// 本机探测到的 PiliPlus 路径（找不到为空串）。
    #[serde(default)]
    pub piliplus_exe: String,
}
