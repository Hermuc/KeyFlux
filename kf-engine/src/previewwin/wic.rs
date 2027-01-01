//! 图片解码：`image` crate（纯 Rust 安全 API）→ BGRA 像素。
//!
//! 原实现走 WIC COM；winsafe 无 WIC 安全封装，且按迁移方案移除 WIC 依赖。
//! 输出仍是 GDI 32bpp DIB 需要的 BGRA（低位 B、高位 A）。

use std::path::Path;

/// 解码图片为 `(宽, 高, BGRA 像素)`。
///
/// 像素按行紧密排列，每像素 4 字节（B,G,R,A）。
pub fn decode_bgra(path: &Path) -> Result<(u32, u32, Vec<u8>), String> {
    let reader = image::ImageReader::open(path)
        .map_err(|e| format!("打开图片失败：{e}"))?
        .with_guessed_format()
        .map_err(|e| format!("识别图片格式失败：{e}"))?;
    let (w, h) = reader
        .into_dimensions()
        .map_err(|e| format!("读取图片尺寸失败：{e}"))?;

    if !kf_core::preview::image_within_limit(w, h) {
        return Err(format!(
            "图片过大（{w}x{h}），超过安全解码上限（{} 像素）",
            kf_core::preview::IMAGE_MAX_PIXELS
        ));
    }

    let decoded = image::ImageReader::open(path)
        .map_err(|e| format!("打开图片失败：{e}"))?
        .with_guessed_format()
        .map_err(|e| format!("识别图片格式失败：{e}"))?
        .decode()
        .map_err(|e| format!("图片解码失败：{e}"))?;
    let rgba = decoded.to_rgba8();
    let (rw, rh) = rgba.dimensions();
    let mut bgra = rgba.into_raw();
    for px in bgra.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    Ok((rw, rh, bgra))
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
