//! 内置 Rust 查询 provider：替代查询型 Lua 插件的每键回调。
//!
//! 当前：winsettings（s）、syscmd（>）。后续 unitconv/calculator 等按同一模式加入。
//! 通过 kf_core::query::parse 做前缀路由，命中后直接把候选写进 suggest 的
//! suggest 队列（与 kf.suggest.show 的最终数据同构），不走子进程。

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use kf_core::matchscore;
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
    SettingItem {
        keywords: "背景 background wallpaper 壁纸",
        name: "背景",
        uri: "ms-settings:personalization-background",
    },
    SettingItem {
        keywords: "颜色 color accent 主题色",
        name: "颜色",
        uri: "ms-settings:personalization-colors",
    },
    SettingItem {
        keywords: "主题 theme",
        name: "主题",
        uri: "ms-settings:themes",
    },
    SettingItem {
        keywords: "锁屏 lock screen lockscreen",
        name: "锁屏界面",
        uri: "ms-settings:lockscreen",
    },
    SettingItem {
        keywords: "任务栏 taskbar",
        name: "任务栏",
        uri: "ms-settings:taskbar",
    },
    SettingItem {
        keywords: "剪贴板 clipboard",
        name: "剪贴板",
        uri: "ms-settings:clipboard",
    },
    SettingItem {
        keywords: "多任务 multitasking 分屏",
        name: "多任务",
        uri: "ms-settings:multitasking",
    },
    SettingItem {
        keywords: "麦克风 microphone mic",
        name: "麦克风",
        uri: "ms-settings:privacy-microphone",
    },
    SettingItem {
        keywords: "摄像头 camera webcam",
        name: "摄像头隐私",
        uri: "ms-settings:privacy-webcam",
    },
    SettingItem {
        keywords: "位置 location gps",
        name: "位置",
        uri: "ms-settings:privacy-location",
    },
    SettingItem {
        keywords: "语音 speech 语音识别",
        name: "语音",
        uri: "ms-settings:privacy-speech",
    },
    SettingItem {
        keywords: "活动历史 activity history",
        name: "活动历史记录",
        uri: "ms-settings:privacy-activityhistorysyslog",
    },
    SettingItem {
        keywords: "恢复 recovery reset 重置",
        name: "恢复",
        uri: "ms-settings:recovery",
    },
    SettingItem {
        keywords: "激活 activation 产品密钥",
        name: "激活",
        uri: "ms-settings:activation",
    },
    SettingItem {
        keywords: "代理 proxy",
        name: "代理",
        uri: "ms-settings:network-proxy",
    },
    SettingItem {
        keywords: "vpn 虚拟专用网络",
        name: "VPN",
        uri: "ms-settings:network-vpn",
    },
    SettingItem {
        keywords: "以太网 ethernet 有线",
        name: "以太网",
        uri: "ms-settings:network-ethernet",
    },
    SettingItem {
        keywords: "移动热点 hotspot 热点",
        name: "移动热点",
        uri: "ms-settings:network-mobilehotspot",
    },
    SettingItem {
        keywords: "相机 camera",
        name: "相机",
        uri: "ms-settings:camera",
    },
    SettingItem {
        keywords: "笔 pen 手写",
        name: "笔和 Windows Ink",
        uri: "ms-settings:pen",
    },
    SettingItem {
        keywords: "触摸板 touchpad",
        name: "触摸板",
        uri: "ms-settings:touchpad",
    },
    SettingItem {
        keywords: "输入 typing 键盘输入",
        name: "输入",
        uri: "ms-settings:typing",
    },
    SettingItem {
        keywords: "登录 signin password 密码 验证",
        name: "登录选项",
        uri: "ms-settings:signinoptions",
    },
    SettingItem {
        keywords: "无障碍 easeofaccess 辅助功能 accessibility",
        name: "辅助功能",
        uri: "ms-settings:easeofaccess",
    },
    SettingItem {
        keywords: "游戏栏 gamebar xbox",
        name: "Xbox Game Bar",
        uri: "ms-settings:gaming-gamebar",
    },
    SettingItem {
        keywords: "游戏模式 gamemode",
        name: "游戏模式",
        uri: "ms-settings:gaming-gamemode",
    },
    SettingItem {
        keywords: "可选功能 optionalfeatures 添加功能",
        name: "可选功能",
        uri: "ms-settings:optionalfeatures",
    },
    SettingItem {
        keywords: "传递优化 delivery optimization 下载",
        name: "传递优化",
        uri: "ms-settings:delivery-optimization",
    },
    SettingItem {
        keywords: "声音设备 sound devices 输出",
        name: "声音设备",
        uri: "ms-settings:sound-devices",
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

/// 解析「数值[空格]源单位[空格目标单位]」，允许 10km mi 这种紧贴写法。
///
/// 目标单位可省：`u 10 km` 与 `u 10km` 都合法，由调用方展开成同类单位全列。
fn split_unit_query(q: &str) -> Option<(String, &str, Option<&str>)> {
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
    if rest.is_empty() {
        return None;
    }
    match rest.find(char::is_whitespace) {
        Some(split) => {
            let from = rest[..split].trim();
            let to = rest[split..].trim();
            if from.is_empty() {
                return None;
            }
            Some((number, from, if to.is_empty() { None } else { Some(to) }))
        }
        // 紧贴写法：`10km`
        None => Some((number, rest, None)),
    }
}

/// 温度换算函数对：(摄氏→该单位, 该单位→摄氏, 显示名)。
fn temperature(unit: &str) -> Option<TempConversion> {
    match unit {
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
}

/// 温度单位顺序：`u 100 c` 时按这个顺序列出其余两个。
const TEMPERATURE_UNITS: &[&str] = &["c", "f", "k"];

/// 源单位是否已知（温度表或 UNITS 表）。
fn known_unit(unit: &str) -> bool {
    temperature(unit).is_some() || UNITS.iter().any(|u| u.name == unit)
}

/// 未指定目标单位时，给出该源单位所属类别的其余单位。
///
/// 用户打 `u 10 km` 想看的显然是「10 公里等于多少其他长度」，
/// 而不是一句「格式不对，请补目标单位」。
fn sibling_units(from: &str) -> Vec<String> {
    if temperature(from).is_some() {
        return TEMPERATURE_UNITS
            .iter()
            .filter(|unit| **unit != from)
            .map(|unit| (*unit).to_string())
            .collect();
    }
    let Some(source) = UNITS.iter().find(|u| u.name == from) else {
        return Vec::new();
    };
    UNITS
        .iter()
        .filter(|u| u.kind == source.kind && u.name != from)
        .map(|u| u.name.to_string())
        .collect()
}

/// 一步换算：返回 `(展示标题, 可复制的纯结果)`。
///
/// 温度是仿射换算（有偏移），与倍率换算分开走；跨类别返回可读错误，
/// 而不是静默给个空表让用户以为没匹配上。
fn convert_one(value: f64, from_raw: &str, to_raw: &str) -> Result<(String, String), String> {
    let from = canon_unit(from_raw);
    let to = canon_unit(to_raw);

    if let (Some((to_celsius, _, from_label)), Some((_, from_celsius, to_label))) =
        (temperature(&from), temperature(&to))
    {
        let result = fmt_number(from_celsius(to_celsius(value)));
        return Ok((
            format!("{}{from_label} = {result}{to_label}", fmt_number(value)),
            result,
        ));
    }

    // 温度是仿射量，与倍率单位不能混算。这条必须**先于**下面的查表报错：
    // 「u 10 km c」该说「类别不同」，而不是「不认识 c」—— c 认识，只是不能这么换。
    if temperature(&from).is_some() != temperature(&to).is_some() {
        return Err(format!("不能跨类别换算：{from} 与 {to} 不是同一类"));
    }

    let (source, target) = match (
        UNITS.iter().find(|u| u.name == from),
        UNITS.iter().find(|u| u.name == to),
    ) {
        (Some(source), Some(target)) => (source, target),
        (None, _) => return Err(format!("不认识的单位：{from_raw}")),
        (_, None) => return Err(format!("不认识的单位：{to_raw}")),
    };
    if source.kind != target.kind {
        return Err(format!(
            "不能跨类别换算：{from} 属于 {}，{to} 属于 {}",
            source.kind, target.kind
        ));
    }
    let result = fmt_number(value * source.factor / target.factor);
    Ok((format!("{value} {from_raw} = {result} {to_raw}"), result))
}

fn unitconv_query(q: &str) -> bool {
    let q = q.trim();
    if q.is_empty() {
        crate::suggest::set_builtin(
            vec![SuggestRow {
                title: "单位换算：输入 数值 源单位 [目标单位]".to_string(),
                subtitle: "如 10 km mi、100 c f；省略目标单位会列出同类全部".to_string(),
                path: String::new(),
                is_folder: false,
            }],
            vec![None],
        );
        return true;
    }
    let Some((value_raw, from_raw, to_raw)) = split_unit_query(q) else {
        crate::suggest::set_builtin(
            vec![SuggestRow {
                title: "格式：u 数值 源单位 [目标单位]".to_string(),
                subtitle: format!("例：u 10 km mi、u 10 km（你输入了：{q}）"),
                path: String::new(),
                is_folder: false,
            }],
            vec![None],
        );
        return true;
    };
    let Ok(value) = value_raw.parse::<f64>() else {
        crate::suggest::set_builtin(
            vec![SuggestRow {
                title: format!("不是一个数字：{value_raw}"),
                subtitle: "例：u 10 km mi".to_string(),
                path: String::new(),
                is_folder: false,
            }],
            vec![None],
        );
        return true;
    };

    let from = canon_unit(from_raw);
    if !known_unit(&from) {
        crate::suggest::set_builtin(
            vec![SuggestRow {
                title: format!("不认识的单位：{from_raw}"),
                subtitle: "试试 km / mi / kg / lb / c / f / mb / gb".to_string(),
                path: String::new(),
                is_folder: false,
            }],
            vec![None],
        );
        return true;
    }

    // 给了目标就只算那一条；没给就展开同类全部。
    let targets = match to_raw {
        Some(to) => vec![to.to_string()],
        None => sibling_units(&from),
    };

    let mut rows = Vec::with_capacity(targets.len());
    let mut actions = Vec::with_capacity(targets.len());
    for target in &targets {
        match convert_one(value, from_raw, target) {
            Ok((title, result)) => {
                rows.push(SuggestRow {
                    title,
                    subtitle: "回车复制结果".to_string(),
                    path: String::new(),
                    is_folder: false,
                });
                actions.push(Some(SuggestAction::Copy(result)));
            }
            Err(message) => {
                rows.push(SuggestRow {
                    title: message,
                    subtitle: "试试 km / mi / kg / lb / c / f / mb / gb".to_string(),
                    path: String::new(),
                    is_folder: false,
                });
                actions.push(None);
            }
        }
    }
    crate::suggest::set_builtin(rows, actions);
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
    let mut hits: Vec<(u32, &SettingItem)> = Vec::new();
    for item in SETTINGS {
        // 空查询（刚敲完 `s` 还没打关键词）列出全部，给统一基础分。
        // 否则名称与关键词表取较高者：`显示` 命中名称，`wifi` 命中关键词。
        let score = if q.is_empty() {
            1
        } else {
            matchscore::score_normalised(&q, &item.name.to_lowercase()).max(
                matchscore::score_normalised(&q, &item.keywords.to_lowercase()),
            )
        };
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

/// 开始菜单应用列表的进程内缓存。
///
/// # 为什么用 TTL，而不是像 `pluginwatch` 那样做 mtime 指纹
///
/// 指纹要对**每个文件**各做一次 `metadata`，而扫开始菜单的主要成本正是
/// `read_dir` + `metadata` 递归 —— 两者同价，指纹省不下来。TTL 直接跳过
/// 整轮扫描，才是这笔开销的对症解法。
///
/// 🔴 空结果**不进缓存**：扫描失败（目录暂时不可访问、权限问题）不该被
///    记住几十秒，否则用户会连续敲同一个前缀却始终看不到应用。
struct AppListCache {
    apps: Rc<Vec<AppEntry>>,
    loaded_at: Option<Instant>,
    ttl: Duration,
}

impl Default for AppListCache {
    fn default() -> Self {
        Self {
            apps: Rc::new(Vec::new()),
            loaded_at: None,
            ttl: Duration::from_secs(30),
        }
    }
}

impl AppListCache {
    fn get_or_refresh(&mut self, scan: impl FnOnce() -> Vec<AppEntry>) -> Rc<Vec<AppEntry>> {
        let fresh = match self.loaded_at {
            Some(at) => at.elapsed() < self.ttl,
            None => false,
        };
        if !fresh {
            let apps = scan();
            self.loaded_at = if apps.is_empty() {
                None
            } else {
                Some(Instant::now())
            };
            self.apps = Rc::new(apps);
        }
        Rc::clone(&self.apps)
    }
}

thread_local! {
    /// 开始菜单缓存。`try_query` 只在主循环线程上跑（见 `esearchcmd`），
    /// 用线程局部即可，不必上锁；顺带让并行测试各拿各的缓存、互不串味。
    static APP_LIST: RefCell<AppListCache> = RefCell::new(AppListCache::default());
}

/// 开始菜单应用列表（带缓存）。返回 `Rc` 让调用方零拷贝复用。
fn scan_start_menu() -> Rc<Vec<AppEntry>> {
    APP_LIST.with(|cell| cell.borrow_mut().get_or_refresh(scan_start_menu_uncached))
}

/// 真正扫盘的那一半：只有缓存过期才会走到这里。
fn scan_start_menu_uncached() -> Vec<AppEntry> {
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
    let mut hits: Vec<(u32, &AppEntry)> = Vec::new();
    for app in apps {
        // 名称优先，只在路径里出现时减半（见 matchscore::score_fields）。
        let score = matchscore::score_fields(q, &app.label, &app.path);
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

/// 书签文件指纹：`(路径, mtime 纳秒, 字节数)`。
///
/// 与 `pluginwatch` 同一思路 —— 书签是「少量、用户可见的文件」，
/// stat 几个文件的成本远低于重新读取并解析整个 JSON。
type Stamp = (PathBuf, u64, u64);

fn stamp_bookmarks(files: &[PathBuf]) -> Vec<Stamp> {
    files
        .iter()
        .filter_map(|path| {
            let metadata = std::fs::metadata(path).ok()?;
            let mtime = metadata
                .modified()
                .ok()?
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_nanos() as u64;
            Some((path.clone(), mtime, metadata.len()))
        })
        .collect()
}

/// 书签解析结果缓存：指纹没变就直接复用上次的结果。
#[derive(Default)]
struct BookmarksCache {
    entries: Rc<Vec<(String, String)>>,
    stamps: Vec<Stamp>,
    loaded: bool,
}

impl BookmarksCache {
    fn get_or_refresh(
        &mut self,
        files: &[PathBuf],
        read: impl FnOnce(&[PathBuf]) -> Vec<(String, String)>,
    ) -> Rc<Vec<(String, String)>> {
        let stamps = stamp_bookmarks(files);
        if !self.loaded || stamps != self.stamps {
            self.entries = Rc::new(read(files));
            self.stamps = stamps;
            self.loaded = true;
        }
        Rc::clone(&self.entries)
    }
}

thread_local! {
    /// 书签缓存（主线程独占，理由同 `APP_LIST`）。
    static BOOKMARKS: RefCell<BookmarksCache> = RefCell::new(BookmarksCache::default());
}

/// 列出某浏览器 `User Data` 目录下**所有 profile** 的 Bookmarks 文件。
///
/// 🔴 这里曾经写死 `User Data\Default\Bookmarks`，于是多账号用户的
///    `Profile 1` / `Profile 2` 书签**完全搜不到** —— 用户可见的功能缺陷。
///    现在按子目录探测：只要 `<profile>\Bookmarks` 存在就算一个 profile。
fn collect_profile_bookmarks(user_data: &std::path::Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(user_data) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let bookmarks = path.join("Bookmarks");
        if bookmarks.is_file() {
            out.push(bookmarks);
        }
    }
}

/// 收集 Chrome 与 Edge 所有 profile 的书签文件。
fn bookmark_files_from(local_app_data: &std::path::Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for rel in ["Google\\Chrome\\User Data", "Microsoft\\Edge\\User Data"] {
        collect_profile_bookmarks(&local_app_data.join(rel), &mut files);
    }
    files
}

/// 解析给定的书签文件（不做 profile 探测，便于测试注入）。
fn load_bookmarks_from(files: &[PathBuf]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for path in files {
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
            collect_bookmarks(&value, &mut out);
        }
    }
    out
}

/// 书签条目（带缓存）。
fn load_bookmarks() -> Rc<Vec<(String, String)>> {
    BOOKMARKS.with(|cell| {
        let files = std::env::var("LOCALAPPDATA")
            .map(|local| bookmark_files_from(std::path::Path::new(&local)))
            .unwrap_or_default();
        cell.borrow_mut()
            .get_or_refresh(&files, load_bookmarks_from)
    })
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
    let mut hits: Vec<(u32, &(String, String))> = Vec::new();
    for item in all.iter() {
        // q 已在函数开头小写化，这里走 score_normalised 复用，不再重复分配。
        let score = {
            let name_score = matchscore::score_normalised(&q, &item.0.to_lowercase());
            if name_score > 0 {
                name_score
            } else {
                matchscore::score_normalised(&q, &item.1.to_lowercase()) / 2
            }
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

    // exe -> (窗口数, 该进程的全部窗口标题)
    //
    // 🔴 标题要**全部**收下：用户可能搜的是第二个窗口的标题，只留第一个会让
    //    「明明有这个窗口却搜不到」。展示时仍用第一条当样本。
    let mut order: Vec<String> = Vec::new();
    let mut counts: std::collections::HashMap<String, (usize, Vec<String>)> =
        std::collections::HashMap::new();
    for window in &windows {
        let exe = window.exe.to_lowercase();
        if exe.is_empty() || window.title.is_empty() {
            continue;
        }
        let entry = counts.entry(exe.clone()).or_insert_with(|| {
            order.push(exe.clone());
            (0, Vec::new())
        });
        entry.0 += 1;
        entry.1.push(window.title.clone());
    }

    // 进程名与全部窗口标题取最高分，再按分数降序（同分按名字）取前 10。
    // q 已在函数开头小写化，走 score_normalised 复用。
    let mut matched: Vec<(u32, &String, usize, String)> = Vec::new();
    let mut protected_hits = Vec::new();
    for exe in &order {
        let (count, titles) = &counts[exe];
        let mut score = matchscore::score_normalised(&q, exe);
        for title in titles {
            score = score.max(matchscore::score_normalised(&q, &title.to_lowercase()));
        }
        if score == 0 {
            continue;
        }
        if PROTECTED.contains(&exe.as_str()) {
            protected_hits.push(exe.clone());
            continue;
        }
        let sample = titles.first().cloned().unwrap_or_default();
        matched.push((score, exe, *count, sample));
    }
    matched.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
    matched.truncate(10);

    let mut rows = Vec::with_capacity(matched.len());
    let mut actions = Vec::with_capacity(matched.len());
    for (_, exe, count, sample) in matched {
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

/// 默认搜索引擎模板（回落用）。
const BING_TEMPLATE: &str = "https://www.bing.com/search?q={}";

/// 校验并取用用户自定义的搜索源模板。
///
/// 返回 `None` 表示配置不可用，调用方必须回落默认引擎。
///
/// 🔴 三条都必须查：
/// 1. 非空；
/// 2. 含 `{}` 占位符 —— 没有占位符就等于「永远搜同一个页面」；
/// 3. 以 `http://` 或 `https://` 开头 —— 这道门挡的是把 `file:`、
///    `javascript:`、`ms-settings:` 之类交给 ShellExecute 直接执行。
///    用户设置里有这个字段，就不能假设它一定是个网址。
fn custom_search_template(raw: &str) -> Option<String> {
    let template = raw.trim();
    if template.is_empty() || !template.contains("{}") {
        return None;
    }
    let lower = template.to_ascii_lowercase();
    if !(lower.starts_with("https://") || lower.starts_with("http://")) {
        return None;
    }
    Some(template.to_string())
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
    let (name, template) = if engine == "custom" {
        match custom_search_template(&setting("websearch", "customUrl").unwrap_or_default()) {
            Some(template) => ("自定义".to_string(), template),
            // 配置坏了不静默失败：明确回落 Bing，用户才看得出「自定义没生效」。
            None => (
                "Bing（自定义地址无效，已回落）".to_string(),
                BING_TEMPLATE.to_string(),
            ),
        }
    } else {
        match engine.as_str() {
            "google" => (
                "Google".to_string(),
                "https://www.google.com/search?q={}".to_string(),
            ),
            "baidu" => (
                "百度".to_string(),
                "https://www.baidu.com/s?wd={}".to_string(),
            ),
            "duckduckgo" => (
                "DuckDuckGo".to_string(),
                "https://duckduckgo.com/?q={}".to_string(),
            ),
            _ => ("Bing".to_string(), BING_TEMPLATE.to_string()),
        }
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

/// 一条系统命令：内置表与用户自定义共用同一形状。
#[derive(Debug, Clone, PartialEq, Eq)]
struct CustomCommand {
    key: String,
    name: String,
    target: String,
}

/// 解析 `customCommands`：每行 `key|名称|目标`，两段时名称取 key。
///
/// 容错口径：
/// - 空行、`#` 开头的注释行 → 跳过；
/// - 少于两段、关键字段为空 → 整行丢弃；
/// - 三段但目标为空 → 整行丢弃（那多半是手滑多打了个 `|`）。
///
/// 用户手写的配置不该让 provider 崩掉，也不该静默变成半条命令。
fn parse_custom_commands(raw: &str) -> Vec<CustomCommand> {
    raw.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(|line| {
            let mut parts = line.split('|').map(str::trim);
            let key = parts.next()?;
            let second = parts.next()?;
            if key.is_empty() || second.is_empty() {
                return None;
            }
            let (name, target) = match parts.next() {
                Some(third) => {
                    if third.is_empty() {
                        return None;
                    }
                    (second.to_string(), third.to_string())
                }
                None => (key.to_string(), second.to_string()),
            };
            Some(CustomCommand {
                key: key.to_string(),
                name,
                target,
            })
        })
        .collect()
}

/// 内置命令表 + 用户自定义命令合并。
///
/// 自定义在前：同名 key 覆盖内置（用户显式配置优先于出厂默认）。
fn merged_syscmds(raw: &str) -> Vec<CustomCommand> {
    let mut merged = parse_custom_commands(raw);
    for item in SYSCMDS {
        if merged
            .iter()
            .any(|custom| custom.key.eq_ignore_ascii_case(item.key))
        {
            continue;
        }
        merged.push(CustomCommand {
            key: item.key.to_string(),
            name: item.name.to_string(),
            target: item.target.to_string(),
        });
    }
    merged
}

fn syscmd_query(q: &str) -> bool {
    let q = q.to_lowercase();
    let commands = merged_syscmds(&setting("syscmd", "customCommands").unwrap_or_default());

    let mut scored: Vec<(u32, &CustomCommand)> = Vec::new();
    for command in &commands {
        let score = if q.is_empty() {
            1
        } else {
            // 键与名称都看：「task」命中键，「任务管理器」命中名称。
            matchscore::score_normalised(&q, &command.key.to_lowercase()).max(
                matchscore::score_normalised(&q, &command.name.to_lowercase()),
            )
        };
        if score > 0 {
            scored.push((score, command));
        }
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.key.cmp(&b.1.key)));
    scored.truncate(10);

    let mut rows = Vec::with_capacity(scored.len());
    let mut actions = Vec::with_capacity(scored.len());
    for (_, command) in scored {
        rows.push(SuggestRow {
            title: format!("{:<8} {}", command.key, command.name),
            subtitle: command.target.clone(),
            path: command.target.clone(),
            is_folder: false,
        });
        actions.push(Some(SuggestAction::Open {
            target: command.target.clone(),
            args: None,
        }));
    }
    if rows.is_empty() {
        rows.push(SuggestRow {
            title: format!("没有匹配的系统命令：{q}"),
            subtitle: "试试 >cmd / >task / >ctrl；可在设置里加自定义命令".to_string(),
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

    /// 开始菜单缓存：TTL 内连续查询只扫一次盘。
    #[test]
    fn app_list_cache_scans_once_within_ttl() {
        let mut cache = AppListCache::default();
        let mut scans = 0;
        for _ in 0..3 {
            let count = cache
                .get_or_refresh(|| {
                    scans += 1;
                    vec![AppEntry {
                        label: "Alpha".to_string(),
                        path: "C:/Alpha.lnk".to_string(),
                    }]
                })
                .len();
            assert_eq!(count, 1);
        }
        assert_eq!(scans, 1, "TTL 内应当只扫一次");
    }

    /// 空扫描结果不进缓存：否则一次失败会把用户卡住几十秒。
    #[test]
    fn app_list_cache_does_not_cache_empty_scan() {
        let mut cache = AppListCache::default();
        let mut scans = 0;
        for _ in 0..2 {
            let count = cache
                .get_or_refresh(|| {
                    scans += 1;
                    Vec::new()
                })
                .len();
            assert_eq!(count, 0);
        }
        assert_eq!(scans, 2, "空结果不缓存");
    }

    /// TTL 到期必须重扫（ttl 置零即每轮都过期）。
    #[test]
    fn app_list_cache_rescans_after_ttl() {
        let mut cache = AppListCache {
            apps: Rc::new(Vec::new()),
            loaded_at: None,
            ttl: Duration::ZERO,
        };
        let mut scans = 0;
        for _ in 0..2 {
            let _ = cache.get_or_refresh(|| {
                scans += 1;
                vec![AppEntry {
                    label: "Alpha".to_string(),
                    path: "C:/Alpha.lnk".to_string(),
                }]
            });
        }
        assert_eq!(scans, 2, "ttl 到期应重扫");
    }

    /// 多 profile：Chrome 的 Default 与 Profile 1、Edge 的 Default 都要读到。
    #[test]
    fn reads_bookmarks_from_every_profile() {
        let root =
            std::env::temp_dir().join(format!("kf-bookmark-profiles-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let write_profile = |browser: &[&str], profile: &str, name: &str, url: &str| {
            let mut dir = root.clone();
            for part in browser {
                dir = dir.join(part);
            }
            let dir = dir.join("User Data").join(profile);
            std::fs::create_dir_all(&dir).unwrap();
            let body = serde_json::json!({
                "roots": {
                    "bookmark_bar": {
                        "children": [
                            { "type": "url", "name": name, "url": url }
                        ]
                    }
                }
            });
            std::fs::write(dir.join("Bookmarks"), body.to_string()).unwrap();
        };
        write_profile(&["Google", "Chrome"], "Default", "A", "https://a.example");
        write_profile(&["Google", "Chrome"], "Profile 1", "B", "https://b.example");
        write_profile(&["Microsoft", "Edge"], "Default", "C", "https://c.example");

        let files = bookmark_files_from(&root);
        assert_eq!(files.len(), 3, "三个 profile 都该被发现: {files:?}");

        let entries = load_bookmarks_from(&files);
        let names: Vec<&str> = entries.iter().map(|(name, _)| name.as_str()).collect();
        for expected in ["A", "B", "C"] {
            assert!(names.contains(&expected), "缺 {expected}: {names:?}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 书签缓存：指纹不变不重读，文件内容变化后才重解析。
    #[test]
    fn bookmarks_cache_rereads_only_when_file_changes() {
        let root = std::env::temp_dir().join(format!("kf-bookmark-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root
            .join("Google")
            .join("Chrome")
            .join("User Data")
            .join("Default");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("Bookmarks");
        std::fs::write(
            &file,
            r#"{"roots":{"bookmark_bar":{"children":[{"type":"url","name":"A","url":"https://a.example"}]}}}"#,
        )
        .unwrap();

        let files = vec![file.clone()];
        let mut cache = BookmarksCache::default();
        let mut reads = 0;
        for _ in 0..2 {
            let count = cache
                .get_or_refresh(&files, |paths| {
                    reads += 1;
                    load_bookmarks_from(paths)
                })
                .len();
            assert_eq!(count, 1);
        }
        assert_eq!(reads, 1, "指纹未变不该重读");

        // 换成长度不同的内容：mtime 分辨率不足时靠 len 兜底触发失效。
        std::fs::write(
            &file,
            r#"{"roots":{"bookmark_bar":{"children":[{"type":"url","name":"A","url":"https://a.example"},{"type":"url","name":"B","url":"https://b.example"}]}}}"#,
        )
        .unwrap();
        let count = cache.get_or_refresh(&files, load_bookmarks_from).len();
        assert_eq!(count, 2, "文件变化后应重读");
        let _ = std::fs::remove_dir_all(&root);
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

    /// 省略目标单位时列出同类全部，而不是报「格式不对」。
    #[test]
    fn unitconv_lists_siblings_when_target_omitted() {
        crate::suggest::clear_rows();
        crate::suggest::clear_actions();
        assert!(try_query("u 10 km"));
        let count = crate::suggest::action_count();
        assert!(count >= 5, "长度类应列出多个候选，实际 {count}");
        let first = crate::suggest::row(0).expect("应有候选");
        assert!(first.title.contains("10 km ="), "实际 {:?}", first.title);
    }

    /// 显式给了目标单位时仍然只算一条。
    #[test]
    fn unitconv_keeps_single_result_when_target_given() {
        crate::suggest::clear_rows();
        crate::suggest::clear_actions();
        assert!(try_query("u 10 km mi"));
        assert_eq!(crate::suggest::action_count(), 1);
    }

    /// 温度只列另外两个单位（摄氏、华氏、开尔文三选二）。
    #[test]
    fn unitconv_temperature_lists_two_targets() {
        crate::suggest::clear_rows();
        crate::suggest::clear_actions();
        assert!(try_query("u 100 c"));
        assert_eq!(crate::suggest::action_count(), 2);
    }

    /// 自定义搜索源只接受 http(s) 且必须含 {} 占位符。
    #[test]
    fn custom_search_template_rejects_unsafe_schemes() {
        assert_eq!(
            custom_search_template("https://example.com/?q={}"),
            Some("https://example.com/?q={}".to_string())
        );
        assert_eq!(
            custom_search_template("https://example.com/"),
            None,
            "缺占位符"
        );
        assert_eq!(
            custom_search_template("file:///C:/x?q={}"),
            None,
            "非 http(s)"
        );
        assert_eq!(custom_search_template("javascript:alert(1)?q={}"), None);
        assert_eq!(custom_search_template("   "), None);
    }

    /// 自定义命令支持两段与三段写法，坏行整行丢弃而不是 panic。
    #[test]
    fn parses_custom_commands_with_two_or_three_fields() {
        let parsed = parse_custom_commands(
            "vsc|VS Code|C:/Code.exe\n\n# 注释行\nfoo|C:/foo.exe\nbad\n||\nbar|名称|",
        );
        assert_eq!(parsed.len(), 2, "实际 {parsed:?}");
        assert_eq!(parsed[0].key, "vsc");
        assert_eq!(parsed[0].name, "VS Code");
        assert_eq!(parsed[0].target, "C:/Code.exe");
        assert_eq!(parsed[1].key, "foo");
        assert_eq!(parsed[1].name, "foo", "两段时名称取 key");
        assert_eq!(parsed[1].target, "C:/foo.exe");
    }

    /// 自定义命令与内置同名时覆盖内置，其余内置不受影响。
    #[test]
    fn custom_commands_override_builtin_with_same_key() {
        let merged = merged_syscmds("cmd|我的终端|C:/Windows/System32/cmd.exe");
        let cmd = merged.iter().find(|c| c.key == "cmd").expect("应有 cmd");
        assert_eq!(cmd.name, "我的终端");
        assert_eq!(cmd.target, "C:/Windows/System32/cmd.exe");
        assert!(
            merged.iter().any(|c| c.key == "task"),
            "内置命令不该被自定义挤掉"
        );
    }

    /// 扩表后的新条目能被搜到。
    #[test]
    fn matches_extended_winsettings_entries() {
        crate::suggest::clear_rows();
        crate::suggest::clear_actions();
        assert!(try_query("s 触摸板"));
        let row = crate::suggest::row(0).expect("应有候选");
        assert_eq!(row.path, "ms-settings:touchpad");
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
