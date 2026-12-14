//! 图片解码：WIC（Windows Imaging Component）→ BGRA 像素。
//!
//! # 为什么用 WIC
//!
//! 系统自带，支持 PNG/JPEG/BMP/GIF/TIFF/ICO/WebP（Win10+ 装了 WebP 扩展时）。
//! 自己写解码器要处理几十种格式的边界，不现实。
//!
//! # 为什么输出 BGRA 而不是 RGB
//!
//! GDI 的 32bpp DIB 是 **BGRA**（低位 B、高位 A）。直接给 `StretchDIBits`
//! 就能画，不用再转换一次。
//!
//! # COM 初始化
//!
//! WIC 工厂要 COM。本函数自己 `CoInitializeEx`（幂等），不依赖调用方
//! 是否初始化过 —— 预览可能从任意线程触发。

use std::path::Path;

use windows::core::PCWSTR;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppBGRA, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 解码图片为 `(宽, 高, BGRA 像素)`。
///
/// 像素按行紧密排列，每像素 4 字节（B,G,R,A）。
pub fn decode_bgra(path: &Path) -> Result<(u32, u32, Vec<u8>), String> {
    // SAFETY: COM 初始化幂等；不配对 CoUninitialize（进程级长生命周期，
    //         配对会与其它模块的 COM 调用竞争）。
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    // SAFETY: 所有 COM 对象由 windows crate 的智能指针管理，离开作用域自动 Release。
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("创建 WIC 工厂失败：{e}"))?;

        let wpath = wide(&path.to_string_lossy());
        let decoder = factory
            .CreateDecoderFromFilename(
                PCWSTR(wpath.as_ptr()),
                None,
                windows::Win32::Foundation::GENERIC_READ,
                WICDecodeMetadataCacheOnDemand,
            )
            .map_err(|e| format!("打开图片失败：{e}"))?;

        let frame = decoder
            .GetFrame(0)
            .map_err(|e| format!("取图片帧失败：{e}"))?;

        let mut w = 0u32;
        let mut h = 0u32;
        frame
            .GetSize(&mut w, &mut h)
            .map_err(|e| format!("取尺寸失败：{e}"))?;

        if !kf_core::preview::image_within_limit(w, h) {
            return Err(format!(
                "图片过大（{w}x{h}），超过安全解码上限（{} 像素）",
                kf_core::preview::IMAGE_MAX_PIXELS
            ));
        }

        // 转成 32bpp BGRA（GDI 能直接画）
        let target_format = GUID_WICPixelFormat32bppBGRA;
        let converter = factory
            .CreateFormatConverter()
            .map_err(|e| format!("创建格式转换器失败：{e}"))?;
        converter
            .Initialize(
                &frame,
                &target_format,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .map_err(|e| format!("初始化转换器失败：{e}"))?;

        let stride = w * 4;
        let mut buf = vec![0u8; (stride as usize) * (h as usize)];
        converter
            .CopyPixels(std::ptr::null(), stride, &mut buf)
            .map_err(|e| format!("复制像素失败：{e}"))?;

        Ok((w, h, buf))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 解码本仓库里的一个真实 PNG（如果有）。
    #[test]
    fn decodes_png_if_present() {
        let candidates = [
            "D:\\PortableApps\\KeyFlux-compiled\\bin\\icons",
            "D:\\PortableApps\\KeyFlux-source\\site-assets",
        ];
        let mut found = None;
        for c in candidates {
            let dir = Path::new(c);
            if !dir.is_dir() {
                continue;
            }
            if let Ok(rd) = std::fs::read_dir(dir) {
                for e in rd.flatten() {
                    let p = e.path();
                    if p.extension()
                        .map(|x| x.eq_ignore_ascii_case("png"))
                        .unwrap_or(false)
                    {
                        found = Some(p);
                        break;
                    }
                }
            }
            if found.is_some() {
                break;
            }
        }
        let Some(p) = found else {
            eprintln!("跳过：本机没有可用的 PNG 样本");
            return;
        };
        let (w, h, px) = decode_bgra(&p).expect("应能解码 PNG");
        assert!(w > 0 && h > 0);
        assert_eq!(px.len(), (w * h * 4) as usize, "像素缓冲大小应匹配尺寸");
    }

    #[test]
    fn rejects_missing_file() {
        let r = decode_bgra(Path::new("D:\\nope\\nope.png"));
        assert!(r.is_err());
    }

    #[test]
    fn rejects_non_image() {
        let r = decode_bgra(Path::new("D:\\PortableApps\\KeyFlux-source\\readme.md"));
        assert!(r.is_err(), "非图片文件应报错而不是崩溃");
    }
}
