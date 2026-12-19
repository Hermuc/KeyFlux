//! COM / Shell / Core Audio / WIC / 预览处理器原语表与安全封装。
//!
//! 全部原始 COM 方法与 `CoCreateInstance` 泛型实例化都收敛在本模块的
//! 单张函数指针表里；本模块导出安全转调函数，`ComVariant` 等安全类型留在主仓 `kf-win`。

use std::sync::LazyLock;

use windows::core::{Interface, GUID};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Imaging::{
    IWICBitmapDecoder, IWICBitmapFrameDecode, IWICFormatConverter, IWICImagingFactory,
};
use windows::Win32::Media::Audio::{
    IAudioSessionControl, IAudioSessionControl2, IAudioSessionEnumerator, IAudioSessionManager2,
    IMMDevice, IMMDeviceEnumerator, ISimpleAudioVolume,
};
use windows::Win32::System::Com::IDispatch;
use windows::Win32::System::Variant::{VariantClear, VARIANT, VT_BSTR, VT_DISPATCH, VT_I4};
use windows::Win32::UI::Shell::{IPreviewHandler, IShellLinkW, IShellWindows};

pub(crate) struct Api {
    pub(crate) co_create_mm_device_enumerator: fn() -> windows::core::Result<IMMDeviceEnumerator>,
    pub(crate) audio_get_default_endpoint:
        fn(&IMMDeviceEnumerator) -> windows::core::Result<IMMDevice>,
    pub(crate) audio_activate_session_manager:
        fn(&IMMDevice) -> windows::core::Result<IAudioSessionManager2>,
    pub(crate) audio_get_session_enumerator:
        fn(&IAudioSessionManager2) -> windows::core::Result<IAudioSessionEnumerator>,
    pub(crate) audio_get_session_count: fn(&IAudioSessionEnumerator) -> windows::core::Result<i32>,
    pub(crate) audio_get_session:
        fn(&IAudioSessionEnumerator, i32) -> windows::core::Result<IAudioSessionControl>,
    pub(crate) audio_cast_control2:
        fn(&IAudioSessionControl) -> windows::core::Result<IAudioSessionControl2>,
    pub(crate) audio_cast_volume_from_control2:
        fn(&IAudioSessionControl2) -> windows::core::Result<ISimpleAudioVolume>,
    pub(crate) audio_cast_volume_from_control:
        fn(&IAudioSessionControl) -> windows::core::Result<ISimpleAudioVolume>,
    pub(crate) audio_get_process_id: fn(&IAudioSessionControl2) -> windows::core::Result<u32>,
    pub(crate) audio_get_mute:
        fn(&ISimpleAudioVolume) -> windows::core::Result<windows::core::BOOL>,
    pub(crate) audio_set_mute: fn(&ISimpleAudioVolume, bool) -> windows::core::Result<()>,
    pub(crate) audio_get_master_volume: fn(&ISimpleAudioVolume) -> windows::core::Result<f32>,
    pub(crate) audio_set_master_volume: fn(&ISimpleAudioVolume, f32) -> windows::core::Result<()>,
    pub(crate) audio_get_session_identifier:
        fn(&IAudioSessionControl2) -> windows::core::Result<String>,
    pub(crate) co_create_shell_windows: fn() -> windows::core::Result<IShellWindows>,
    pub(crate) shell_windows_count: fn(&IShellWindows) -> windows::core::Result<i32>,
    pub(crate) shell_windows_item_disp: fn(&IShellWindows, i32) -> windows::core::Result<IDispatch>,
    pub(crate) dispatch_get_property: fn(&IDispatch, &str) -> Option<VARIANT>,
    pub(crate) variant_clear: fn(&mut VARIANT),
    pub(crate) variant_lval: fn(&VARIANT) -> Option<i32>,
    pub(crate) variant_disp_clone: fn(&VARIANT) -> Option<IDispatch>,
    pub(crate) variant_bstr_to_string: fn(&VARIANT) -> Option<String>,
    pub(crate) co_create_shell_link: fn() -> windows::core::Result<IShellLinkW>,
    pub(crate) shell_link_load: fn(&IShellLinkW, &str) -> windows::core::Result<()>,
    pub(crate) shell_link_get_path: fn(&IShellLinkW) -> windows::core::Result<String>,
    pub(crate) co_create_wic_factory: fn() -> windows::core::Result<IWICImagingFactory>,
    pub(crate) wic_create_decoder:
        fn(&IWICImagingFactory, &str) -> windows::core::Result<IWICBitmapDecoder>,
    pub(crate) wic_get_frame:
        fn(&IWICBitmapDecoder, u32) -> windows::core::Result<IWICBitmapFrameDecode>,
    pub(crate) wic_get_size: fn(&IWICBitmapFrameDecode) -> windows::core::Result<(u32, u32)>,
    pub(crate) wic_create_format_converter:
        fn(&IWICImagingFactory) -> windows::core::Result<IWICFormatConverter>,
    pub(crate) wic_initialize_converter:
        fn(&IWICFormatConverter, &IWICBitmapFrameDecode) -> windows::core::Result<()>,
    pub(crate) wic_copy_pixels:
        fn(&IWICFormatConverter, u32, &mut [u8]) -> windows::core::Result<()>,
    pub(crate) co_create_preview_handler: fn(&GUID) -> windows::core::Result<IPreviewHandler>,
    pub(crate) preview_init_file: fn(&IPreviewHandler, &str) -> windows::core::Result<()>,
    pub(crate) preview_set_window: fn(&IPreviewHandler, HWND, &RECT) -> windows::core::Result<()>,
    pub(crate) preview_set_rect: fn(&IPreviewHandler, &RECT) -> windows::core::Result<()>,
    pub(crate) preview_do_preview: fn(&IPreviewHandler) -> windows::core::Result<()>,
    pub(crate) preview_unload: fn(&IPreviewHandler) -> windows::core::Result<()>,
}

