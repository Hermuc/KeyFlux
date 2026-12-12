//! 内置 Rust 查询 provider：替代查询型 Lua 插件的每键回调。
//!
//! 当前：winsettings（s）、syscmd（>）。后续 unitconv/calculator 等按同一模式加入。
//! 通过 kf_core::query::parse 做前缀路由，命中后直接把候选写进 luahost 的
//! suggest 队列（与 kf.suggest.show 的最终数据同构），不走子进程。

use std::path::PathBuf;
use std::sync::OnceLock;

use kf_core::query;

use crate::suggest::{SuggestAction, SuggestRow};

static SETTINGS_PATH: OnceLock<PathBuf> = OnceLock::new();

/// 启动时注入 plugin-settings.json 路径（websearch 等 provider 读用户设置）。
pub fn init(settings_path: PathBuf) {
    let _ = SETTINGS_PATH.set(settings_path);
}

fn setting(plugin_id: &str, key: &str) -> Option<String> {
    let path = SETTINGS_PATH.get()?;
    let text = std::fs::read_to_string(path).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    value
        .get(format!("{plugin_id}:{key}"))
        .and_then(|v| v.as_str())
        .map(str::to_string)
}

struct SettingItem {
    keywords: &'static str,
    name: &'static str,
    uri: &'static str,
}

struct SyscmdItem {
    key: &'static str,
    name: &'static str,
    target: &'static str,
}

const SETTINGS: &[SettingItem] = &[
    SettingItem {
        keywords: "显示 display screen",
        name: "显示",
        uri: "ms-settings:display",
    },
    SettingItem {
        keywords: "夜间 night light",
        name: "夜间模式",
        uri: "ms-settings:nightlight",
    },
    SettingItem {
        keywords: "声音 sound audio",
        name: "声音",
        uri: "ms-settings:sound",
    },
    SettingItem {
        keywords: "通知 notification",
        name: "通知",
        uri: "ms-settings:notifications",
    },
    SettingItem {
        keywords: "电源 power battery",
        name: "电源和电池",
        uri: "ms-settings:powersleep",
    },
    SettingItem {
        keywords: "存储 storage",
        name: "存储",
        uri: "ms-settings:storagesense",
    },
    SettingItem {
        keywords: "wifi wlan wangluo 无线",
        name: "WLAN",
        uri: "ms-settings:network-wifi",
    },
    SettingItem {
        keywords: "网络 network",
        name: "网络和 Internet",
        uri: "ms-settings:network",
    },
    SettingItem {
        keywords: "蓝牙 bluetooth",
        name: "蓝牙",
        uri: "ms-settings:bluetooth",
    },
    SettingItem {
        keywords: "打印机 printer",
        name: "打印机和扫描仪",
        uri: "ms-settings:printers",
    },
    SettingItem {
        keywords: "应用 app apps",
        name: "应用和功能",
        uri: "ms-settings:appsfeatures",
    },
    SettingItem {
        keywords: "默认 default",
        name: "默认应用",
        uri: "ms-settings:defaultapps",
    },
    SettingItem {
        keywords: "启动 startup",
        name: "启动应用",
        uri: "ms-settings:startupapps",
    },
    SettingItem {
        keywords: "账户 account",
        name: "账户",
        uri: "ms-settings:yourinfo",
    },
    SettingItem {
        keywords: "时间 time date 日期",
        name: "时间和语言",
        uri: "ms-settings:dateandtime",
    },
    SettingItem {
        keywords: "语言 language",
        name: "语言和区域",
        uri: "ms-settings:regionlanguage",
    },
    SettingItem {
        keywords: "更新 update windows update",
        name: "Windows 更新",
        uri: "ms-settings:windowsupdate",
    },
    SettingItem {
        keywords: "隐私 privacy",
        name: "隐私和安全性",
        uri: "ms-settings:privacy",
    },
    SettingItem {
        keywords: "安全 security defender",
        name: "Windows 安全中心",
        uri: "ms-settings:windowsdefender",
    },
    SettingItem {
        keywords: "开发者 developer",
        name: "开发者选项",
        uri: "ms-settings:developers",
    },
    SettingItem {
        keywords: "远程 remote desktop",
        name: "远程桌面",
        uri: "ms-settings:remotedesktop",
    },
    SettingItem {
        keywords: "鼠标 mouse",
        name: "鼠标",
        uri: "ms-settings:mousetouchpad",
    },
    SettingItem {
        keywords: "键盘 keyboard",
        name: "键盘",
        uri: "ms-settings:keyboard",
    },
    SettingItem {
        keywords: "字体 font",
        name: "字体",
        uri: "ms-settings:fonts",
    },
    SettingItem {
        keywords: "关于 about",
        name: "关于本机",
        uri: "ms-settings:about",
    },
];

