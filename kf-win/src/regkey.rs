//! 注册表字符串读写（REG_SZ）与键删除，原为 AHK `RegRead` / `RegWrite` 的 Rust 实现。
//!
//! # 实现
//!
//! 经 winsafe `advapi` 的安全 `HKEY` 封装访问注册表，本模块保持 AHK `RegRead` /
//! `RegWrite` 的语义，调用方只拿到 `Result` 字符串。
//!
//! # 🔴 `RegWrite` 会自动建键，`RegSetValueEx` 不会
//!
//! AHK 的 `RegWrite` 在键不存在时会**自动创建**（历史行为）；原生 API 要分两步：
//! `RegCreateKeyExW`（键不存在则建）+ `RegSetValueExW`。
//! 少写第一步，`Applets\Regedit` 这种「从未打开过注册表编辑器就不存在」的键
//! 会让首次使用**必定失败**。

use winsafe::{self as w, co, RegistryValue};

/// 把 `HKEY_CURRENT_USER\Software\X` 拆成 (根键句柄, 子路径)。
///
/// # 支持的根键
///
/// 长名与短名都支持（AHK 两种都认）：
///
/// | 长名 | 短名 |
/// |---|---|
/// | `HKEY_CLASSES_ROOT` | `HKCR` |
/// | `HKEY_CURRENT_USER` | `HKCU` |
/// | `HKEY_LOCAL_MACHINE` | `HKLM` |
/// | `HKEY_USERS` | `HKU` |
/// | `HKEY_CURRENT_CONFIG` | `HKCC` |
///
/// 无法识别的根键返回 `None`。
fn split_root(path: &str) -> Option<(w::HKEY, String)> {
    const ROOTS: [(&str, w::HKEY); 10] = [
        ("HKEY_CLASSES_ROOT", w::HKEY::CLASSES_ROOT),
        ("HKEY_CURRENT_USER", w::HKEY::CURRENT_USER),
        ("HKEY_LOCAL_MACHINE", w::HKEY::LOCAL_MACHINE),
        ("HKEY_USERS", w::HKEY::USERS),
        ("HKEY_CURRENT_CONFIG", w::HKEY::CURRENT_CONFIG),
        ("HKCR", w::HKEY::CLASSES_ROOT),
        ("HKCU", w::HKEY::CURRENT_USER),
        ("HKLM", w::HKEY::LOCAL_MACHINE),
        ("HKU", w::HKEY::USERS),
        ("HKCC", w::HKEY::CURRENT_CONFIG),
    ];
    // 长名必须先匹配：HKCR 是 HKEY_CLASSES_ROOT 的前缀，反过来会错。
    // 但这里两边都是完整比较，所以顺序只影响「HKCR\x」被 HKEY_ 匹配的可能 ——
    // 长度检查已排除。
    for (name, key) in ROOTS {
        // 🔴 用 `get(..len)` 而不是 `path[..len]`：后者在 `len` 落在多字节
        // 字符中间时**panic**（`byte index N is not a char boundary`）。
        //
        // 注册表路径通常是 ASCII，但 `key_path` 是配置/调用方给的 `&str`，
        // 不能假设它一定是。实测 `split_root("中", "HK")` 会让 `path[..2]`
        // 直接 panic —— 一个拼错的中文根键就能让引擎整进程崩掉。
        //
        // `get` 在非边界处返回 `None`，等价于「这个根键不匹配」，正是想要的语义。
        let Some(head) = path.get(..name.len()) else {
            continue;
        };
        if !head.eq_ignore_ascii_case(name) {
            continue;
        }
        let Some(rest) = path.get(name.len()..) else {
            continue;
        };
        if rest.is_empty() {
            return Some((key, String::new()));
        }
        // 根键后必须是反斜杠
        if let Some(sub) = rest.strip_prefix('\\') {
            return Some((key, sub.to_string()));
        }
    }
    None
}

/// 读 REG_SZ 值。
///
/// # 返回值
///
/// - `Ok(Some(s))`：读到了
/// - `Ok(None)`：键或值不存在（**正常状态**，不是错误）
/// - `Err(msg)`：真正的错误（权限等）
///
/// `value_name` 为 `None` 表示读**键的默认值** —— AHK 的
/// `RegRead("HKCR\magnet\shell\open\command")` 不带值名，读的正是默认值。
///
/// # 🔴 不存在与读不到都归 `Ok(None)`
///
/// 调用方（`sahandlers.rs:122-123`）明确要求不区分这两者：
/// 未注册 `magnet:` 是正常状态，不该当故障处理。
pub fn read_string(key_path: &str, value_name: Option<&str>) -> Result<Option<String>, String> {
    let (root, sub) = match split_root(key_path) {
        Some(v) => v,
        None => return Ok(None),
    };
    let sub_opt = if sub.is_empty() {
        None
    } else {
        Some(sub.as_str())
    };
    let Ok(key) = root.RegOpenKeyEx(sub_opt, co::REG_OPTION::NON_VOLATILE, co::KEY::READ) else {
        return Ok(None);
    };
    let name = value_name.filter(|n| !n.is_empty());
    let Ok(value) = key.RegQueryValueEx(name) else {
        return Ok(None);
    };
    Ok(match value {
        RegistryValue::Sz(s) | RegistryValue::ExpandSz(s) => Some(s),
        _ => None,
    })
}