// SAFETY: `windows` crate 的 COM/Win32 调用签名逐字镜像到函数指针表；表只装载函数指针，
// 对象与参数的有效性由本模块的安全封装按 COM/Win32 契约保证。
pub(crate) static API: LazyLock<Api> = LazyLock::new(|| unsafe {
    use windows::Win32::Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_WICPixelFormat32bppBGRA, WICBitmapDitherTypeNone,
        WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
    };
    use windows::Win32::Media::Audio::{eMultimedia, eRender, MMDeviceEnumerator};
    use windows::Win32::System::Com::{
        CoCreateInstance, IPersistFile, CLSCTX_ALL, CLSCTX_INPROC_SERVER, DISPATCH_PROPERTYGET,
        DISPPARAMS, STGM_READ,
    };
    use windows::Win32::UI::Shell::PropertiesSystem::IInitializeWithFile;
    use windows::Win32::UI::Shell::{ShellLink, ShellWindows};

    Api {
        co_create_mm_device_enumerator: || {
            CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
        },
        audio_get_default_endpoint: |enumerator| {
            enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia)
        },
        audio_activate_session_manager: |device| {
            let manager: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None)?;
            Ok(manager)
        },
        audio_get_session_enumerator: |manager| manager.GetSessionEnumerator(),
        audio_get_session_count: |sessions| sessions.GetCount(),
        audio_get_session: |sessions, index| sessions.GetSession(index),
        audio_cast_control2: |ctrl| ctrl.cast::<IAudioSessionControl2>(),
        audio_cast_volume_from_control2: |ctrl2| ctrl2.cast::<ISimpleAudioVolume>(),
        audio_cast_volume_from_control: |ctrl| ctrl.cast::<ISimpleAudioVolume>(),
        audio_get_process_id: |ctrl2| ctrl2.GetProcessId(),
        audio_get_mute: |vol| vol.GetMute(),
        audio_set_mute: |vol, muted| vol.SetMute(muted, std::ptr::null()),
        audio_get_master_volume: |vol| vol.GetMasterVolume(),
        audio_set_master_volume: |vol, v| vol.SetMasterVolume(v, std::ptr::null()),
        audio_get_session_identifier: |ctrl2| {
            let pw = ctrl2.GetSessionIdentifier()?;
            if pw.is_null() {
                return Ok(String::new());
            }
            let s = pw.to_string().unwrap_or_default();
            windows::Win32::System::Com::CoTaskMemFree(Some(pw.0 as *const _));
            Ok(s)
        },
        co_create_shell_windows: || {
            CoCreateInstance::<_, IShellWindows>(&ShellWindows, None, CLSCTX_ALL)
        },
        shell_windows_count: |shell| shell.Count(),
        shell_windows_item_disp: |shell, i| {
            let item = shell.Item(&VARIANT::from(i))?;
            item.cast::<IDispatch>()
        },
        dispatch_get_property: |disp, name| {
            let wide = crate::strings::wide(name);
            let mut dispid = 0i32;
            let lang = windows::Win32::Globalization::GetUserDefaultUILanguage() as u32;
            let names = [windows::core::PCWSTR::from_raw(wide.as_ptr())];
            disp.GetIDsOfNames(&GUID::default(), names.as_ptr(), 1, lang, &mut dispid)
                .ok()?;
            let mut result = VARIANT::default();
            let params = DISPPARAMS::default();
            if disp
                .Invoke(
                    dispid,
                    &GUID::default(),
                    lang,
                    DISPATCH_PROPERTYGET,
                    &params,
                    Some(&mut result),
                    None,
                    None,
                )
                .is_err()
            {
                let _ = VariantClear(&mut result);
                return None;
            }
            Some(result)
        },
        variant_clear: |v| {
            let _ = VariantClear(v);
        },
        variant_lval: |v| {
            let a = &v.Anonymous.Anonymous;
            (a.vt == VT_I4).then_some(a.Anonymous.lVal)
        },
        variant_disp_clone: |v| {
            let a = &v.Anonymous.Anonymous;
            (a.vt == VT_DISPATCH)
                .then(|| a.Anonymous.pdispVal.as_ref().cloned())
                .flatten()
        },
        variant_bstr_to_string: |v| {
            let a = &v.Anonymous.Anonymous;
            (a.vt == VT_BSTR).then(|| a.Anonymous.bstrVal.to_string())
        },
        co_create_shell_link: || {
            CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER)
        },
        shell_link_load: |link, path| {
            let file: IPersistFile = link.cast()?;
            let wide = crate::strings::wide(path);
            file.Load(windows::core::PCWSTR::from_raw(wide.as_ptr()), STGM_READ)
        },
        shell_link_get_path: |link| {
            let mut buf = [0u16; 1024];
            link.GetPath(&mut buf, std::ptr::null_mut(), 0)?;
            let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            Ok(String::from_utf16_lossy(&buf[..end]))
        },
        co_create_wic_factory: || {
            CoCreateInstance::<_, IWICImagingFactory>(
                &CLSID_WICImagingFactory,
                None,
                CLSCTX_INPROC_SERVER,
            )
        },
        wic_create_decoder: |factory, path| {
            let wide = crate::strings::wide(path);
            factory.CreateDecoderFromFilename(
                windows::core::PCWSTR::from_raw(wide.as_ptr()),
                None,
                windows::Win32::Foundation::GENERIC_READ,
                WICDecodeMetadataCacheOnDemand,
            )
        },
        wic_get_frame: |decoder, index| decoder.GetFrame(index),
        wic_get_size: |frame| {
            let mut w = 0u32;
            let mut h = 0u32;
            frame.GetSize(&mut w, &mut h)?;
            Ok((w, h))
        },
        wic_create_format_converter: |factory| factory.CreateFormatConverter(),
        wic_initialize_converter: |converter, frame| {
            let target_format = GUID_WICPixelFormat32bppBGRA;
            converter.Initialize(
                frame,
                &target_format,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
        },
        wic_copy_pixels: |converter, stride, buf| {
            converter.CopyPixels(std::ptr::null(), stride, buf)
        },
        co_create_preview_handler: |clsid| {
            CoCreateInstance::<_, IPreviewHandler>(clsid, None, CLSCTX_INPROC_SERVER)
        },
        preview_init_file: |handler, path| {
            let init: IInitializeWithFile = handler.cast()?;
            let wide = crate::strings::wide(path);
            init.Initialize(windows::core::PCWSTR::from_raw(wide.as_ptr()), 0u32)
        },
        preview_set_window: |handler, hwnd, rect| handler.SetWindow(hwnd, rect),
        preview_set_rect: |handler, rect| handler.SetRect(rect),
        preview_do_preview: |handler| handler.DoPreview(),
        preview_unload: |handler| handler.Unload(),
    }
});