const SYSCMDS: &[SyscmdItem] = &[
    SyscmdItem {
        key: "cmd",
        name: "命令提示符",
        target: "cmd.exe",
    },
    SyscmdItem {
        key: "ps",
        name: "PowerShell",
        target: "powershell.exe",
    },
    SyscmdItem {
        key: "pwsh",
        name: "PowerShell 7",
        target: "pwsh.exe",
    },
    SyscmdItem {
        key: "calc",
        name: "计算器",
        target: "calc.exe",
    },
    SyscmdItem {
        key: "notepad",
        name: "记事本",
        target: "notepad.exe",
    },
    SyscmdItem {
        key: "task",
        name: "任务管理器",
        target: "taskmgr.exe",
    },
    SyscmdItem {
        key: "ctrl",
        name: "控制面板",
        target: "control.exe",
    },
    SyscmdItem {
        key: "reg",
        name: "注册表编辑器",
        target: "regedit.exe",
    },
    SyscmdItem {
        key: "explorer",
        name: "文件资源管理器",
        target: "explorer.exe",
    },
    SyscmdItem {
        key: "mstsc",
        name: "远程桌面",
        target: "mstsc.exe",
    },
    SyscmdItem {
        key: "devmgmt",
        name: "设备管理器",
        target: "devmgmt.msc",
    },
    SyscmdItem {
        key: "diskmgmt",
        name: "磁盘管理",
        target: "diskmgmt.msc",
    },
    SyscmdItem {
        key: "services",
        name: "服务",
        target: "services.msc",
    },
    SyscmdItem {
        key: "eventvwr",
        name: "事件查看器",
        target: "eventvwr.msc",
    },
    SyscmdItem {
        key: "snipping",
        name: "截图工具",
        target: "snippingtool.exe",
    },
    SyscmdItem {
        key: "mspaint",
        name: "画图",
        target: "mspaint.exe",
    },
    SyscmdItem {
        key: "charmap",
        name: "字符映射表",
        target: "charmap.exe",
    },
    SyscmdItem {
        key: "osk",
        name: "屏幕键盘",
        target: "osk.exe",
    },
];

/// 某个内置查询 provider 是否存在（供真实插件测试判定「不是空插件」）。
#[cfg_attr(not(test), allow(dead_code))]
pub fn has_provider(plugin_id: &str) -> bool {
    matches!(
        plugin_id,
        "winsettings"
            | "syscmd"
            | "unitconv"
            | "calculator"
            | "websearch"
            | "killproc"
            | "bookmarks"
            | "appsearch"
    )
}

struct Unit {
    name: &'static str,
    factor: f64,
    kind: &'static str,
}

const UNITS: &[Unit] = &[
    Unit {
        name: "mm",
        factor: 0.001,
        kind: "length",
    },
    Unit {
        name: "cm",
        factor: 0.01,
        kind: "length",
    },
    Unit {
        name: "dm",
        factor: 0.1,
        kind: "length",
    },
    Unit {
        name: "m",
        factor: 1.0,
        kind: "length",
    },
    Unit {
        name: "km",
        factor: 1000.0,
        kind: "length",
    },
    Unit {
        name: "in",
        factor: 0.0254,
        kind: "length",
    },
    Unit {
        name: "ft",
        factor: 0.3048,
        kind: "length",
    },
    Unit {
        name: "yd",
        factor: 0.9144,
        kind: "length",
    },
    Unit {
        name: "mi",
        factor: 1609.344,
        kind: "length",
    },
    Unit {
        name: "nmi",
        factor: 1852.0,
        kind: "length",
    },
    Unit {
        name: "mg",
        factor: 0.000001,
        kind: "mass",
    },
    Unit {
        name: "g",
        factor: 0.001,
        kind: "mass",
    },
    Unit {
        name: "kg",
        factor: 1.0,
        kind: "mass",
    },
    Unit {
        name: "t",
        factor: 1000.0,
        kind: "mass",
    },
    Unit {
        name: "oz",
        factor: 0.028349523125,
        kind: "mass",
    },
    Unit {
        name: "lb",
        factor: 0.45359237,
        kind: "mass",
    },
    Unit {
        name: "b",
        factor: 1.0,
        kind: "data",
    },
    Unit {
        name: "kb",
        factor: 1024.0,
        kind: "data",
    },
    Unit {
        name: "mb",
        factor: 1_048_576.0,
        kind: "data",
    },
    Unit {
        name: "gb",
        factor: 1_073_741_824.0,
        kind: "data",
    },
    Unit {
        name: "tb",
        factor: 1_099_511_627_776.0,
        kind: "data",
    },
    Unit {
        name: "ms",
        factor: 0.001,
        kind: "time",
    },
    Unit {
        name: "s",
        factor: 1.0,
        kind: "time",
    },
    Unit {
        name: "min",
        factor: 60.0,
        kind: "time",
    },
    Unit {
        name: "h",
        factor: 3600.0,
        kind: "time",
    },
    Unit {
        name: "d",
        factor: 86400.0,
        kind: "time",
    },
    Unit {
        name: "wk",
        factor: 604800.0,
        kind: "time",
    },
    Unit {
        name: "mps",
        factor: 1.0,
        kind: "speed",
    },
    Unit {
        name: "kmh",
        factor: 1.0 / 3.6,
        kind: "speed",
    },
    Unit {
        name: "mph",
        factor: 0.44704,
        kind: "speed",
    },
    Unit {
        name: "kn",
        factor: 0.514444,
        kind: "speed",
    },
];

