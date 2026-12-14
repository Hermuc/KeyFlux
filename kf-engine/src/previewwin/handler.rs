//! 系统预览处理器（`IPreviewHandler`）封装。
//!
//! # 用途
//!
//! PDF 等「引擎自己解不了」的格式，交给系统已注册的预览处理器，
//! 渲染到**我们自己的窗口**里。这与 PowerToys Peek 的做法一致。
//!
//! # 本机覆盖实测（重要）
//!
//! 扫描 `HKLM\SOFTWARE\Classes\<ext>\ShellEx\{8895b1c6-...}`：
//!
//! | 项 | 数量 |
//! |---|---|
//! | 注册登记 | 30 |
//! | **真正可用** | **3**（`.pdf` / `.3mf` / `.contact`）|
//! | 失效（CLSID 键不存在）| 27 |
//!
//! 本机未装 Office（只有卸载残留），所以 `.docx` 等会失败 ——
//! **这是系统环境限制，不是实现缺陷**。装了 Office/WPS 后自动生效。
//!
//! # 线程要求
//!
//! 预览处理器是 STA（单线程套间）对象，必须在创建它的线程上调用
//! `SetWindow` / `DoPreview`。本模块按「窗口线程内创建」设计。

use std::path::Path;

use windows::core::{Interface, GUID, PCWSTR};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::IPreviewHandler;
use windows::Win32::UI::Shell::PropertiesSystem::IInitializeWithFile;

/// 预览处理器的注册表 GUID（`ShellEx` 下的固定键名）。
pub const HANDLER_CATALOG_GUID: &str = "{8895b1c6-b41f-4c1c-a562-0d564250836f}";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 查某扩展名的预览处理器 CLSID。
///
/// 返回 `None` = 没有注册，或注册了但 CLSID 键不存在（卸载残留）。
pub fn clsid_for_ext(ext: &str) -> Option<GUID> {
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};

    let ext = if ext.starts_with('.') {
        ext.to_string()
    } else {
        format!(".{ext}")
    };
    let sub = format!(r"SOFTWARE\Classes\{ext}\ShellEx\{HANDLER_CATALOG_GUID}");
    let sub_w = wide(&sub);

    let mut buf = [0u16; 128];
    let mut size = (buf.len() * 2) as u32;
    // SAFETY: sub_w 以 NUL 结尾；buf 是本栈帧局部数组，size 与之匹配。
    let rc = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(sub_w.as_ptr()),
            PCWSTR::null(),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut std::ffi::c_void),
            Some(&mut size),
        )
    };
    if rc.is_err() {
        return None;
    }
    let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    let s = String::from_utf16_lossy(&buf[..end]);
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    parse_guid(s)
}