pub fn co_create_mm_device_enumerator() -> windows::core::Result<IMMDeviceEnumerator> {
    (API.co_create_mm_device_enumerator)()
}
pub fn audio_get_default_endpoint(
    enumerator: &IMMDeviceEnumerator,
) -> windows::core::Result<IMMDevice> {
    (API.audio_get_default_endpoint)(enumerator)
}
pub fn audio_activate_session_manager(
    device: &IMMDevice,
) -> windows::core::Result<IAudioSessionManager2> {
    (API.audio_activate_session_manager)(device)
}
pub fn audio_get_session_enumerator(
    manager: &IAudioSessionManager2,
) -> windows::core::Result<IAudioSessionEnumerator> {
    (API.audio_get_session_enumerator)(manager)
}
pub fn audio_get_session_count(sessions: &IAudioSessionEnumerator) -> windows::core::Result<i32> {
    (API.audio_get_session_count)(sessions)
}
pub fn audio_get_session(
    sessions: &IAudioSessionEnumerator,
    index: i32,
) -> windows::core::Result<IAudioSessionControl> {
    (API.audio_get_session)(sessions, index)
}
pub fn audio_cast_control2(
    ctrl: &IAudioSessionControl,
) -> windows::core::Result<IAudioSessionControl2> {
    (API.audio_cast_control2)(ctrl)
}
pub fn audio_cast_volume_from_control2(
    ctrl2: &IAudioSessionControl2,
) -> windows::core::Result<ISimpleAudioVolume> {
    (API.audio_cast_volume_from_control2)(ctrl2)
}
pub fn audio_cast_volume_from_control(
    ctrl: &IAudioSessionControl,
) -> windows::core::Result<ISimpleAudioVolume> {
    (API.audio_cast_volume_from_control)(ctrl)
}
pub fn audio_get_process_id(ctrl2: &IAudioSessionControl2) -> windows::core::Result<u32> {
    (API.audio_get_process_id)(ctrl2)
}
pub fn audio_get_mute(vol: &ISimpleAudioVolume) -> windows::core::Result<windows::core::BOOL> {
    (API.audio_get_mute)(vol)
}
pub fn audio_set_mute(vol: &ISimpleAudioVolume, muted: bool) -> windows::core::Result<()> {
    (API.audio_set_mute)(vol, muted)
}
pub fn audio_get_master_volume(vol: &ISimpleAudioVolume) -> windows::core::Result<f32> {
    (API.audio_get_master_volume)(vol)
}
pub fn audio_set_master_volume(vol: &ISimpleAudioVolume, v: f32) -> windows::core::Result<()> {
    (API.audio_set_master_volume)(vol, v)
}
pub fn audio_get_session_identifier(
    ctrl2: &IAudioSessionControl2,
) -> windows::core::Result<String> {
    (API.audio_get_session_identifier)(ctrl2)
}
pub fn co_create_shell_windows() -> windows::core::Result<IShellWindows> {
    (API.co_create_shell_windows)()
}
pub fn shell_windows_count(shell: &IShellWindows) -> windows::core::Result<i32> {
    (API.shell_windows_count)(shell)
}
pub fn shell_windows_item_disp(shell: &IShellWindows, i: i32) -> windows::core::Result<IDispatch> {
    (API.shell_windows_item_disp)(shell, i)
}