fn canon_unit(input: &str) -> String {
    let u = input.to_lowercase();
    match u.as_str() {
        "米" => "m",
        "千米" | "公里" => "km",
        "厘米" => "cm",
        "毫米" => "mm",
        "英寸" => "in",
        "英尺" => "ft",
        "码" => "yd",
        "英里" => "mi",
        "克" => "g",
        "千克" | "公斤" => "kg",
        "吨" => "t",
        "磅" => "lb",
        "盎司" => "oz",
        "字节" => "b",
        "秒" => "s",
        "分钟" => "min",
        "小时" => "h",
        "天" => "d",
        "摄氏度" | "celsius" => "c",
        "华氏度" | "fahrenheit" => "f",
        "开尔文" | "kelvin" => "k",
        "meter" | "metre" | "meters" => "m",
        "kilometer" | "kilometers" => "km",
        "kilogram" | "kilograms" => "kg",
        "gram" | "grams" => "g",
        "pound" | "pounds" => "lb",
        "byte" | "bytes" => "b",
        "second" | "seconds" => "s",
        "minute" | "minutes" => "min",
        "hour" | "hours" => "h",
        other => other,
    }
    .to_string()
}

fn fmt_number(v: f64) -> String {
    if v.is_nan() {
        return "NaN".to_string();
    }
    if v.is_infinite() {
        return if v > 0.0 { "∞" } else { "-∞" }.to_string();
    }
    if v.fract() == 0.0 && v.abs() < 1e15 {
        return format!("{v:.0}");
    }
    let mut s = format!("{v:.6}");
    while s.contains('.') && s.ends_with('0') {
        s.pop();
    }
    if s.ends_with('.') {
        s.pop();
    }
    s
}

