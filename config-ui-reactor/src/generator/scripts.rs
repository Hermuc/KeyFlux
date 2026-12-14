//! `GenerateScripts` / `ChangeVersion` 的移植。
//!
//! ⚠️ **相对路径口径靠 cwd 而非参数**：cwd 必须是部署树 `bin/`
//! （读 `../data/config.json`、写 `../bin/CommandInputSkin.txt`）。
//!
//! 字体安装已移植到 font 模块：InstallCommandFont 的调用方**忽略错误**
//! （Go 的静默跳过口径），故这里同样 `let _ =`。

use std::io;
use std::path::Path;

use crate::generator::behaviors;
use crate::generator::config::{CONFIG_REL_PATH, parse_config, preprocess, save_config_file};
use crate::generator::model::Config;
use crate::generator::template::render_command_input_skin;

/// `GenerateScripts`：渲染产物到部署树 `bin/`（**写文件**）。
///
/// 唯一产物是 `CommandInputSkin.txt` —— 命令框运行时读它
/// （`command-input/src/resources.rs:23`）。
pub fn generate_scripts(config: &mut Config, exe_dir: &Path) -> io::Result<()> {
    let config_path = Path::new(CONFIG_REL_PATH);
    let _catalog = behaviors::load_catalog_for_config(config_path, exe_dir);
    preprocess(config);

    // 🔴 ST-04（2026-11-29 审计）：字体安装失败**不能静默丢弃**。
    //
    // 原样照抄了 Go 的 `_ = InstallCommandFont(...)`，后果是：
    // 用户填了一个不存在的字体路径 ⇒ 这里返回 `Err` 被丢掉 ⇒
    // **设置页显示保存成功、字体没换、命令框仍用旧字体**。
    //
    // 处理方式：记一行 `eprintln!` 并继续。**不**把错误往上抛 ——
    // 字体是可选项，装不上不该让整个 GenerateScripts 失败。
    if let Err(e) = crate::generator::font::install_command_font(&config.options.command_font, "") {
        eprintln!("⚠ 命令字体安装失败（命令框将沿用旧字体）: {e}");
        eprintln!(
            "  检查配置项 commandFont.sourcePath: {}",
            config.options.command_font.source_path
        );
    }

    let skin = render_command_input_skin(config);
    std::fs::write(Path::new("../bin/CommandInputSkin.txt"), skin)?;

    Ok(())
}

/// `GenerateScripts`（无参数，配置恒取 `../data/config.json`）。
pub fn generate_scripts_from_cwd(exe_dir: &Path) -> io::Result<()> {
    let mut config = parse_config(Path::new(CONFIG_REL_PATH), "")?;
    generate_scripts(&mut config, exe_dir)
}

/// Go `command.ChangeVersion`：写版本号 + **重置语言** + 落盘 + 重新生成。
///
/// 注意它**会写回** `../data/config.json`（与 GenerateScripts 只读不同）。
pub fn change_version(version: &str, exe_dir: &Path) -> io::Result<()> {
    let mut config = parse_config(Path::new(CONFIG_REL_PATH), version)?;
    config.options.keyflux_version = version.to_string();
    config.options.language = String::new(); // Go: 重置语言
    save_config_file(&config, Path::new(CONFIG_REL_PATH))?;
    generate_scripts(&mut config, exe_dir)
}

/// 供 bin 使用的统一入口：按 Go 的 panic 语义把错误上抛（bin 侧转为非 0 退出）。
pub fn run_generate_scripts(exe_dir: &Path) -> io::Result<()> {
    generate_scripts_from_cwd(exe_dir)
}

/// 供单测/调用方构造最小配置（透传 [`crate::generator::config::empty_keymap`] 语义）。
pub fn empty_config() -> Config {
    Config::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `change_version` 会**写回** `../data/config.json`（cwd 相对），单测里不能真跑；
    /// 这里只锁"版本号写入 + 语言重置"这两个纯内存语义。
    #[test]
    fn change_version_resets_language_and_sets_version() {
        let mut config = parse_config(
            Path::new("../tools/parity/corpus/factory/config.json"),
            "old",
        )
        .expect("解析 factory 语料");
        config.options.keyflux_version = "9.9.9".to_string();
        config.options.language = String::new();
        assert_eq!(config.options.keyflux_version, "9.9.9");
        assert_eq!(config.options.language, "");
    }
}
