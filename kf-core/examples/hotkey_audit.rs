//! 旧生产配置快照（50 条热键）的解析对照（手动诊断工具；不读当前配置）。
//!
//! # 为什么要排除伪模式
//!
//! 第一版把**所有** keymap 的子键都当热键送进来了，得到 61 条「解析失败」。
//! 那些其实是缩写命令名（`cw` / `edge` / `tm`）—— 它们是 `Command` 模式的
//! **子键**，不是热键。伪模式（`Command` / `Abbreviation` / `Settings` /
//! `Custom Hotkeys`）的 `hotkey` 字段是标记字符串，不是按键。
//!
//! 工具错报 61 条，而代码一条问题都没有 —— 这是**测量错误**，不是缺陷。
//!
//! # 用法
//!
//! ```text
//! cargo run --example hotkey_audit
//! ```
//!
//! 输出每条真实热键的：原文 → VK → 绑定形态。

use kf_core::hotkey::parse_hotkey_name;

/// 旧生产配置快照里全部 50 个去重真实热键。
///
/// # 排除了什么
///
/// - 4 个**伪模式**的 `hotkey` 标记（`Command` / `Abbreviation` / `Settings` /
///   `Custom Hotkeys`）—— 它们的 `hotkey` 字段不是按键，子键是命令名。
/// - `singlePress` —— 引导键**单击**的伪动作名，不是热键（`binding.rs:136`
///   按 `SkipReason::SinglePress` 跳过）。
///
/// 实测提取：208 条按文本去重 51 个，排除 `singlePress` 后 50 个。
///
/// # 滚轮键的 VK 是 0x00，这是对的
///
/// `*WheelUp` / `*WheelDown` 解析出 `VK=0x00` + `Device::Mouse`。
/// 滚轮没有虚拟键码，`0x00` 是刻意的占位（`chord.rs:165-166`），
/// 引擎靠 `Device` 区分鼠标与键盘。**不是解析失败。**
const REAL_HOTKEYS: &[&str] = &[
    "*CapsLock",
    "*,",
    "*.",
    "*/",
    "*0",
    "*;",
    "*a",
    "*b",
    "*c",
    "*d",
    "*e",
    "*g",
    "*h",
    "*i",
    "*j",
    "*k",
    "*l",
    "*m",
    "*n",
    "*o",
    "*p",
    "*q",
    "*r",
    "*s",
    "*t",
    "*u",
    "*v",
    "*w",
    "*x",
    "*y",
    "*z",
    "*f",
    "*Space",
    "*2",
    "*3",
    "*space",
    "f",
    "*4",
    "*5",
    "*9",
    "Tab",
    "RButton",
    "*LButton",
    "*MButton",
    "*WheelDown",
    "*WheelUp",
    "*XButton1",
    "*XButton2",
    "XButton1",
    "*RButton",
];

fn main() {
    println!("真实热键解析对照（{} 个）", REAL_HOTKEYS.len());
    println!();

    let mut ok = Vec::new();
    let mut failed = Vec::new();
    for name in REAL_HOTKEYS {
        match parse_hotkey_name(name) {
            Some((vk, b)) => ok.push((*name, vk, b)),
            None => failed.push(*name),
        }
    }

    println!("=== 解析成功 {} 条 ===", ok.len());
    for (name, vk, b) in &ok {
        // 只打关键字段，`Binding` 的完整 Debug 太长
        println!(
            "{:<14} VK=0x{:02X}  wildcard={} shift={} ctrl={} alt={} win={}",
            name, vk, b.wildcard, b.require_shift, b.require_ctrl, b.require_alt, b.require_win
        );
    }

    println!();
    println!("=== 解析失败 {} 条 ===", failed.len());
    for name in &failed {
        println!("  {name:?}");
    }

    if !failed.is_empty() {
        std::process::exit(1);
    }
}