type TempConversion = (fn(f64) -> f64, fn(f64) -> f64, &'static str);

/// 解析「数值[空格]源单位 目标单位」，允许 10km mi 这种紧贴写法。
fn split_unit_query(q: &str) -> Option<(String, &str, &str)> {
    let bytes = q.as_bytes();
    let mut end = 0;
    let mut seen_dot = false;
    for (i, b) in bytes.iter().enumerate() {
        if b.is_ascii_digit() || (*b == b'.' && !seen_dot) || (i == 0 && *b == b'-') {
            if *b == b'.' {
                seen_dot = true;
            }
            end = i + 1;
        } else {
            break;
        }
    }
    if end == 0 {
        return None;
    }
    let number = q[..end].to_string();
    let rest = q[end..].trim_start();
    let split = rest.find(char::is_whitespace)?;
    let from = rest[..split].trim();
    let to = rest[split..].trim();
    if from.is_empty() || to.is_empty() {
        return None;
    }
    Some((number, from, to))
}

fn unitconv_query(q: &str) -> bool {
    let q = q.trim();
    if q.is_empty() {
        crate::suggest::set_builtin(
            vec![SuggestRow {
                title: "单位换算：输入 数值 源单位 目标单位".to_string(),
                subtitle: "如 10 km mi、100 c f、5 kg lb、1024 mb gb".to_string(),
                path: String::new(),
                is_folder: false,
            }],
            vec![None],
        );
        return true;
    }
    let Some((value, from_raw, to_raw)) = split_unit_query(q) else {
        crate::suggest::set_builtin(
            vec![SuggestRow {
                title: "格式：u 数值 源单位 目标单位".to_string(),
                subtitle: format!("例：u 10 km mi（你输入了：{q}）"),
                path: String::new(),
                is_folder: false,
            }],
            vec![None],
        );
        return true;
    };
    let Ok(value) = value.parse::<f64>() else {
        crate::suggest::set_builtin(
            vec![SuggestRow {
                title: format!("不是一个数字：{}", value),
                subtitle: "例：u 10 km mi".to_string(),
                path: String::new(),
                is_folder: false,
            }],
            vec![None],
        );
        return true;
    };
    let from = canon_unit(from_raw);
    let to = canon_unit(to_raw);

    // 温度：仿射。
    let temp = |u: &str| -> Option<TempConversion> {
        match u {
            "c" => Some(((|v| v) as fn(f64) -> f64, (|v| v) as fn(f64) -> f64, "°C")),
            "f" => Some((
                (|v| (v - 32.0) * 5.0 / 9.0) as fn(f64) -> f64,
                (|v| v * 9.0 / 5.0 + 32.0) as fn(f64) -> f64,
                "°F",
            )),
            "k" => Some((
                (|v| v - 273.15) as fn(f64) -> f64,
                (|v| v + 273.15) as fn(f64) -> f64,
                "K",
            )),
            _ => None,
        }
    };
    if let (Some((to_c, _, from_label)), Some((_, from_c, to_label))) = (temp(&from), temp(&to)) {
        let out = from_c(to_c(value));
        let result = fmt_number(out);
        let row = SuggestRow {
            title: format!("{}{from_label} = {result}{to_label}", fmt_number(value)),
            subtitle: "回车复制结果".to_string(),
            path: String::new(),
            is_folder: false,
        };
        crate::suggest::set_builtin(vec![row], vec![Some(SuggestAction::Copy(result))]);
        return true;
    }

    let find = |name: &str| UNITS.iter().find(|u| u.name == name);
    let (Some(from_unit), Some(to_unit)) = (find(&from), find(&to)) else {
        crate::suggest::set_builtin(
            vec![SuggestRow {
                title: format!(
                    "不认识的单位：{}",
                    if find(&from).is_none() {
                        from_raw
                    } else {
                        to_raw
                    }
                ),
                subtitle: "试试 km / mi / kg / lb / c / f / mb / gb".to_string(),
                path: String::new(),
                is_folder: false,
            }],
            vec![None],
        );
        return true;
    };
    if from_unit.kind != to_unit.kind {
        crate::suggest::set_builtin(
            vec![SuggestRow {
                title: format!(
                    "不能跨类别换算：{} 属于 {}，{} 属于 {}",
                    from, from_unit.kind, to, to_unit.kind
                ),
                subtitle: "长度/重量/数据/时间/速度 各自独立".to_string(),
                path: String::new(),
                is_folder: false,
            }],
            vec![None],
        );
        return true;
    }
    let out = value * from_unit.factor / to_unit.factor;
    let result = fmt_number(out);
    let row = SuggestRow {
        title: format!("{value} {from_raw} = {result} {to_raw}"),
        subtitle: "回车复制结果".to_string(),
        path: String::new(),
        is_folder: false,
    };
    crate::suggest::set_builtin(vec![row], vec![Some(SuggestAction::Copy(result))]);
    true
}

/// 若 text 命中已知前缀，产出候选并返回 true（本轮由内置 provider 认领）。
pub fn try_query(text: &str) -> bool {
    let known = vec![
        "s".to_string(),
        ">".to_string(),
        "u".to_string(),
        "=".to_string(),
        "g".to_string(),
        "kill".to_string(),
        "b".to_string(),
        "a".to_string(),
    ];
    let parsed = query::parse(text, &known);
    match parsed.prefix.as_deref() {
        Some("s") => winsettings_query(parsed.text.trim()),
        Some(">") => syscmd_query(parsed.text.trim()),
        Some("u") => unitconv_query(parsed.text.trim()),
        Some("=") => calculator_query(parsed.text.trim()),
        Some("g") => websearch_query(parsed.text.trim()),
        Some("kill") => killproc_query(parsed.text.trim()),
        Some("b") => bookmarks_query(parsed.text.trim()),
        Some("a") => appsearch_query(parsed.text.trim()),
        _ => false,
    }
}

fn winsettings_query(q: &str) -> bool {
    let q = q.to_lowercase();
    let mut hits: Vec<(i32, &SettingItem)> = Vec::new();
    for item in SETTINGS {
        let keyword = item.keywords.to_lowercase();
        let name = item.name.to_lowercase();
        let mut score = 0;
        if q.is_empty() {
            score = 1;
        } else {
            for word in keyword.split_whitespace() {
                if word == q {
                    score = 100;
                    break;
                }
                if word.starts_with(&q) {
                    score = score.max(70);
                }
            }
            if score == 0 && name.contains(&q) {
                score = 60;
            }
            if score == 0 && keyword.contains(&q) {
                score = 30;
            }
        }
        if score > 0 {
            hits.push((score, item));
        }
    }
    if q.is_empty() {
        hits.truncate(12);
    } else {
        hits.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| a.1.name.len().cmp(&b.1.name.len()))
        });
        hits.truncate(10);
    }

    if hits.is_empty() {
        crate::suggest::set_builtin(
            vec![SuggestRow {
                title: format!("没找到设置项：{q}"),
                subtitle: "试试 显示 / 电源 / wifi / 更新".to_string(),
                path: String::new(),
                is_folder: false,
            }],
            vec![None],
        );
        return true;
    }

    let mut rows = Vec::with_capacity(hits.len());
    let mut actions = Vec::with_capacity(hits.len());
    for (_, item) in hits {
        rows.push(SuggestRow {
            title: item.name.to_string(),
            subtitle: item.uri.to_string(),
            path: item.uri.to_string(),
            is_folder: false,
        });
        actions.push(Some(SuggestAction::Open {
            target: item.uri.to_string(),
            args: None,
        }));
    }
    crate::suggest::set_builtin(rows, actions);
    true
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AppEntry {
    label: String,
    path: String,
}

fn collect_apps_from(root: &std::path::Path, out: &mut Vec<AppEntry>) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if metadata.is_dir() {
            collect_apps_from(&path, out);
            continue;
        }
        if !metadata.is_file() {
            continue;
        }
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        if !matches!(
            ext.to_ascii_lowercase().as_str(),
            "lnk" | "exe" | "appref-ms"
        ) {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if stem.trim().is_empty() {
            continue;
        }
        out.push(AppEntry {
            label: stem.to_string(),
            path: path.to_string_lossy().into_owned(),
        });
    }
}

