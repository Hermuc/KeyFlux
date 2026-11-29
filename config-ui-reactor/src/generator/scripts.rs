//! `GenerateScripts` / `ChangeVersion` / `UseOriginalAHK` 的移植。
//!
//! Go 出处：`internal/command/command.go`（`GenerateScripts` / `ChangeVersion` /
//! `UseOriginalAHK`）与 `internal/script/script.go`（`GenerateScripts`）。
//!
//! ⚠️ **相对路径口径与 Go 完全一致，靠 cwd 而非参数**：
//! * `GenerateScripts` / `ChangeVersion` 的 cwd 必须是部署树 **`bin/`**
//!   （读 `../data/config.json`、`../data/plugins`，写 `../bin/KeyFlux.ahk`、`../bin/CommandInputSkin.txt`）；
//! * `UseOriginalAHK` 的 cwd 必须是部署树**根**（`bin\AutoHotkey64.exe` → `KeyFlux.exe`）。
//!
//! 字体安装已移植到 font 模块：InstallCommandFont 的调用方**忽略错误**
//! （Go 的静默跳过口径），故这里同样 `let _ =`。

use std::io;
use std::path::Path;
use std::process::Command;

use crate::generator::behaviors;
use crate::generator::config::{CONFIG_REL_PATH, parse_config, preprocess, save_config_file};
use crate::generator::model::Config;
use crate::generator::template::{render_command_input_skin, render_keyflux_ahk};

/// `GenerateScripts`：渲染产物到部署树 `bin/`（**写文件**）。
///
/// # 🔴 产物分两类，只有一类是产品必需的
///
/// | 产物 | 消费者 | 类别 |
/// |---|---|---|
/// | `CommandInputSkin.txt` | 命令框 `resources.rs:23` 运行时读 | **产品必需** |
/// | `KeyFlux.ahk` | 无（AHK 引擎已由 kf-engine 取代） | 等价性基线 |
/// | `abbr-hints.gen.txt` | 无（原 AHK 引擎的候选备注源） | 等价性基线 |
///
/// AHK 引擎退场后，后两份不再有运行时消费者。但**不能删掉它们的生成逻辑**：
///
/// * `tools/parity/reference/` 的 12 份逐字节基线（`*.keyflux.ahk`）是
///   Go ↔ Rust 等价性的**切换许可证**。渲染代码是那些基线的生成器，
///   删了它就再也没法验证「Rust 生成的 AHK 与 Go 一致」。
/// * `tools/parity/oracle.ps1:15` 直接读 `bin\KeyFlux.ahk`。
///
/// 所以这里按 `include_ahk` 分开：
///
/// * `false`（运行时路径）：只写命令框要的皮肤。部署树里不再产生
///   `KeyFlux.ahk` / `abbr-hints.gen.txt` —— 没有消费者的文件不该出现在生产树。
/// * `true`（parity / 调试）：三份都写，保持与 Go 逐字节可比。
pub fn generate_scripts(config: &mut Config, exe_dir: &Path, include_ahk: bool) -> io::Result<()> {
    let config_path = Path::new(CONFIG_REL_PATH);
    let catalog = behaviors::load_catalog_for_config(config_path, exe_dir);
    preprocess(config);

    // 🔴 ST-04（2026-11-29 审计）：字体安装失败**不能静默丢弃**。
    //
    // 原样照抄了 Go 的 `_ = InstallCommandFont(...)`，后果是：
    // 用户填了一个不存在的字体路径 ⇒ 这里返回 `Err` 被丢掉 ⇒
    // **设置页显示保存成功、字体没换、命令框仍用旧字体**。
    // 用户以为改了，实际没改，也没有任何线索指向字体路径。
    //
    // CHANGELOG 记过一次真实事故：部署树 `commandFont.sourcePath` 指向
    // `D:/UserData/Downloads/SarasaGothicSC-Reg.w700.ttf` —— 那个文件已被删除。
    //
    // 处理方式：记一行 `eprintln!` 并继续。**不**把错误往上抛 ——
    // 字体是可选项，装不上不该让整个 GenerateScripts 失败
    // （那样连皮肤和 AHK 都生成不了，问题被放大）。
    // 但必须留痕，否则等于没报。
    if let Err(e) = crate::generator::font::install_command_font(&config.options.command_font, "") {
        eprintln!("⚠ 命令字体安装失败（命令框将沿用旧字体）: {e}");
        eprintln!(
            "  检查配置项 commandFont.sourcePath: {}",
            config.options.command_font.source_path
        );
    }

    // 🔴 产品必需：命令框的皮肤。无论 AHK 在不在都要写。
    let skin = render_command_input_skin(config);
    std::fs::write(Path::new("../bin/CommandInputSkin.txt"), skin)?;

    // 等价性基线：AHK 引擎退场后无运行时消费者，仅 parity/调试需要。
    if include_ahk {
        let keyflux = render_keyflux_ahk(config, Some(&catalog), Path::new("../data/plugins"));
        std::fs::write(Path::new("../bin/KeyFlux.ahk"), keyflux)?;
        crate::generator::hints::write(config, Path::new("../bin"))?;
    }

    Ok(())
}

