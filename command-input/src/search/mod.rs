//! Everything 搜索后端（T0' 第一步：进程内 IPC 客户端，见 memory-export-2026-10-24 §4.7）。
//!
//! 设计约束：
//! - 纯 std + windows crate，零新增第三方依赖（cmdinput 依赖纪律，设计文档 C §3）；
//! - 自包含模块：本目录可整体迁移/删除，不影响命令框其余部分；
//! - 本步只提供客户端能力（连接 / 查询 / 解析）；协议接线（0x40C/0x40D）与
//!   SearchProvider 调度属于后续批次，此处不触碰现有行为。

pub mod ipc;

pub mod bridge;

/// 噪声目录识别（构建/缓存产物）。路径匹配开启后，`target\debug` 这类
/// 目录会淹没真正结果 —— 由本模块给出「是否噪声」，`ranking` 据此重罚。
pub mod noise;

/// 匹配片段高亮的位置计算（纯函数，零 Win32）。命令框本地算 —— 见模块文档。
pub mod highlight;

/// 结果排序（唯一真源）。命令框在渲染前调用；引擎侧不重复排序（沿用旧 AHK 侧口径）。
pub mod ranking;