fn scan_start_menu() -> Vec<AppEntry> {
    let mut apps = Vec::new();
    let mut roots = Vec::new();
    if let Ok(program_data) = std::env::var("ProgramData") {
        roots.push(
            std::path::Path::new(&program_data).join("Microsoft\\Windows\\Start Menu\\Programs"),
        );
    }
    if let Ok(appdata) = std::env::var("APPDATA") {
        roots.push(std::path::Path::new(&appdata).join("Microsoft\\Windows\\Start Menu\\Programs"));
    }
    for root in roots {
        collect_apps_from(&root, &mut apps);
    }
    apps.sort_by(|a, b| {
        a.label
            .to_lowercase()
            .cmp(&b.label.to_lowercase())
            .then_with(|| a.path.cmp(&b.path))
    });
    apps.dedup_by(|a, b| a.label.eq_ignore_ascii_case(&b.label));
    apps
}

fn search_apps(apps: &[AppEntry], q: &str) -> Vec<AppEntry> {
    let q = q.to_lowercase();
    let mut hits: Vec<(i32, &AppEntry)> = Vec::new();
    for app in apps {
        let label = app.label.to_lowercase();
        let path = app.path.to_lowercase();
        let score = if label == q {
            100
        } else if label.starts_with(&q) {
            80
        } else if label.contains(&q) {
            60
        } else if path.contains(&q) {
            30
        } else {
            0
        };
        if score > 0 {
            hits.push((score, app));
        }
    }
    hits.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.label.len().cmp(&b.1.label.len()))
            .then_with(|| a.1.label.cmp(&b.1.label))
    });
    hits.into_iter()
        .take(12)
        .map(|(_, app)| app.clone())
        .collect()
}

fn appsearch_query(q: &str) -> bool {
    let q = q.trim();
    if q.is_empty() {
        crate::suggest::set_builtin(
            vec![SuggestRow {
                title: "应用搜索：输入应用名".to_string(),
                subtitle: "如 a 微信、a code、a chrome".to_string(),
                path: String::new(),
                is_folder: false,
            }],
            vec![None],
        );
        return true;
    }
    let apps = scan_start_menu();
    if apps.is_empty() {
        crate::suggest::set_builtin(
            vec![SuggestRow {
                title: "没有扫描到开始菜单应用".to_string(),
                subtitle: "检查开始菜单目录是否存在；裸 exe 不在本 MVP 范围".to_string(),
                path: String::new(),
                is_folder: false,
            }],
            vec![None],
        );
        return true;
    }
    let hits = search_apps(&apps, q);
    if hits.is_empty() {
        crate::suggest::set_builtin(
            vec![SuggestRow {
                title: format!("没找到应用：{q}"),
                subtitle: format!("开始菜单里共 {} 个应用；试试更短的名字", apps.len()),
                path: String::new(),
                is_folder: false,
            }],
            vec![None],
        );
        return true;
    }
    let mut rows = Vec::with_capacity(hits.len());
    let mut actions = Vec::with_capacity(hits.len());
    for app in hits {
        rows.push(SuggestRow {
            title: app.label,
            subtitle: app.path.clone(),
            path: app.path.clone(),
            is_folder: false,
        });
        actions.push(Some(SuggestAction::Open {
            target: app.path,
            args: None,
        }));
    }
    crate::suggest::set_builtin(rows, actions);
    true
}

fn collect_bookmarks(value: &serde_json::Value, out: &mut Vec<(String, String)>) {
    match value {
        serde_json::Value::Object(map) => {
            if map.get("type").and_then(|v| v.as_str()) == Some("url") {
                if let (Some(name), Some(url)) = (
                    map.get("name").and_then(|v| v.as_str()),
                    map.get("url").and_then(|v| v.as_str()),
                ) {
                    if url.starts_with("http")
                        || url.starts_with("file://")
                        || url.starts_with("chrome")
                    {
                        out.push((name.to_string(), url.to_string()));
                    }
                }
            }
            for child in map.values() {
                collect_bookmarks(child, out);
            }
        }
        serde_json::Value::Array(items) => {
            for child in items {
                collect_bookmarks(child, out);
            }
        }
        _ => {}
    }
}

fn load_bookmarks() -> Vec<(String, String)> {
    let mut out = Vec::new();
    let Ok(local) = std::env::var("LOCALAPPDATA") else {
        return out;
    };
    for rel in [
        "Google\\Chrome\\User Data\\Default\\Bookmarks",
        "Microsoft\\Edge\\User Data\\Default\\Bookmarks",
    ] {
        let Ok(text) = std::fs::read_to_string(std::path::Path::new(&local).join(rel)) else {
            continue;
        };
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
            collect_bookmarks(&value, &mut out);
        }
    }
    out
}

