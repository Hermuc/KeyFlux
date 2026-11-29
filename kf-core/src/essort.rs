//! Everything 排序设置解析（ESE-05 / ESE-06）。
//!
//! # 为什么需要它
//!
//! 用户在 Everything GUI 里点列头改了排序，但命令框的结果顺序不变 ——
//! 因为两条查询通道都没有把 GUI 的排序设置传下去：
//!
//! | 通道 | 不传时的默认 |
//! |---|---|
//! | es.exe | 名称升序 |
//! | 0x40C IPC 桥 | 属性 0（名称）、升序 |
//!
//! 而 GUI 的默认是「最近修改降序」。配合 `-n` / `max_results` 截断，
//! 两组前 N 条**完全不同** —— 这正是 2026-09-25 的报障原文：
//! 「命令框结果与 Everything GUI 不一致」。
//!
//! # 对应 AHK
//!
//! | 用途 | AHK 位置 |
//! |---|---|
//! | es.exe 的 `-sort` 参数 | `EverythingProviders.ahk:190-219`（`_ComputeSortArgs`） |
//! | IPC3 的排序属性 ID | `EverythingProviders.ahk:411-438`（`_ComputeIpcSortSpec`） |
//! | ini 落点 | `:222-232` / `:441-`（`_EverythingIni`） |
//! | 缓存口径 | `:172-187`（按 `路径|mtime|size` 失效） |
//!
//! # 🔴 两张表**不一样**，不能互相推导
//!
//! es.exe 接受字符串（`-sort date-modified`），IPC3 接受整数 ID（`5`）。
//! 而且 `date recently changed` 在 es 里是 `date-recently-changed`，
//! 在 IPC3 里**没有独立 ID**，回落成 0（名称）。
//! 照抄两张表，不要「统一」它们。

use std::path::{Path, PathBuf};

/// Everything GUI 的排序设置。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SortSpec {
    /// ini 里 `sort=` 的原始值（已 trim + 小写）。
    ///
    /// 保留原文是为了：① 能判断「键不认识」② 错误信息能说出用户写的是什么。
    /// 空串 = ini 里没有 `sort=` 行。
    pub raw: &'static str,
}

/// es.exe 的排序参数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EsSortArgs {
    /// `-sort` 后面的值，如 `date-modified`。
    pub field: &'static str,
    /// `true` = 升序（`-sort-ascending`），`false` = 降序（`-sort-descending`）。
    pub ascending: bool,
}

impl EsSortArgs {
    /// 拼成命令行参数对（`["-sort", "date-modified", "-sort-ascending"]`）。
    ///
    /// 与 AHK 的 `" -sort " es (asc ? " -sort-ascending" : " -sort-descending")` 等价，
    /// 只是这里返回切片交给 `Command::args`，由它负责加引号。
    pub fn to_args(&self) -> Vec<String> {
        vec![
            "-sort".to_string(),
            self.field.to_string(),
            if self.ascending {
                "-sort-ascending".to_string()
            } else {
                "-sort-descending".to_string()
            },
        ]
    }
}

/// IPC3 的排序属性。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IpcSortSpec {
    /// IPC3 属性 ID（0=name, 1=path, 2=size, ...）。
    pub property: u32,
    /// `true` = 降序。
    ///
    /// 注意与 [`EsSortArgs::ascending`] **方向相反**：这里按 AHK 的 `desc` 语义，
    /// 因为 `encode_query` 的第四个参数就叫 `sort_descending`。
    pub descending: bool,
}

impl Default for IpcSortSpec {
    /// 默认 = 属性 0（名称）、升序 —— 与 `encode_query` 原先硬编码的值一致。
    fn default() -> Self {
        Self {
            property: 0,
            descending: false,
        }
    }
}