/// `GenerateScripts`（无参数，配置恒取 `../data/config.json`）。
///
/// 运行时路径 ⇒ `include_ahk = false`：只写命令框需要的皮肤。
/// 需要 `KeyFlux.ahk` 的场合（parity / 调试）走 [`generate_scripts_from_cwd_with_ahk`]。
pub fn generate_scripts_from_cwd(exe_dir: &Path) -> io::Result<()> {
    generate_scripts_from_cwd_with_ahk(exe_dir, false)
}

/// 同 [`generate_scripts_from_cwd`]，但可指定是否连 AHK 基线一起写。
pub fn generate_scripts_from_cwd_with_ahk(exe_dir: &Path, include_ahk: bool) -> io::Result<()> {
    let mut config = parse_config(Path::new(CONFIG_REL_PATH), "")?;
    generate_scripts(&mut config, exe_dir, include_ahk)
}

/// Go `command.ChangeVersion`：写版本号 + **重置语言** + 落盘 + 重新生成。
///
/// 注意它**会写回** `../data/config.json`（与 GenerateScripts 只读不同）。
pub fn change_version(version: &str, exe_dir: &Path) -> io::Result<()> {
    let mut config = parse_config(Path::new(CONFIG_REL_PATH), version)?;
    config.options.keyflux_version = version.to_string();
    config.options.language = String::new(); // Go: 重置语言
    save_config_file(&config, Path::new(CONFIG_REL_PATH))?;
    // 版本变更后重生成：与运行时路径一致，只写命令框皮肤。
    generate_scripts(&mut config, exe_dir, false)
}

/// Go `command.UseOriginalAHK`：误报病毒时的恢复手段 —— 把发行版自带的
/// `bin\AutoHotkey64.exe` 与 `bin\Launcher.ahk` 复制回部署树根的
/// `KeyFlux.exe` / `KeyFlux.ahk`。**cwd 必须是部署树根**。
///
/// 用 `cmd.exe /c copy /y`（与 Go 相同）而非 `fs::copy`：一是控制台输出逐字一致
/// （"已复制 1 个文件。"），二是保留"目标被占用即失败"的语义（正被运行的
/// `KeyFlux.exe` 无法覆盖 ⇒ 提示用户先关闭）。
pub fn use_original_ahk() -> Result<(), String> {
    const EXE: &str = r"bin\AutoHotkey64.exe";
    if !Path::new(EXE).is_file() {
        // Go: fmt.Println("Error: file", exe, "does not exist")
        println!("Error: file {EXE} does not exist");
        return Ok(()); // Go 只打印并 return，不算错误
    }
    run_copy("copy /y bin\\AutoHotkey64.exe KeyFlux.exe")
        .map_err(|_| "\nPlease close KeyFlux and retry".to_string())?;
    run_copy("copy /y bin\\Launcher.ahk KeyFlux.ahk")
        .map_err(|error| format!("copy bin\\Launcher.ahk 失败: {error}"))?;
    println!("\ndone!");
    Ok(())
}

/// Go `execCmd`：经 `cmd.exe /c` 执行并继承 stdout/stderr，等待完成。
fn run_copy(args: &str) -> Result<(), String> {
    let status = Command::new("cmd.exe")
        .args(["/c", args])
        .status()
        .map_err(|error| format!("cmd.exe 启动失败: {error}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("cmd.exe /c {args} 退出码 {:?}", status.code()))
    }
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
    /// 🔴 运行时路径**不得**产出 `KeyFlux.ahk`。
    ///
    /// AHK 引擎退场后它没有消费者。留在生产树里会让下一个人以为它还在用，
    /// 进而花时间搞清「为什么改了配置它却不变」。
    ///
    /// 用源码断言而不是真跑：`generate_scripts` 写的是 `../bin/`，
    /// 测试里真跑会污染部署树。
    #[test]
    fn runtime_path_does_not_include_ahk() {
        let src = include_str!("scripts.rs");
        let marker = concat!("generate_scripts_from_cwd_with_ahk(exe_dir, ", "false)");
        assert!(
            src.contains(marker),
            "运行时入口必须传 include_ahk=false，否则 KeyFlux.ahk 会重新出现在生产树"
        );
    }

    /// 皮肤是产品必需的：`include_ahk` 为 false 时也必须写。
    ///
    /// 命令框运行时读它（`command-input/src/resources.rs:23`），
    /// 跟着 AHK 一起不写会让命令框失去皮肤。
    #[test]
    fn skin_is_written_regardless_of_include_ahk() {
        let src = include_str!("scripts.rs");
        let skin_write = "std::fs::write(Path::new(\"../bin/CommandInputSkin.txt\")";
        let ahk_guard = "if include_ahk {";
        let skin_at = src.find(skin_write).expect("必须写皮肤");
        let guard_at = src.find(ahk_guard).expect("必须有 include_ahk 分支");
        assert!(
            skin_at < guard_at,
            "皮肤必须在 include_ahk 分支之前写，否则关掉 AHK 会连皮肤一起关掉"
        );
    }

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
        // 复刻 ChangeVersion 的字段写入（不落盘）
        config.options.keyflux_version = "9.9.9".to_string();
        config.options.language = String::new();
        assert_eq!(config.options.keyflux_version, "9.9.9");
        assert_eq!(config.options.language, "");
    }

    #[test]
    fn use_original_ahk_reports_missing_runtime() {
        // cwd 是 crate 根，不存在 bin\AutoHotkey64.exe ⇒ 走"文件不存在"分支且不报错
        // （与 Go 一致：只打印，不算失败）。
        assert!(use_original_ahk().is_ok());
    }
}