fn bookmarks_query(q: &str) -> bool {
    let q = q.trim().to_lowercase();
    if q.is_empty() {
        crate::suggest::set_builtin(
            vec![SuggestRow {
                title: "书签搜索：输入关键词".to_string(),
                subtitle: "如 b github、b 文档。支持 Chrome 与 Edge".to_string(),
                path: String::new(),
                is_folder: false,
            }],
            vec![None],
        );
        return true;
    }
    let all = load_bookmarks();
    if all.is_empty() {
        crate::suggest::set_builtin(
            vec![SuggestRow {
                title: "没有读到书签".to_string(),
                subtitle: "需要 Chrome/Edge 有过书签记录".to_string(),
                path: String::new(),
                is_folder: false,
            }],
            vec![None],
        );
        return true;
    }
    let mut hits: Vec<(i32, &(String, String))> = Vec::new();
    for item in &all {
        let name = item.0.to_lowercase();
        let url = item.1.to_lowercase();
        let score = if name == q {
            100
        } else if name.starts_with(&q) {
            80
        } else if name.contains(&q) {
            60
        } else if url.contains(&q) {
            30
        } else {
            0
        };
        if score > 0 {
            hits.push((score, item));
        }
    }
    if hits.is_empty() {
        crate::suggest::set_builtin(
            vec![SuggestRow {
                title: format!("没找到书签：{q}"),
                subtitle: format!("共 {} 条书签", all.len()),
                path: String::new(),
                is_folder: false,
            }],
            vec![None],
        );
        return true;
    }
    hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1 .0.len().cmp(&b.1 .0.len())));
    hits.truncate(12);
    let mut rows = Vec::with_capacity(hits.len());
    let mut actions = Vec::with_capacity(hits.len());
    for (_, (name, url)) in hits {
        rows.push(SuggestRow {
            title: name.clone(),
            subtitle: url.clone(),
            path: url.clone(),
            is_folder: false,
        });
        actions.push(Some(SuggestAction::Open {
            target: url.clone(),
            args: None,
        }));
    }
    crate::suggest::set_builtin(rows, actions);
    true
}

fn killproc_query(q: &str) -> bool {
    let q = q.to_lowercase();
    let windows = crate::winexec::list_visible_windows(500);
    if windows.is_empty() {
        crate::suggest::set_builtin(
            vec![SuggestRow {
                title: "枚举窗口失败".to_string(),
                subtitle: "没有可见窗口；后台进程不在本插件范围".to_string(),
                path: String::new(),
                is_folder: false,
            }],
            vec![None],
        );
        return true;
    }
    if q.is_empty() {
        crate::suggest::set_builtin(
            vec![SuggestRow {
                title: "结束进程：输入进程名".to_string(),
                subtitle: "如 kill chrome、kill code。只列出有窗口的进程".to_string(),
                path: String::new(),
                is_folder: false,
            }],
            vec![None],
        );
        return true;
    }

    const PROTECTED: &[&str] = &[
        "explorer.exe",
        "csrss.exe",
        "winlogon.exe",
        "services.exe",
        "lsass.exe",
        "svchost.exe",
        "dwm.exe",
        "wininit.exe",
        "system",
        "keyflux.exe",
        "keyflux-commandinput.exe",
    ];

    let mut order: Vec<String> = Vec::new();
    let mut counts: std::collections::HashMap<String, (usize, String)> =
        std::collections::HashMap::new();
    for window in &windows {
        let exe = window.exe.to_lowercase();
        if exe.is_empty() || window.title.is_empty() {
            continue;
        }
        let entry = counts.entry(exe.clone()).or_insert_with(|| {
            order.push(exe.clone());
            (0, window.title.clone())
        });
        entry.0 += 1;
    }

    let mut rows = Vec::new();
    let mut actions = Vec::new();
    let mut protected_hits = Vec::new();
    for exe in &order {
        let (count, sample) = &counts[exe];
        let hit = exe.contains(&q)
            || windows.iter().any(|window| {
                window.exe.to_lowercase() == *exe && window.title.to_lowercase().contains(&q)
            });
        if !hit {
            continue;
        }
        if PROTECTED.contains(&exe.as_str()) {
            protected_hits.push(exe.clone());
            continue;
        }
        if rows.len() >= 10 {
            continue;
        }
        rows.push(SuggestRow {
            title: format!("{exe}   （回车结束）"),
            subtitle: format!("{count} 个窗口 · {sample}"),
            path: String::new(),
            is_folder: false,
        });
        actions.push(Some(SuggestAction::Open {
            target: "taskkill.exe".to_string(),
            args: Some(format!("/IM {exe} /F")),
        }));
    }

    if rows.is_empty() {
        let (title, subtitle) = if protected_hits.is_empty() {
            (
                format!("没有匹配的进程：{q}"),
                "只列出有可见窗口的进程；后台进程不在范围内".to_string(),
            )
        } else {
            (
                format!("受保护的系统进程：{}", protected_hits.join(", ")),
                "结束它会破坏系统或 KeyFlux 自身，本插件不提供".to_string(),
            )
        };
        rows.push(SuggestRow {
            title,
            subtitle,
            path: String::new(),
            is_folder: false,
        });
        actions.push(None);
    }
    crate::suggest::set_builtin(rows, actions);
    true
}