/// 把 ini 的 `sort=` 值映射成 es.exe 的字段名。
///
/// 逐字照抄 `EverythingProviders.ahk:197-211` 的 13 个 case。
/// 键不认识（或为空）返回 `None` ⇒ 调用方不传 `-sort`，用 es 的默认。
pub fn es_sort_field(sort_key: &str) -> Option<&'static str> {
    Some(match sort_key {
        "name" => "name",
        "path" => "path",
        "size" => "size",
        "date modified" => "date-modified",
        "date created" => "date-created",
        "extension" => "extension",
        "date recently changed" => "date-recently-changed",
        "run count" => "run-count",
        "date run" => "date-run",
        "attributes" => "attributes",
        "file list filename" => "file-list-filename",
        "availability" => "availability",
        "type" => "type",
        _ => return None,
    })
}

/// 把 ini 的 `sort=` 值映射成 IPC3 属性 ID。
///
/// 逐字照抄 `EverythingProviders.ahk:418-432`。
///
/// # 三个键回落成 0（名称）
///
/// `date recently changed` / `file list filename` / `availability` 在 IPC3
/// 里**没有独立 ID**，AHK 显式回落成 0。这是「做不到」而不是「忘了」——
/// 照抄，不要改成别的值。
pub fn ipc_sort_property(sort_key: &str) -> Option<u32> {
    Some(match sort_key {
        "name" => 0,
        "path" => 1,
        "size" => 2,
        "extension" => 3,
        "type" => 4,
        "date modified" => 5,
        "date created" => 6,
        "attributes" => 8,
        "run count" => 10,
        "date run" => 11,
        // IPC3 无独立 ID ⇒ 名称（与 es 不传 -sort 同后果）
        "date recently changed" | "file list filename" | "availability" => 0,
        _ => return None,
    })
}

/// 从 ini 文本里取出 `sort=` 与 `sort_ascending=`。
///
/// # 返回
///
/// `(sort_key, ascending)`：
/// - `sort_key`：`sort=` 的值，trim + 小写。没有该行时为空串。
/// - `ascending`：`sort_ascending=` 是否为 `"1"`。**缺省为 `true`**
///   （AHK `:214` / `:433` 都是 `? Trim(a[1]) : "1"`，只有 `"0"` 是降序）。
///
/// # 为什么自己解析而不引 INI 库
///
/// Everything.ini 是 108KB、每击键读一次的文件（AHK 注释实测 1.44ms/次）。
/// 只需要两行，引库不划算；而且 AHK 用的是 `m)^sort=(.*)$` 逐行正则，
/// 自己写 `lines()` 循环语义更接近。
pub fn parse_sort_ini(text: &str) -> (String, bool) {
    let mut sort_key = String::new();
    let mut ascending = true;
    let mut have_sort = false;
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if let Some(v) = line.strip_prefix("sort=") {
            sort_key = v.trim().to_lowercase();
            have_sort = true;
        } else if let Some(v) = line.strip_prefix("sort_ascending=") {
            // AHK：`asc = RegExMatch(...) ? Trim(a[1]) : "1"`，只有 `"0"` 是降序
            ascending = v.trim() != "0";
        }
    }
    if !have_sort {
        sort_key.clear();
    }
    (sort_key, ascending)
}

/// 从 ini 文本算出 es.exe 的排序参数。
///
/// 没有 `sort=` 行、或键不认识 ⇒ `None`（不传 `-sort`）。
pub fn es_sort_from_ini(text: &str) -> Option<EsSortArgs> {
    let (key, ascending) = parse_sort_ini(text);
    let field = es_sort_field(&key)?;
    Some(EsSortArgs { field, ascending })
}

/// 从 ini 文本算出 IPC3 的排序属性。
///
/// 没有 `sort=` 行、或键不认识 ⇒ `None`（调用方用 `IpcSortSpec::default()`）。
pub fn ipc_sort_from_ini(text: &str) -> Option<IpcSortSpec> {
    let (key, ascending) = parse_sort_ini(text);
    let property = ipc_sort_property(&key)?;
    Some(IpcSortSpec {
        property,
        descending: !ascending,
    })
}

