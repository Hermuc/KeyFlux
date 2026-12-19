//! 计划任务 `KeyFlux` 的开机自启触发器（`LogonTrigger`）开关与查询。
//!
//! # 为什么不能直接 `/disable` 整个任务
//!
//! `KeyFlux.exe` 启动器依赖 `schtasks /run /tn KeyFlux` 以最高权限拉起引擎；
//! 整个任务被禁用后 `/run` 会失败（本机实测：任务禁用 → 「由于已禁用计划任务…其无法运行」）。
//! 而只把 `LogonTrigger` 的 `<Enabled>` 置为 `false` 时，任务本身仍启用、`/run` 仍可用
//! （2026-12-17 实测：触发器禁用后 `schtasks /run` 返回成功，任务状态 Ready）。
//!
//! 因此「开机自启」= `LogonTrigger` 启用状态，不是任务存在性。
//!
//! # 路径与编码口径
//!
//! * `schtasks /query /tn KeyFlux /xml ONE` 的输出虽声明 `encoding="UTF-16"`，实际字节是
//!   UTF-8（本机实测）；按 UTF-8 lossy 解码即可。
//! * 回写走 `schtasks /create /tn KeyFlux /xml <临时文件> /f`：直接以 UTF-8 写 XML 已被
//!   本机实测接受（声明里的 UTF-16 与实际编码不一致也不影响 `schtasks` 解析）。
//! * 模板 `templates/KeyFlux-task.xml` 是 UTF-16LE（带 BOM）—— 读取时自动解码。
//! * 夹具模式（`KEYFLUX_API_PARITY=1`）跳过一切 schtasks 访问，与
//!   `query_startup_from_task` 的既有口径一致。

use std::process::Command;
use std::time::{Duration, Instant};

/// 计划任务名（与 launcher / api-parity 同一真源）。
const TASK_NAME: &str = "KeyFlux";

/// 模板相对部署树 `bin/`（`settings.exe` 的 cwd）。
const TASK_TEMPLATE_REL: &str = "templates/KeyFlux-task.xml";

fn is_fixture() -> bool {
    std::env::var("KEYFLUX_API_PARITY").as_deref() == Ok("1")
}

/// 找到第一个 `<name ...>…</name>` 元素在 `xml` 中的字节区间 `[start, end)`。
fn find_element(xml: &str, name: &str) -> Option<(usize, usize)> {
    let open_prefix = format!("<{name}");
    let close = format!("</{name}>");
    let mut from = 0;
    while let Some(rel) = xml[from..].find(&open_prefix) {
        let start = from + rel;
        let after_name = start + open_prefix.len();
        // 防前缀误命中：`<Enabled>` 不能匹配 `<EnabledX>`；允许 `>` 或空白属性。
        let next = xml.as_bytes().get(after_name).copied();
        if !matches!(
            next,
            Some(b'>') | Some(b' ') | Some(b'\t') | Some(b'\r') | Some(b'\n')
        ) {
            from = after_name;
            continue;
        }
        let open_end_rel = xml[after_name..].find('>')?;
        let open_end = after_name + open_end_rel;
        if xml[after_name..open_end].trim_end().ends_with('/') {
            // 自闭合标签（如 `<Enabled/>`）：区间就是整个标签。
            return Some((start, open_end + 1));
        }
        let close_rel = xml[open_end..].find(&close)?;
        let end = open_end + close_rel + close.len();
        return Some((start, end));
    }
    None
}

/// 读取 `LogonTrigger` 的启用状态。`None` = XML 里没有 `LogonTrigger`。
///
/// Task Scheduler 的 `<Enabled>` 缺省为 `true`（模板与真实任务启用时都省略该节点）。
pub fn logon_trigger_enabled(xml: &str) -> Option<bool> {
    let (start, end) = find_element(xml, "LogonTrigger")?;
    let block = &xml[start..end];
    match find_element(block, "Enabled") {
        Some((s, e)) => {
            let inner = &block[s..e];
            let value = inner
                .split_once('>')
                .map(|(_, rest)| rest.trim_end_matches("</Enabled>").trim())
                .unwrap_or("");
            Some(!value.eq_ignore_ascii_case("false"))
        }
        None => Some(true),
    }
}

