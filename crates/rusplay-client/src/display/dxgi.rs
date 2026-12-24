use std::mem;

#[cfg(feature = "window")]
use windows::Win32::{
    Foundation::HWND,
    Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromWindow},
};
use windows::{
    Win32::{
        Devices::Display::{
            DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
            DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_HEADER,
            DISPLAYCONFIG_DEVICE_INFO_TYPE, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO,
            DISPLAYCONFIG_SDR_WHITE_LEVEL, DISPLAYCONFIG_SOURCE_DEVICE_NAME,
            DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS,
            QueryDisplayConfig,
        },
        Foundation::{ERROR_SUCCESS, LUID, POINT},
        Graphics::{
            Dxgi::{CreateDXGIFactory1, DXGI_OUTPUT_DESC1, IDXGIFactory1, IDXGIOutput6},
            Gdi::{HMONITOR, MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint},
        },
    },
    core::Interface,
};

use crate::display::{
    DisplayImage,
    advanced::{self, AdvancedColor, OutputMode},
};

pub(crate) fn primary_display() -> Option<DisplayImage> {
    let monitor = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };

    monitor_display(monitor)
}

#[cfg(feature = "window")]
pub(crate) fn window_display(window: isize) -> Option<DisplayImage> {
    let monitor = unsafe { MonitorFromWindow(HWND(window as *mut _), MONITOR_DEFAULTTONEAREST) };

    monitor_display(monitor)
}

fn monitor_display(monitor: HMONITOR) -> Option<DisplayImage> {
    if monitor.is_invalid() {
        return None;
    }

    let desc = output_description(monitor)?;
    let name = wide_string(&desc.DeviceName);

    Some(advanced::display_image(&AdvancedColor {
        mode: OutputMode::of_color_space(desc.ColorSpace.0),
        red: desc.RedPrimary,
        green: desc.GreenPrimary,
        blue: desc.BluePrimary,
        white: desc.WhitePoint,
        min_nits: desc.MinLuminance,
        max_nits: desc.MaxLuminance,
        max_full_frame_nits: desc.MaxFullFrameLuminance,
        sdr_white_nits: sdr_white_level(&name).and_then(advanced::sdr_white_nits),
    }))
}

fn output_description(monitor: HMONITOR) -> Option<DXGI_OUTPUT_DESC1> {
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.ok()?;

    (0..)
        .map_while(|adapter_index| unsafe { factory.EnumAdapters1(adapter_index) }.ok())
        .flat_map(|adapter| {
            (0..).map_while(move |output_index| unsafe { adapter.EnumOutputs(output_index) }.ok())
        })
        .filter_map(|output| output.cast::<IDXGIOutput6>().ok())
        .filter_map(|output| unsafe { output.GetDesc1() }.ok())
        .find(|desc| desc.Monitor == monitor)
}

fn sdr_white_level(device_name: &str) -> Option<u32> {
    let mut paths_len = 0;
    let mut modes_len = 0;

    let sized = unsafe {
        GetDisplayConfigBufferSizes(
            QDC_ONLY_ACTIVE_PATHS,
            &raw mut paths_len,
            &raw mut modes_len,
        )
    };

    if sized != ERROR_SUCCESS {
        return None;
    }

    let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); paths_len as usize];
    let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); modes_len as usize];

    let queried = unsafe {
        QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &raw mut paths_len,
            paths.as_mut_ptr(),
            &raw mut modes_len,
            modes.as_mut_ptr(),
            None,
        )
    };

    if queried != ERROR_SUCCESS {
        return None;
    }

    paths.truncate(paths_len as usize);

    paths.iter().find_map(|path| {
        let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
            header: header(
                DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>(),
                path.sourceInfo.adapterId,
                path.sourceInfo.id,
            ),
            ..Default::default()
        };

        let named = unsafe { DisplayConfigGetDeviceInfo(&raw mut source.header) } == 0;

        if !named || wide_string(&source.viewGdiDeviceName) != device_name {
            return None;
        }

        let mut white = DISPLAYCONFIG_SDR_WHITE_LEVEL {
            header: header(
                DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
                mem::size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>(),
                path.targetInfo.adapterId,
                path.targetInfo.id,
            ),
            SDRWhiteLevel: 0,
        };

        (unsafe { DisplayConfigGetDeviceInfo(&raw mut white.header) } == 0)
            .then_some(white.SDRWhiteLevel)
    })
}

fn header(
    kind: DISPLAYCONFIG_DEVICE_INFO_TYPE,
    size: usize,
    adapter: LUID,
    id: u32,
) -> DISPLAYCONFIG_DEVICE_INFO_HEADER {
    DISPLAYCONFIG_DEVICE_INFO_HEADER {
        r#type: kind,
        size: u32::try_from(size).unwrap_or_default(),
        adapterId: adapter,
        id,
    }
}

fn wide_string(wide: &[u16]) -> String {
    let end = wide
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(wide.len());

    String::from_utf16_lossy(&wide[..end])
}
