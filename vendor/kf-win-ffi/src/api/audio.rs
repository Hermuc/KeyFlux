//! winmm `waveOut` 音频设备 API 原语表与安全封装。

use std::sync::LazyLock;

use windows::Win32::Media::Audio::{HWAVEOUT, MIDI_WAVE_OPEN_TYPE, WAVEFORMATEX, WAVEHDR};

pub(crate) struct Api {
    pub(crate) wave_out_open:
        fn(Option<&mut HWAVEOUT>, u32, &WAVEFORMATEX, MIDI_WAVE_OPEN_TYPE) -> u32,
    pub(crate) wave_out_prepare_header: fn(HWAVEOUT, &mut WAVEHDR, u32) -> u32,
    pub(crate) wave_out_reset: fn(HWAVEOUT) -> u32,
    pub(crate) wave_out_write: fn(HWAVEOUT, &mut WAVEHDR, u32) -> u32,
    pub(crate) wave_out_unprepare_header: fn(HWAVEOUT, &mut WAVEHDR, u32) -> u32,
    pub(crate) wave_out_close: fn(HWAVEOUT) -> u32,
}

// SAFETY: `windows` crate 的 Win32 调用签名逐字镜像到函数指针表；表只装载函数指针，
// 参数有效性由本模块的安全封装按 Win32 契约保证。
pub(crate) static API: LazyLock<Api> = LazyLock::new(|| unsafe {
    use windows::Win32::Media::Audio::{
        waveOutClose, waveOutOpen, waveOutPrepareHeader, waveOutReset, waveOutUnprepareHeader,
        waveOutWrite,
    };
    Api {
        wave_out_open: |dev, device_id, wfx, flags| {
            waveOutOpen(
                dev.map(|d| d as *mut HWAVEOUT),
                device_id,
                wfx as *const WAVEFORMATEX,
                None,
                None,
                flags,
            )
        },
        wave_out_prepare_header: |hwo, hdr, size| {
            waveOutPrepareHeader(hwo, hdr as *mut WAVEHDR, size)
        },
        wave_out_reset: |hwo| waveOutReset(hwo),
        wave_out_write: |hwo, hdr, size| waveOutWrite(hwo, hdr as *mut WAVEHDR, size),
        wave_out_unprepare_header: |hwo, hdr, size| {
            waveOutUnprepareHeader(hwo, hdr as *mut WAVEHDR, size)
        },
        wave_out_close: |hwo| waveOutClose(hwo),
    }
});

pub fn waveOutOpen(
    phwo: Option<&mut HWAVEOUT>,
    udeviceid: u32,
    pwfx: &WAVEFORMATEX,
    fdwopen: MIDI_WAVE_OPEN_TYPE,
) -> u32 {
    (API.wave_out_open)(phwo, udeviceid, pwfx, fdwopen)
}

pub fn waveOutPrepareHeader(hwo: HWAVEOUT, pwh: &mut WAVEHDR, cbwh: u32) -> u32 {
    (API.wave_out_prepare_header)(hwo, pwh, cbwh)
}

pub fn waveOutWrite(hwo: HWAVEOUT, pwh: &mut WAVEHDR, cbwh: u32) -> u32 {
    (API.wave_out_write)(hwo, pwh, cbwh)
}

pub fn waveOutUnprepareHeader(hwo: HWAVEOUT, pwh: &mut WAVEHDR, cbwh: u32) -> u32 {
    (API.wave_out_unprepare_header)(hwo, pwh, cbwh)
}

pub fn waveOutReset(hwo: HWAVEOUT) -> u32 {
    (API.wave_out_reset)(hwo)
}

pub fn waveOutClose(hwo: HWAVEOUT) -> u32 {
    (API.wave_out_close)(hwo)
}