/// 改写 `LogonTrigger` 的 `<Enabled>`，返回新的 XML。`None` = XML 里没有 `LogonTrigger`。
///
/// 已有 `<Enabled>` 则原位替换（保留其它节点）；缺省则插到开标签之后（Task Scheduler
/// 默认启用，显式写 true 也合法）。
pub fn set_logon_trigger_enabled(xml: &str, enabled: bool) -> Option<String> {
    let (start, end) = find_element(xml, "LogonTrigger")?;
    let block = &xml[start..end];
    let value = if enabled { "true" } else { "false" };
    let new_block = match find_element(block, "Enabled") {
        Some((s, e)) => {
            let mut out = String::with_capacity(block.len());
            out.push_str(&block[..s]);
            out.push_str("<Enabled>");
            out.push_str(value);
            out.push_str("</Enabled>");
            out.push_str(&block[e..]);
            out
        }
        None => {
            let open_end = block.find('>')? + 1;
            let mut out = String::with_capacity(block.len() + 32);
            out.push_str(&block[..open_end]);
            out.push_str("\r\n      <Enabled>");
            out.push_str(value);
            out.push_str("</Enabled>");
            out.push_str(&block[open_end..]);
            out
        }
    };
    let mut out = String::with_capacity(xml.len() + 32);
    out.push_str(&xml[..start]);
    out.push_str(&new_block);
    out.push_str(&xml[end..]);
    Some(out)
}