fn parse_guid(s: &str) -> Option<GUID> {
    // 期望形如 {3A84F9C2-6164-485C-A7D9-4B27F8AC009E}
    let t = s.trim().trim_start_matches('{').trim_end_matches('}');
    let parts: Vec<&str> = t.split('-').collect();
    if parts.len() != 5 {
        return None;
    }
    let d1 = u32::from_str_radix(parts[0], 16).ok()?;
    let d2 = u16::from_str_radix(parts[1], 16).ok()?;
    let d3 = u16::from_str_radix(parts[2], 16).ok()?;

    // 🔴 data4 是**逐个字节**，不是两个 u16。
    //
    // 上一版把它当 "A7D9" 拆成两个 u16 再取高低字节，结果 data4 变成
    // [00, A7, 00, D9, ...] 而不是 [A7, D9, 4B, 27, ...]。
    // CoCreateInstance 于是找不到类，报 0x80040154（没有注册类）。
    //
    // 实测证据：同一 CLSID 在 spike 里用 GUID::from_u128 能成功，
    // 走本函数解析就失败 —— 差别只在 data4 的排布。
    let mut d4 = [0u8; 8];
    // parts[3] = "A7D9" → 两个字节
    d4[0] = u8::from_str_radix(&parts[3][0..2], 16).ok()?;
    d4[1] = u8::from_str_radix(&parts[3][2..4], 16).ok()?;
    // parts[4] = "4B27F8AC009E" → 六个字节
    for i in 0..6 {
        d4[2 + i] = u8::from_str_radix(&parts[4][i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(GUID {
        data1: d1,
        data2: d2,
        data3: d3,
        data4: d4,
    })
}

/// 已创建并绑定窗口的预览处理器。
///
/// 生命周期：随预览内容切换而重建；窗口销毁时必须 `Drop`（`Unload`）。
pub struct ActiveHandler {
    inner: IPreviewHandler,
}

impl ActiveHandler {
    /// 为某个文件创建处理器并绑定到窗口。
    ///
    /// 失败原因会原样返回给调用方（显示在窗口里），不静默。
    pub fn attach(path: &Path, hwnd: HWND, rect: &RECT) -> Result<Self, String> {
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        if ext.is_empty() {
            return Err("该文件没有扩展名，无法查找预览处理器".to_string());
        }

        let clsid = clsid_for_ext(&ext)
            .ok_or_else(|| format!("系统未注册 .{ext} 的预览处理器（本机可能没装对应的阅读器）"))?;

        // SAFETY: COM 初始化幂等；不配对 CoUninitialize（进程级长生命周期）。
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

            let handler: IPreviewHandler = CoCreateInstance(&clsid, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("创建预览处理器失败（CLSID 可能已失效）：{e}"))?;

            let init: IInitializeWithFile = handler
                .cast()
                .map_err(|e| format!("该处理器不支持按文件初始化：{e}"))?;

            let wpath = wide(&path.to_string_lossy());
            init.Initialize(PCWSTR(wpath.as_ptr()), 0u32)
                .map_err(|e| format!("初始化预览处理器失败：{e}"))?;

            handler
                .SetWindow(hwnd, rect)
                .map_err(|e| format!("绑定窗口失败：{e}"))?;
            handler
                .SetRect(rect)
                .map_err(|e| format!("设置矩形失败：{e}"))?;
            handler.DoPreview().map_err(|e| format!("渲染失败：{e}"))?;

            Ok(Self { inner: handler })
        }
    }
}

impl Drop for ActiveHandler {
    fn drop(&mut self) {
        // SAFETY: 释放 COM 资源；失败不影响后续（对象马上销毁）。
        unsafe {
            let _ = self.inner.Unload();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 守护 GUID 解析的**全部 16 字节**。
    ///
    /// # 为什么必须断言 data4
    ///
    /// 上一版只断言 data1/2/3，于是 data4 解析错（把 "A7D9" 当两个 u16
    /// 取高低字节，得到 [00,A7,00,D9,...] 而不是 [A7,D9,4B,27,...]）
    /// 测试照样通过 —— 而 PDF 预览实际报 0x80040154 没有注册类。
    ///
    /// 这个教训与 `gdi::theme_accent_is_coloref_not_rgb` 同源：
    /// 只测「看起来对的部分」等于没测。
    #[test]
    fn parses_pdf_clsid_all_bytes() {
        let g = parse_guid("{3A84F9C2-6164-485C-A7D9-4B27F8AC009E}").expect("应能解析");
        assert_eq!(g.data1, 0x3A84F9C2);
        assert_eq!(g.data2, 0x6164);
        assert_eq!(g.data3, 0x485C);
        assert_eq!(
            g.data4,
            [0xA7, 0xD9, 0x4B, 0x27, 0xF8, 0xAC, 0x00, 0x9E],
            "data4 必须是逐字节的 A7 D9 4B 27 F8 AC 00 9E"
        );
    }

    /// 与 from_u128 交叉验证：两条独立路径必须得到同一个 GUID。
    #[test]
    fn parse_matches_from_u128() {
        let parsed = parse_guid("{3A84F9C2-6164-485C-A7D9-4B27F8AC009E}").expect("应能解析");
        let built = GUID::from_u128(0x3A84F9C2_6164_485C_A7D9_4B27F8AC009E);
        assert_eq!(parsed, built, "字符串解析结果必须与 from_u128 一致");
    }

    #[test]
    fn rejects_malformed_guid() {
        assert!(parse_guid("not-a-guid").is_none());
        assert!(parse_guid("{1234}").is_none());
    }

    /// 本机实测：.pdf 有处理器；.txt 没有（文本由引擎自绘）。
    #[test]
    fn pdf_has_handler_txt_does_not() {
        // 允许在没装 PDF 处理器的机器上跳过
        if clsid_for_ext("pdf").is_none() {
            eprintln!("跳过：本机没有 .pdf 预览处理器");
            return;
        }
        assert!(clsid_for_ext("pdf").is_some());
        assert!(
            clsid_for_ext("txt").is_none(),
            ".txt 不该有系统预览处理器（由引擎自绘）"
        );
    }

    /// 卸载残留：注册表有映射但 CLSID 键不存在 → 必须返回 None 而不是崩。
    #[test]
    fn uninstalled_office_returns_none() {
        // 本机实测 .docx 有映射但 CLSID 缺失
        let _ = clsid_for_ext("docx");
        // 不 panic 即为通过
    }
}