/// 读 REG_DWORD 值；键/值不存在或类型不符都返回 `Ok(None)`。
pub fn read_u32(key_path: &str, value_name: &str) -> Result<Option<u32>, String> {
    let (root, sub) = match split_root(key_path) {
        Some(v) => v,
        None => return Ok(None),
    };
    let sub_opt = if sub.is_empty() {
        None
    } else {
        Some(sub.as_str())
    };
    let Ok(key) = root.RegOpenKeyEx(sub_opt, co::REG_OPTION::NON_VOLATILE, co::KEY::READ) else {
        return Ok(None);
    };
    let name = if value_name.is_empty() {
        None
    } else {
        Some(value_name)
    };
    let Ok(value) = key.RegQueryValueEx(name) else {
        return Ok(None);
    };
    Ok(match value {
        RegistryValue::Dword(n) => Some(n),
        _ => None,
    })
}

/// 写 REG_SZ 值，**键不存在则自动创建**。
///
/// 对应 AHK 的 `RegWrite(value, type, key, value_name)`。
///
/// # 🔴 两步：CreateKey + SetValue
///
/// 只调 `RegSetValueExW` 在键不存在时会返回 `ERROR_FILE_NOT_FOUND`。
/// `RegCreateKeyExW` 的语义是「存在就打开，不存在就建」—— 正好是 AHK `RegWrite` 的行为。
pub fn write_string(key_path: &str, value_name: &str, value: &str) -> Result<(), String> {
    let (root, sub) = match split_root(key_path) {
        Some(v) => v,
        None => return Err(format!("无法识别的注册表根键: {key_path}")),
    };
    let (key, _) = root
        .RegCreateKeyEx(
            &sub,
            None,
            co::REG_OPTION::NON_VOLATILE,
            co::KEY::WRITE,
            None,
        )
        .map_err(|e| format!("创建/打开键失败: {key_path} (code {})", e.raw()))?;
    let name = if value_name.is_empty() {
        None
    } else {
        Some(value_name)
    };
    key.RegSetValueEx(name, RegistryValue::Sz(value.to_owned()))
        .map_err(|e| format!("写入值失败: {key_path}\\{value_name} (code {})", e.raw()))?;
    Ok(())
}