fn websearch_query(q: &str) -> bool {
    if q.is_empty() {
        crate::suggest::set_builtin(
            vec![SuggestRow {
                title: "网页搜索：输入关键词".to_string(),
                subtitle: "如 g rust 教程".to_string(),
                path: String::new(),
                is_folder: false,
            }],
            vec![None],
        );
        return true;
    }
    let engine = setting("websearch", "engine").unwrap_or_else(|| "bing".to_string());
    let (name, template) = match engine.as_str() {
        "google" => ("Google", "https://www.google.com/search?q={}"),
        "baidu" => ("百度", "https://www.baidu.com/s?wd={}"),
        "duckduckgo" => ("DuckDuckGo", "https://duckduckgo.com/?q={}"),
        _ => ("Bing", "https://www.bing.com/search?q={}"),
    };
    let encoded = kf_core::uriencode::uri_encode(q);
    let url = template.replace("{}", &encoded);
    crate::suggest::set_builtin(
        vec![SuggestRow {
            title: format!("用 {name} 搜索「{q}」"),
            subtitle: "回车在浏览器打开".to_string(),
            path: url.clone(),
            is_folder: false,
        }],
        vec![Some(SuggestAction::Open {
            target: url,
            args: None,
        })],
    );
    true
}

fn calculator_query(q: &str) -> bool {
    if q.trim().is_empty() {
        crate::suggest::set_builtin(
            vec![SuggestRow {
                title: "计算器：输入算式".to_string(),
                subtitle: "如 1+2*3、(1+2)*3、2^10".to_string(),
                path: String::new(),
                is_folder: false,
            }],
            vec![None],
        );
        return true;
    }
    match crate::calculator::evaluate(q) {
        Ok(value) => {
            let out = crate::calculator::fmt_number(value);
            crate::suggest::set_builtin(
                vec![SuggestRow {
                    title: format!("{q} = {out}"),
                    subtitle: "回车复制结果".to_string(),
                    path: String::new(),
                    is_folder: false,
                }],
                vec![Some(SuggestAction::Copy(out))],
            );
        }
        Err(error) => {
            crate::suggest::set_builtin(
                vec![SuggestRow {
                    title: format!("算不了：{error}"),
                    subtitle: format!("原始输入：{q}"),
                    path: String::new(),
                    is_folder: false,
                }],
                vec![None],
            );
        }
    }
    true
}

