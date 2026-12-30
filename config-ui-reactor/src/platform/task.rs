//! 「开机自启是否启用」与「拉起引擎」的唯一入口（`Settings` 面板后端）。
//!
//! # 为什么不再调 `schtasks.exe`
//!
//! 2026-12-30 实测：本机 `schtasks.exe` 对**任何**参数（含 `/?`）都立即退出 -1、
//! stdout/stderr 全空；计划任务本身健康（COM `IRegisteredTask::Run` 能正常拉起
//! 引擎）。面板与 launcher 因此全部失灵。改用计划任务 COM API（`Schedule.Service`）
//! 做查询 / 回写 / 重建 / 运行四件事，不依赖任何外部进程。
//!
//! COM 细节收敛在 `kf_win::api::task`（本 crate 零 unsafe）。

/// 计划任务名（与 launcher / api-parity 同一真源）。
const TASK_NAME: &str = "KeyFlux";

/// 模板相对部署树 `bin/`（`settings.exe` 的 cwd）。
const TASK_TEMPLATE_REL: &str = "templates/KeyFlux-task.xml";

fn is_fixture() -> bool {
    std::env::var("KEYFLUX_API_PARITY").as_deref() == Ok("1")
}

/// 任务 XML 的拆解：声明与 `<Task …>` 开标签、内部内容、闭标签。
///
/// `logon_trigger_enabled` / `set_logon_trigger_enabled` 只认 `<LogonTrigger>` 这类
/// 子元素，直接改 `inner`；回写时按原样拼回完整 XML，保留 XML 声明与命名空间
/// （`RegisterTask` 只收完整 XML）。
struct TaskXml {
    /// 声明（`<?xml …?>`）与 `<Task …>` 开标签（含属性）。
    open_tag: String,
    /// 外层 `</Task>` 之前的全部内容。
    inner: String,
    /// 闭标签（含 `</Task>`）。
    close_tag: String,
}

impl TaskXml {
    fn parse(xml: &str) -> Option<Self> {
        let tag_start = xml.find("<Task")?;
        let open_end = tag_start + xml[tag_start..].find('>')? + 1;
        let close_start = xml.rfind("</Task>")?;
        if close_start < open_end {
            return None;
        }
        Some(Self {
            open_tag: xml[..open_end].to_string(),
            inner: xml[open_end..close_start].to_string(),
            close_tag: xml[close_start..].to_string(),
        })
    }

    fn render(&self) -> String {
        format!("{}{}{}", self.open_tag, self.inner, self.close_tag)
    }
}

/// 读取计划任务完整 XML；任务不存在 / 夹具模式回 `None`。
fn read_task_xml() -> Option<String> {
    if is_fixture() {
        return None;
    }
    let handle = kf_win::api::task::task_connect()?;
    kf_win::api::task::task_get_xml(&handle, TASK_NAME)
}

/// 开机自启是否生效（`LogonTrigger` 启用）。任务不存在或查询失败一律 `false`。
pub fn logon_startup_enabled() -> bool {
    if is_fixture() {
        return false;
    }
    read_task_xml()
        .as_deref()
        .and_then(TaskXml::parse)
        .map(|task| logon_trigger_enabled(&task.inner).unwrap_or(false))
        .unwrap_or(false)
}

/// 任务缺失时用部署树模板重建 XML（替换 `{{DIR}}` 为部署根；`LogonTrigger` 启用）。
fn build_task_xml_from_template() -> Option<String> {
    let cwd = std::env::current_dir().ok()?;
    let template = cwd.join(TASK_TEMPLATE_REL);
    let raw = std::fs::read(&template).ok()?;
    let text = decode_text(&raw);
    let root = cwd.parent()?.to_string_lossy().to_string();
    let xml = text.replace("{{DIR}}", &root);
    set_logon_trigger_enabled(&xml, true)
}