pub fn dispatch_get_property_variant(disp: &IDispatch, name: &str) -> Option<VARIANT> {
    (API.dispatch_get_property)(disp, name)
}

pub fn variant_clear(v: &mut VARIANT) {
    (API.variant_clear)(v);
}
pub fn variant_lval(v: &VARIANT) -> Option<i32> {
    (API.variant_lval)(v)
}
pub fn variant_disp_clone(v: &VARIANT) -> Option<IDispatch> {
    (API.variant_disp_clone)(v)
}
pub fn variant_bstr_to_string(v: &VARIANT) -> Option<String> {
    (API.variant_bstr_to_string)(v)
}

pub fn co_create_shell_link() -> windows::core::Result<IShellLinkW> {
    (API.co_create_shell_link)()
}
pub fn shell_link_load(link: &IShellLinkW, path: &str) -> windows::core::Result<()> {
    (API.shell_link_load)(link, path)
}
pub fn shell_link_get_path(link: &IShellLinkW) -> windows::core::Result<String> {
    (API.shell_link_get_path)(link)
}
pub fn co_create_wic_factory() -> windows::core::Result<IWICImagingFactory> {
    (API.co_create_wic_factory)()
}
pub fn wic_create_decoder(
    factory: &IWICImagingFactory,
    path: &str,
) -> windows::core::Result<IWICBitmapDecoder> {
    (API.wic_create_decoder)(factory, path)
}
pub fn wic_get_frame(
    decoder: &IWICBitmapDecoder,
    index: u32,
) -> windows::core::Result<IWICBitmapFrameDecode> {
    (API.wic_get_frame)(decoder, index)
}
pub fn wic_get_size(frame: &IWICBitmapFrameDecode) -> windows::core::Result<(u32, u32)> {
    (API.wic_get_size)(frame)
}
pub fn wic_create_format_converter(
    factory: &IWICImagingFactory,
) -> windows::core::Result<IWICFormatConverter> {
    (API.wic_create_format_converter)(factory)
}
pub fn wic_initialize_converter(
    converter: &IWICFormatConverter,
    frame: &IWICBitmapFrameDecode,
) -> windows::core::Result<()> {
    (API.wic_initialize_converter)(converter, frame)
}
pub fn wic_copy_pixels(
    converter: &IWICFormatConverter,
    stride: u32,
    buf: &mut [u8],
) -> windows::core::Result<()> {
    (API.wic_copy_pixels)(converter, stride, buf)
}
pub fn co_create_preview_handler(clsid: &GUID) -> windows::core::Result<IPreviewHandler> {
    (API.co_create_preview_handler)(clsid)
}
pub fn preview_init_file(handler: &IPreviewHandler, path: &str) -> windows::core::Result<()> {
    (API.preview_init_file)(handler, path)
}
pub fn preview_set_window(
    handler: &IPreviewHandler,
    hwnd: HWND,
    rect: &RECT,
) -> windows::core::Result<()> {
    (API.preview_set_window)(handler, hwnd, rect)
}
pub fn preview_set_rect(handler: &IPreviewHandler, rect: &RECT) -> windows::core::Result<()> {
    (API.preview_set_rect)(handler, rect)
}
pub fn preview_do_preview(handler: &IPreviewHandler) -> windows::core::Result<()> {
    (API.preview_do_preview)(handler)
}
pub fn preview_unload(handler: &IPreviewHandler) -> windows::core::Result<()> {
    (API.preview_unload)(handler)
}