fn syscmd_query(q: &str) -> bool {
    let q = q.to_lowercase();
    let mut rows = Vec::new();
    let mut actions = Vec::new();
    for item in SYSCMDS {
        if rows.len() >= 10 {
            break;
        }
        let hit = q.is_empty() || item.key.starts_with(&q) || item.name.to_lowercase().contains(&q);
        if hit {
            rows.push(SuggestRow {
                title: format!("{:<8} {}", item.key, item.name),
                subtitle: item.target.to_string(),
                path: item.target.to_string(),
                is_folder: false,
            });
            actions.push(Some(SuggestAction::Open {
                target: item.target.to_string(),
                args: None,
            }));
        }
    }
    if rows.is_empty() {
        rows.push(SuggestRow {
            title: format!("没有匹配的系统命令：{q}"),
            subtitle: "试试 >cmd / >task / >ctrl".to_string(),
            path: String::new(),
            is_folder: false,
        });
        actions.push(None);
    }
    crate::suggest::set_builtin(rows, actions);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_winsettings_prefix() {
        crate::suggest::clear_rows();
        crate::suggest::clear_actions();
        assert!(try_query("s wifi"));
        let row = crate::suggest::row(0).expect("应有候选");
        assert_eq!(row.title, "WLAN");
        assert_eq!(row.path, "ms-settings:network-wifi");
    }

    #[test]
    fn matches_syscmd_prefix() {
        crate::suggest::clear_rows();
        crate::suggest::clear_actions();
        assert!(try_query("> task"));
        let row = crate::suggest::row(0).expect("应有候选");
        assert!(row.title.contains("task"));
        assert_eq!(row.path, "taskmgr.exe");
    }

    #[test]
    fn matches_unitconv_prefix() {
        crate::suggest::clear_rows();
        crate::suggest::clear_actions();
        assert!(try_query("u 10 km mi"));
        let row = crate::suggest::row(0).expect("应有候选");
        assert!(row.title.contains("10 km ="));
    }

    #[test]
    fn matches_calculator_prefix() {
        crate::suggest::clear_rows();
        crate::suggest::clear_actions();
        assert!(try_query("=1+2*3"));
        let row = crate::suggest::row(0).expect("应有候选");
        assert_eq!(row.title, "1+2*3 = 7");
    }

    #[test]
    fn unitconv_accepts_compact_number() {
        crate::suggest::clear_rows();
        crate::suggest::clear_actions();
        assert!(try_query("u 10km mi"));
        let row = crate::suggest::row(0).expect("应有候选");
        assert!(row.title.contains("10 km ="));
    }

    #[test]
    fn appsearch_collects_and_ranks_start_menu_entries() {
        let root = std::env::temp_dir().join(format!("kf-appsearch-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("Code.lnk"), b"").unwrap();
        std::fs::write(root.join("sub").join("Calculator.lnk"), b"").unwrap();
        std::fs::write(root.join("readme.txt"), b"").unwrap();

        let mut apps = Vec::new();
        collect_apps_from(&root, &mut apps);
        assert_eq!(apps.len(), 2, "只收 lnk/exe/appref-ms: {apps:?}");
        let hits = search_apps(&apps, "co");
        assert_eq!(hits[0].label, "Code");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn collects_bookmark_urls_without_crossing_folders() {
        let value = serde_json::json!({
            "roots": {
                "bookmark_bar": {
                    "children": [
                        {"type":"folder","name":"软件博客"},
                        {"type":"url","name":"GitHub","url":"https://github.com"},
                        {"type":"url","name":"本地","url":"file:///D:/x"}
                    ]
                }
            }
        });
        let mut out = Vec::new();
        collect_bookmarks(&value, &mut out);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].0, "GitHub");
        assert_eq!(out[1].0, "本地");
    }

    #[test]
    fn matches_bookmarks_prefix() {
        crate::suggest::clear_rows();
        crate::suggest::clear_actions();
        assert!(try_query("b github"));
    }

    #[test]
    fn matches_killproc_prefix() {
        crate::suggest::clear_rows();
        crate::suggest::clear_actions();
        assert!(try_query("kill chrome"));
    }

    #[test]
    fn matches_websearch_prefix() {
        crate::suggest::clear_rows();
        crate::suggest::clear_actions();
        assert!(try_query("g rust"));
        let row = crate::suggest::row(0).expect("应有候选");
        assert!(row.title.contains("rust"));
        assert!(row.path.starts_with("https://"));
    }

    #[test]
    fn ignores_other_prefixes() {
        assert!(!try_query("x wifi"));
        assert!(!try_query("wifi"));
    }

    // ═══════════════════════════════════════════════════════════
    // 移除剪贴板历史后的相邻功能回归（2026-12-12）
    //
    // 背景：clipstore/clipwatch/clipcmd/clipwin/clipboard_history 整条链路
    // 已删除，但**取词快照**（clipboard_win）与**写剪贴板**（Permission::Clipboard）
    // 被有意保留 —— 划词翻译与「回车复制结果」依赖它们。
    // 这组测试守住「删历史没伤到用剪贴板」这条边界。
    // ═══════════════════════════════════════════════════════════

    /// 应用搜索：输入 a 前缀应产出候选（appsearch provider 未被波及）。
    #[test]
    fn regression_appsearch_still_works_after_clipboard_removal() {
        crate::suggest::clear_rows();
        crate::suggest::clear_actions();
        let claimed = try_query("a ");
        assert!(claimed, "a 前缀应被 appsearch provider 认领");
    }

    /// 计算器：=1+2 必须算出 3，且回车动作是「复制到剪贴板」。
    ///
    /// 这条同时证明两件事：
    /// 1. calculator provider 正常（未受删历史影响）
    /// 2. SuggestAction::Copy 仍在 —— 即 Permission::Clipboard 那条能力链还在
    #[test]
    fn regression_calculator_copies_result_to_clipboard() {
        crate::suggest::clear_rows();
        crate::suggest::clear_actions();
        assert!(try_query("=1+2"), "= 前缀应被 calculator 认领");

        let row = crate::suggest::row(0).expect("应有计算结果候选");
        // 标题是「算式 = 结果」的完整形式，结果本身在 Copy 动作里。
        assert_eq!(
            row.title.trim(),
            "1+2 = 3",
            "计算器标题应是「算式 = 结果」，实际 {:?}",
            row.title
        );

        let action = crate::suggest::take_action(0).expect("应有回车动作");
        match action {
            crate::suggest::SuggestAction::Copy(text) => {
                assert_eq!(text.trim(), "3", "复制的应是结果本身");
            }
            other => panic!("计算器的回车动作应是 Copy，实际 {other:?}"),
        }
    }

    /// 单位换算同样产出 Copy 动作（与计算器共用同一条能力链）。
    #[test]
    fn regression_unitconv_still_copies_result() {
        crate::suggest::clear_rows();
        crate::suggest::clear_actions();
        assert!(try_query("u 10 km mi"), "u 前缀应被 unitconv 认领");
        assert!(crate::suggest::row(0).is_some(), "应有换算候选");
        assert!(
            crate::suggest::take_action(0).is_some(),
            "换算候选应带回车动作"
        );
    }

    /// 划词取词依赖的剪贴板快照能力必须还在。
    ///
    /// 只断言「快照能调用」而不断言内容：无剪贴板环境里快照可能是空的，
    /// 但类型存在且可调用才是编译期契约。这条防的是「误删 clipboard_win」。
    #[test]
    fn regression_selection_snapshot_capability_exists() {
        let snap = kf_core::clipboard_win::snapshot();
        let _ = snap;
    }
}