/// 删除一个注册表键（递归删除子键与值，再删空键本身）。
///
/// 先 `RegDeleteTreeW` 清空子键与值，再 `RegDeleteKeyW` 删掉留下的空键。
/// 两者返回 `ERROR_FILE_NOT_FOUND` 都视为成功（键本就不存在）。
pub fn delete_key(key_path: &str) -> Result<(), String> {
    let (root, sub) = match split_root(key_path) {
        Some(v) => v,
        None => return Err(format!("无法识别的注册表根键: {key_path}")),
    };
    let sub_opt = if sub.is_empty() {
        None
    } else {
        Some(sub.as_str())
    };
    // RegDeleteTreeW 递归删子键 + 值，键本身留下 —— 再单独删一次空键。
    if let Err(e) = root.RegDeleteTree(sub_opt) {
        if e.raw() != 2 {
            return Err(format!("删除子键/值失败: {key_path} (code {})", e.raw()));
        }
    }
    if let Err(e) = root.RegDeleteKey(&sub) {
        if e.raw() != 2 {
            return Err(format!("删除键失败: {key_path} (code {})", e.raw()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 多字节字符不能让 split_root panic（2026-11-30 修）。
    ///
    /// 修复前 `path[..name.len()]` 在切点落在字符中间时 panic。
    /// 例：split_root("中", "HK") —— 「中」是 3 字节，path[..2] 抛
    /// byte index 2 is not a char boundary。
    ///
    /// 真实触发面：配置里写错一个中文根键（或复制粘贴带中文），引擎整进程崩溃。
    #[test]
    fn multibyte_key_path_does_not_panic() {
        for s in ["中", "中文", "ＨＫＣＵ", "a中b", "中HKCU", "HKC中"] {
            assert!(split_root(s).is_none(), "含多字节的路径不该识别为根键: {s}");
        }
        // 正常 ASCII 仍然工作
        assert!(split_root(r"HKCU\Software\X").is_some());
        assert!(split_root("HKCU").is_some());
    }

    // ---- 真实注册表往返（Round 76 补）----
    //
    // 🔴 这几条是「实测发现 Executed::Done 是假的」之后补的。
    //    之前的测试只验 split_root 纯逻辑，没验真实写入 —— 而那正是坏掉的一环。

    /// 写入 → 读回，必须一致。
    ///
    /// # 🔴 每个测试用**独立根键**
    ///
    /// 第一版三个测试共用 `KeyFlux-Probe` 根，并行跑时互相 `delete_key` 整棵树，
    /// 导致 `RegSetValueEx` 拿到 `ERROR_KEY_DELETED (1018)`。
    /// 单线程跑 9/9 全绿，并行跑 1 红 —— 是**测试设计缺陷**，不是生产代码缺陷。
    #[test]
    fn write_then_read_round_trips() {
        const ROOT: &str = r"HKCU\Software\KeyFlux-Probe-RoundTrip";
        const KEY: &str = r"HKCU\Software\KeyFlux-Probe-RoundTrip";
        const VAL: &str = "probe_value";
        const NAME: &str = "TestValue";

        let _ = delete_key(ROOT);
        write_string(KEY, NAME, VAL).expect("写入应成功");
        let got = read_string(KEY, Some(NAME)).expect("读取应成功");
        assert_eq!(got.as_deref(), Some(VAL), "写进去什么就该读回什么");

        let _ = delete_key(ROOT);
    }

    /// 🔴 键不存在时写入必须**自动建键**。
    ///
    /// 这是 `Handlers.ahk:55` 依赖的行为：`Applets\\Regedit` 在从未打开过
    /// 注册表编辑器的机器上不存在，少了建键步骤首次使用必定失败。
    #[test]
    fn write_creates_missing_key() {
        const ROOT: &str = r"HKCU\Software\KeyFlux-Probe-AutoCreate";
        const KEY: &str = r"HKCU\Software\KeyFlux-Probe-AutoCreate";
        let _ = delete_key(ROOT);
        assert!(
            read_string(KEY, Some("V")).unwrap().is_none(),
            "起点应不存在"
        );

        write_string(KEY, "V", "created").expect("应自动建键并写入");
        assert_eq!(
            read_string(KEY, Some("V")).unwrap().as_deref(),
            Some("created")
        );

        let _ = delete_key(ROOT);
    }

    /// 读默认值（`value_name = None`）。
    ///
    /// AHK 的 `RegRead("HKCR\\magnet\\shell\\open\\command")` 不带值名，
    /// 读的正是默认值 —— magnet 处理器探测就靠这条。
    #[test]
    fn reads_the_default_value_when_name_is_none() {
        const ROOT: &str = r"HKCU\Software\KeyFlux-Probe-DefaultVal";
        const KEY: &str = r"HKCU\Software\KeyFlux-Probe-DefaultVal";
        let _ = delete_key(ROOT);

        write_string(KEY, "", "default_text").expect("写默认值应成功");
        assert_eq!(
            read_string(KEY, None).unwrap().as_deref(),
            Some("default_text"),
            "value_name=None 应读默认值"
        );

        let _ = delete_key(ROOT);
    }

    #[test]
    fn splits_long_root_names() {
        let (k, sub) = split_root(r"HKEY_CURRENT_USER\Software\X").unwrap();
        assert_eq!(k, w::HKEY::CURRENT_USER);
        assert_eq!(sub, r"Software\X");
    }

    #[test]
    fn splits_short_root_names() {
        let (k, sub) = split_root(r"HKCU\Software\X").unwrap();
        assert_eq!(k, w::HKEY::CURRENT_USER);
        assert_eq!(sub, r"Software\X");
    }

    /// 🔴 长名与短名的映射必须一致。
    ///
    /// `HKCR` 是 `HKEY_CLASSES_ROOT` 的前缀 —— 先匹配短名会让长名全部落到 HKCR。
    #[test]
    fn all_roots_map_to_the_same_handle_in_both_forms() {
        for (long, short) in [
            ("HKEY_CLASSES_ROOT", "HKCR"),
            ("HKEY_CURRENT_USER", "HKCU"),
            ("HKEY_LOCAL_MACHINE", "HKLM"),
            ("HKEY_USERS", "HKU"),
            ("HKEY_CURRENT_CONFIG", "HKCC"),
        ] {
            let a = split_root(&format!(r"{long}\X")).unwrap();
            let b = split_root(&format!(r"{short}\X")).unwrap();
            assert_eq!(a.0, b.0, "{long} 与 {short} 应映射到同一个根键");
            assert_eq!(a.1, b.1);
        }
    }

    #[test]
    fn root_alone_has_empty_subpath() {
        let (k, sub) = split_root("HKCU").unwrap();
        assert_eq!(k, w::HKEY::CURRENT_USER);
        assert!(sub.is_empty());
    }

    #[test]
    fn unknown_root_is_rejected() {
        assert!(split_root(r"HKFAKE\X").is_none());
        assert!(split_root(r"HKCUX\X").is_none(), "HKCUX 不是根键");
    }

    #[test]
    fn root_match_is_case_insensitive() {
        assert!(split_root(r"hkcu\X").is_some());
    }
}