/// 写回完整任务 XML（`RegisterTask` 覆盖）。返回是否成功。
fn register_task_xml(xml: &str) -> bool {
    let Some(handle) = kf_win::api::task::task_connect() else {
        return false;
    };
    kf_win::api::task::task_register(&handle, TASK_NAME, xml)
}

/// 设置开机自启（`LogonTrigger` 启用/禁用），返回**复核后**是否生效。
///
/// 任务缺失时：关闭视为成功（本来就未启用）；开启则按模板重建任务。
pub fn set_logon_startup(enabled: bool) -> bool {
    if is_fixture() {
        return true;
    }
    let Some(task) = read_task_xml().as_deref().and_then(TaskXml::parse) else {
        if !enabled {
            return true;
        }
        return match build_task_xml_from_template() {
            Some(xml) => {
                let ok = register_task_xml(&xml);
                if !ok {
                    crate::devlog!("task: 任务不存在且模板注册失败，无法开启开机自启");
                }
                ok && logon_startup_enabled() == enabled
            }
            None => {
                crate::devlog!("task: 任务不存在且模板不可用，无法开启开机自启");
                false
            }
        };
    };
    let Some(new_inner) = set_logon_trigger_enabled(&task.inner, enabled) else {
        crate::devlog!("task: 现有任务 XML 缺少 LogonTrigger");
        return false;
    };
    let xml = TaskXml {
        inner: new_inner,
        ..task
    }
    .render();
    if !register_task_xml(&xml) {
        crate::devlog!("task: 注册计划任务失败");
        return false;
    }
    // RegisterTask 直启即生效；复核一次防假成功。
    let ok = logon_startup_enabled() == enabled;
    if !ok {
        crate::devlog!("task: 设置开机自启 {enabled} 后复核未生效");
    }
    ok
}

/// 触发计划任务（等价于旧 `KeyFlux.exe` 里的 `schtasks /run`；launcher 与
/// 面板「重启引擎」链路的统一下层）。夹具模式直接回 `true`。
pub fn run_task() -> bool {
    if is_fixture() {
        return true;
    }
    let Some(handle) = kf_win::api::task::task_connect() else {
        return false;
    };
    kf_win::api::task::task_run(&handle, TASK_NAME)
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

/// 解码模板文件（UTF-16LE/BE 带 BOM 或 UTF-8）。
pub fn decode_text(raw: &[u8]) -> String {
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

    const FULL_XML: &str = r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.3" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Triggers><LogonTrigger><Delay>PT3S</Delay></LogonTrigger></Triggers>
  <Actions Context="Author"><Exec><Command>kf-engine.exe</Command></Exec></Actions>
</Task>"#;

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

    #[test]
    fn task_xml_parse_keeps_declaration_open_tag_and_body() {
        let task = TaskXml::parse(FULL_XML).unwrap();
        assert!(task.open_tag.starts_with("<?xml"));
        assert!(task.open_tag.contains("<Task version=\"1.3\""));
        assert!(task.inner.contains("<LogonTrigger>"));
        assert_eq!(task.close_tag, "</Task>");
        assert_eq!(logon_trigger_enabled(&task.inner), Some(true));
    }

    #[test]
    fn task_xml_toggle_roundtrip_preserves_namespace() {
        let task = TaskXml::parse(FULL_XML).unwrap();
        let inner = set_logon_trigger_enabled(&task.inner, false).unwrap();
        let rendered = TaskXml { inner, ..task }.render();
        assert_eq!(logon_trigger_enabled(&rendered), Some(false));
        assert!(
            rendered.contains("xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\"")
        );
        assert!(rendered.ends_with("</Task>"));
    }

    #[test]
    fn task_xml_parse_rejects_garbage() {
        assert!(TaskXml::parse("<Foo/>").is_none());
        assert!(TaskXml::parse("<Task>").is_none());
        assert!(TaskXml::parse("").is_none());
    }
}