/// 查询计划任务 XML；任务不存在/命令失败/夹具模式均回 `None`。
fn read_task_xml() -> Option<String> {
    if is_fixture() {
        return None;
    }
    let output = Command::new("schtasks")
        .args(["/query", "/tn", TASK_NAME, "/xml", "ONE"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// 开机自启是否生效（`LogonTrigger` 启用）。任务不存在或查询失败一律 `false`。
pub fn logon_startup_enabled() -> bool {
    if is_fixture() {
        return false;
    }
    read_task_xml()
        .as_deref()
        .and_then(logon_trigger_enabled)
        .unwrap_or(false)
}

/// 解码模板文件（UTF-16LE/BE 带 BOM 或 UTF-8）。
fn decode_text(raw: &[u8]) -> String {
    if raw.starts_with(&[0xFF, 0xFE]) {
        let (chunks, _) = raw[2..].as_chunks::<2>();
        let units: Vec<u16> = chunks
            .iter()
            .map(|chunk| u16::from_le_bytes(*chunk))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    if raw.starts_with(&[0xFE, 0xFF]) {
        let (chunks, _) = raw[2..].as_chunks::<2>();
        let units: Vec<u16> = chunks
            .iter()
            .map(|chunk| u16::from_be_bytes(*chunk))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    let raw = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(raw);
    String::from_utf8_lossy(raw).into_owned()
}

/// 任务缺失时用部署树模板重建 XML（替换 `{{DIR}}` 为部署根）。
fn build_task_xml_from_template() -> Option<String> {
    let cwd = std::env::current_dir().ok()?;
    let template = cwd.join(TASK_TEMPLATE_REL);
    let raw = std::fs::read(&template).ok()?;
    let text = decode_text(&raw);
    let root = cwd.parent()?.to_string_lossy().to_string();
    let xml = text.replace("{{DIR}}", &root);
    set_logon_trigger_enabled(&xml, true)
}

/// 写临时 XML → `schtasks /create /tn KeyFlux /xml <file> /f`；直启失败则走
/// runas 动词再试。返回临时文件路径（调用方复核状态后清理）。
fn apply_task_xml(xml: &str) -> Option<std::path::PathBuf> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let path =
        std::env::temp_dir().join(format!("keyflux-task-{}-{nanos}.xml", std::process::id()));
    std::fs::write(&path, xml.as_bytes()).ok()?;
    let path_str = path.to_string_lossy().to_string();
    let direct = Command::new("schtasks")
        .args(["/create", "/tn", TASK_NAME, "/xml", &path_str, "/f"])
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false);
    if !direct {
        // 直启失败（如面板未以管理员身份启动）：用 runas 动词再发一次。
        // ShellExecuteW 的 runas 需要绝对路径（相对路径会按 cwd 解析，bin/ 下没有它）。
        let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
        let schtasks = std::env::var_os("SystemRoot")
            .map(std::path::PathBuf::from)
            .map(|root| root.join("System32").join("schtasks.exe"))
            .filter(|path| path.is_file())
            .unwrap_or_else(|| std::path::PathBuf::from("schtasks.exe"));
        let args = ["/create", "/tn", TASK_NAME, "/xml", &path_str, "/f"];
        if !crate::platform::elevation::spawn_elevated(&schtasks, &args, &cwd) {
            crate::devlog!("task: runas schtasks 失败");
        }
    }
    Some(path)
}

/// 设置开机自启（`LogonTrigger` 启用/禁用），返回**复核后**是否生效。
///
/// 任务缺失时：关闭视为成功（本来就未启用）；开启则按模板重建任务。
pub fn set_logon_startup(enabled: bool) -> bool {
    if is_fixture() {
        return true;
    }
    let xml = match read_task_xml() {
        Some(xml) => match set_logon_trigger_enabled(&xml, enabled) {
            Some(xml) => xml,
            None => {
                crate::devlog!("task: 现有任务 XML 缺少 LogonTrigger");
                return false;
            }
        },
        None => {
            if !enabled {
                return true;
            }
            match build_task_xml_from_template() {
                Some(xml) => xml,
                None => {
                    crate::devlog!("task: 任务不存在且模板不可用，无法开启开机自启");
                    return false;
                }
            }
        }
    };
    let Some(temp) = apply_task_xml(&xml) else {
        crate::devlog!("task: 写临时 XML 失败");
        return false;
    };
    // 直启立即生效；runas 路径是异步的 —— 统一轮询复核，最多 3 秒。
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut ok = false;
    loop {
        if logon_startup_enabled() == enabled {
            ok = true;
            break;
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = std::fs::remove_file(&temp);
    if !ok {
        crate::devlog!("task: 设置开机自启 {enabled} 后复核未生效");
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENABLED_IMPLICIT: &str =
        r#"<Triggers><LogonTrigger><Delay>PT3S</Delay></LogonTrigger></Triggers>"#;
    const ENABLED_EXPLICIT: &str = concat!(
        r#"<Triggers><LogonTrigger><Enabled>true</Enabled>"#,
        r#"<Delay>PT3S</Delay></LogonTrigger></Triggers>"#
    );
    const DISABLED: &str = concat!(
        r#"<Triggers><LogonTrigger><Delay>PT3S</Delay>"#,
        r#"<Enabled>false</Enabled></LogonTrigger></Triggers>"#
    );

    #[test]
    fn parses_trigger_state_with_default_enabled() {
        assert_eq!(logon_trigger_enabled(ENABLED_IMPLICIT), Some(true));
        assert_eq!(logon_trigger_enabled(ENABLED_EXPLICIT), Some(true));
        assert_eq!(logon_trigger_enabled(DISABLED), Some(false));
        assert_eq!(logon_trigger_enabled("<Task></Task>"), None);
    }

    #[test]
    fn set_trigger_enabled_replaces_or_inserts_and_roundtrips() {
        let off = set_logon_trigger_enabled(ENABLED_IMPLICIT, false).unwrap();
        assert_eq!(logon_trigger_enabled(&off), Some(false));
        assert!(off.contains("<Enabled>false</Enabled>"));

        let on = set_logon_trigger_enabled(DISABLED, true).unwrap();
        assert_eq!(logon_trigger_enabled(&on), Some(true));
        assert!(on.contains("<Enabled>true</Enabled>"));
        assert!(!on.contains("false"));

        assert_eq!(set_logon_trigger_enabled("<Task></Task>", false), None);
    }

    #[test]
    fn decode_text_handles_utf16le_bom_and_utf8() {
        let text = "<Task>{{DIR}}</Task>";
        let mut utf16 = vec![0xFF, 0xFE];
        for unit in text.encode_utf16() {
            utf16.extend_from_slice(&unit.to_le_bytes());
        }
        assert_eq!(decode_text(&utf16), text);
        assert_eq!(decode_text(text.as_bytes()), text);
        let mut utf8_bom = vec![0xEF, 0xBB, 0xBF];
        utf8_bom.extend_from_slice(text.as_bytes());
        assert_eq!(decode_text(&utf8_bom), text);
    }
}