/// 定位 Everything.ini。
///
/// 对应 `EverythingProviders.ahk:222-232`（es 通道）与 `:441-`（IPC 通道），
/// 两处口径相同：
///
/// 1. `everything.exe` 所在目录的 `Everything.ini`（便携版 `app_data=0`）
/// 2. 否则 `%APPDATA%\Everything\Everything.ini`
///
/// 都不存在 ⇒ `None`（调用方不传排序，用默认）。
///
/// # 为什么先看 exe 同目录
///
/// 便携版 Everything 把 ini 放在 exe 旁边，不写 `%APPDATA%`。
/// 先查这一处才能覆盖便携版用户；非便携版在第一步找不到，自然落到第二步。
pub fn find_everything_ini(everything_exe: &str) -> Option<PathBuf> {
    if !everything_exe.is_empty() {
        let exe = Path::new(everything_exe);
        if let Some(dir) = exe.parent() {
            let cand = dir.join("Everything.ini");
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    let appdata = std::env::var_os("APPDATA")?;
    let cand = PathBuf::from(appdata)
        .join("Everything")
        .join("Everything.ini");
    if cand.is_file() {
        Some(cand)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 13 个键在 es.exe 侧的映射，逐条对照 AHK `:197-211`。
    #[test]
    fn es_field_table_matches_ahk_for_all_13_keys() {
        let cases = [
            ("name", "name"),
            ("path", "path"),
            ("size", "size"),
            ("date modified", "date-modified"),
            ("date created", "date-created"),
            ("extension", "extension"),
            ("date recently changed", "date-recently-changed"),
            ("run count", "run-count"),
            ("date run", "date-run"),
            ("attributes", "attributes"),
            ("file list filename", "file-list-filename"),
            ("availability", "availability"),
            ("type", "type"),
        ];
        assert_eq!(cases.len(), 13, "AHK 的 switch 有 13 个 case");
        for (key, want) in cases {
            assert_eq!(es_sort_field(key), Some(want), "键 {key}");
        }
    }

    /// 13 个键在 IPC3 侧的属性 ID，逐条对照 AHK `:418-432`。
    #[test]
    fn ipc_property_table_matches_ahk_for_all_13_keys() {
        let cases = [
            ("name", 0),
            ("path", 1),
            ("size", 2),
            ("extension", 3),
            ("type", 4),
            ("date modified", 5),
            ("date created", 6),
            ("attributes", 8),
            ("run count", 10),
            ("date run", 11),
            // 这三个 IPC3 无独立 ID，AHK 显式回落成 0
            ("date recently changed", 0),
            ("file list filename", 0),
            ("availability", 0),
        ];
        assert_eq!(cases.len(), 13);
        for (key, want) in cases {
            assert_eq!(ipc_sort_property(key), Some(want), "键 {key}");
        }
    }

    /// 🔴 两张表**不是**一一对应：`date recently changed` 在 es 里有字段名，
    /// 在 IPC3 里回落成 0。这条测试钉住「不能互相推导」。
    #[test]
    fn the_two_tables_differ_on_date_recently_changed() {
        assert_eq!(
            es_sort_field("date recently changed"),
            Some("date-recently-changed")
        );
        assert_eq!(ipc_sort_property("date recently changed"), Some(0));
    }

    /// 不认识的键返回 `None`（两侧都是）。
    #[test]
    fn unknown_key_yields_none() {
        assert_eq!(es_sort_field("no such key"), None);
        assert_eq!(ipc_sort_property("no such key"), None);
        assert_eq!(es_sort_field(""), None);
    }

    /// 从 ini 文本解析出 sort 键与升序标志。
    #[test]
    fn parses_sort_and_ascending_from_ini() {
        let ini = "[Everything]\r\nsort=Date Modified\r\nsort_ascending=0\r\n";
        let (key, asc) = parse_sort_ini(ini);
        assert_eq!(key, "date modified", "应 trim 并转小写");
        assert!(!asc, "sort_ascending=0 是降序");
    }

    /// 🔴 `sort_ascending` 缺省是**升序**（AHK `:214` 的 `: "1"`）。
    ///
    /// 这个默认值容易写反：直觉上「没配置 = 不知道」，但 AHK 明确当升序。
    #[test]
    fn missing_ascending_key_defaults_to_ascending() {
        let ini = "[Everything]\r\nsort=name\r\n";
        let (key, asc) = parse_sort_ini(ini);
        assert_eq!(key, "name");
        assert!(asc, "缺 sort_ascending 时应为升序");
    }

    /// 只有 `sort_ascending=0` 才是降序；其他值都是升序。
    #[test]
    fn only_zero_means_descending() {
        for (val, want_asc) in [
            ("0", false),
            ("1", true),
            ("", true),
            ("2", true),
            ("true", true),
        ] {
            let ini = format!("sort=name\nsort_ascending={val}\n");
            let (_, asc) = parse_sort_ini(&ini);
            assert_eq!(asc, want_asc, "sort_ascending={val:?}");
        }
    }

    /// 没有 `sort=` 行时键为空串。
    #[test]
    fn missing_sort_line_yields_empty_key() {
        let (key, asc) = parse_sort_ini("[Everything]\r\nfoo=bar\r\n");
        assert_eq!(key, "");
        assert!(asc, "缺省升序");
    }

    /// 没有 `sort=` 行 ⇒ 不传 `-sort`。
    #[test]
    fn no_sort_line_means_no_es_args() {
        assert_eq!(es_sort_from_ini("[Everything]\r\n"), None);
        assert_eq!(ipc_sort_from_ini("[Everything]\r\n"), None);
    }

    /// 键不认识 ⇒ 不传 `-sort`（AHK `:212-213` 的 `if (es = "") return ""`）。
    #[test]
    fn unrecognized_sort_key_means_no_es_args() {
        let ini = "sort=weird key\n";
        assert_eq!(es_sort_from_ini(ini), None);
        assert_eq!(ipc_sort_from_ini(ini), None);
    }

    /// es 参数拼装：三个元素，方向词二选一。
    #[test]
    fn es_args_are_three_tokens() {
        let a = EsSortArgs {
            field: "date-modified",
            ascending: false,
        };
        assert_eq!(
            a.to_args(),
            vec!["-sort", "date-modified", "-sort-descending"]
        );
        let b = EsSortArgs {
            field: "name",
            ascending: true,
        };
        assert_eq!(b.to_args(), vec!["-sort", "name", "-sort-ascending"]);
    }

    /// 🔴 IPC 的 `descending` 与 es 的 `ascending` **方向相反**。
    ///
    /// 同一条 ini（`sort_ascending=0`）在两边必须表达同一个意思：
    /// es 用「不 ascending」，IPC 用「descending」。
    #[test]
    fn ipc_descending_is_the_inverse_of_es_ascending() {
        let ini = "sort=size\nsort_ascending=0\n";
        let es = es_sort_from_ini(ini).unwrap();
        let ipc = ipc_sort_from_ini(ini).unwrap();
        assert!(!es.ascending, "es: 降序 = ascending=false");
        assert!(ipc.descending, "ipc: 降序 = descending=true");
        assert_eq!(es.ascending, !ipc.descending, "两者必须互为反义");
    }

    /// IPC 默认值 = 属性 0、升序（与 `encode_query` 原先硬编码一致）。
    #[test]
    fn ipc_default_is_name_ascending() {
        let d = IpcSortSpec::default();
        assert_eq!(d.property, 0);
        assert!(!d.descending);
    }

    /// ini 里的键大小写不敏感（AHK 用 `StrLower`）。
    #[test]
    fn sort_key_is_case_insensitive() {
        let ini = "sort=DATE MODIFIED\n";
        assert_eq!(
            es_sort_from_ini(ini).unwrap().field,
            "date-modified",
            "大写输入应能识别"
        );
    }

    /// 值两端空白被裁掉（AHK 用 `Trim`）。
    #[test]
    fn sort_value_is_trimmed() {
        let ini = "sort=   size   \n";
        assert_eq!(es_sort_from_ini(ini).unwrap().field, "size");
    }

    /// `find_everything_ini` 对空 exe 路径不 panic，且能处理不存在的路径。
    #[test]
    fn find_ini_tolerates_missing_input() {
        // 只验证不 panic：结果取决于本机是否装了 Everything
        let _ = find_everything_ini("");
        let _ = find_everything_ini("Z:\\no\\such\\everything.exe");
    }
}
