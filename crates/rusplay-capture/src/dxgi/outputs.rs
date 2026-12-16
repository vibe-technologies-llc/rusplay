use std::mem;

use rusplay_core::Resolution;
use windows::{
    Win32::{
        Devices::Display::{
            DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
            DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_HEADER,
            DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SDR_WHITE_LEVEL,
            DISPLAYCONFIG_SOURCE_DEVICE_NAME, DisplayConfigGetDeviceInfo,
            GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
        },
        Foundation::{ERROR_SUCCESS, LUID},
        Graphics::Dxgi::{
            Common::DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020, CreateDXGIFactory1, IDXGIAdapter1,
            IDXGIFactory1, IDXGIOutput, IDXGIOutput6,
        },
    },
    core::Interface,
};

use crate::{CaptureError, OutputColor};

const SDR_WHITE_LEVEL_UNIT_NITS: f32 = 80.0;
const SDR_WHITE_LEVEL_SCALE: f32 = 1000.0;
const DEFAULT_SDR_WHITE_NITS: f32 = SDR_WHITE_LEVEL_UNIT_NITS;

#[derive(Clone, Debug, PartialEq)]
pub struct DxgiOutput {
    pub name: String,
    pub adapter_name: String,
    pub adapter_luid: u64,
    pub position: (i32, i32),
    pub resolution: Resolution,
    pub color: OutputColor,
    pub(crate) adapter_index: u32,
    pub(crate) output_index: u32,
}

pub fn desktop_outputs() -> Result<Vec<DxgiOutput>, CaptureError> {
    let factory: IDXGIFactory1 =
        unsafe { CreateDXGIFactory1() }.map_err(CaptureError::DxgiFactory)?;
    let white_levels = sdr_white_levels();
    let mut outputs = Vec::new();

    for adapter_index in 0.. {
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(adapter_index) }) else {
            break;
        };
        let adapter_desc = unsafe { adapter.GetDesc1() }.map_err(CaptureError::DxgiAdapter)?;

        for output_index in 0.. {
            let Ok(output) = (unsafe { adapter.EnumOutputs(output_index) }) else {
                break;
            };

            if let Some(described) = describe(
                &output,
                &adapter_desc.Description,
                adapter_desc.AdapterLuid,
                &white_levels,
            )? {
                outputs.push(DxgiOutput {
                    adapter_index,
                    output_index,
                    ..described
                });
            }
        }
    }

    Ok(outputs)
}

pub(crate) fn find_output(
    factory: &IDXGIFactory1,
    wanted: &DxgiOutput,
) -> Result<(IDXGIAdapter1, IDXGIOutput), CaptureError> {
    let missing = || CaptureError::DxgiOutputMissing {
        name: wanted.name.clone(),
    };
    let adapter = unsafe { factory.EnumAdapters1(wanted.adapter_index) }.map_err(|_| missing())?;

    let output = unsafe { adapter.EnumOutputs(wanted.output_index) }.map_err(|_| missing())?;
    let desc = unsafe { output.GetDesc() }.map_err(CaptureError::DxgiOutputDescription)?;

    if wide_string(&desc.DeviceName) == wanted.name {
        Ok((adapter, output))
    } else {
        Err(missing())
    }
}

pub(crate) fn current_color(output: &IDXGIOutput) -> Result<OutputColor, CaptureError> {
    let white_levels = sdr_white_levels();
    let six: IDXGIOutput6 = output.cast().map_err(CaptureError::DxgiOutputDescription)?;
    let desc = unsafe { six.GetDesc1() }.map_err(CaptureError::DxgiOutputDescription)?;
    let name = wide_string(&desc.DeviceName);

    Ok(output_color(&desc, white_level(&white_levels, &name)))
}

pub(crate) const fn luid_value(luid: LUID) -> u64 {
    (luid.HighPart.cast_unsigned() as u64) << 32 | luid.LowPart as u64
}

fn describe(
    output: &IDXGIOutput,
    adapter_name: &[u16],
    adapter_luid: LUID,
    white_levels: &[(String, f32)],
) -> Result<Option<DxgiOutput>, CaptureError> {
    let six: IDXGIOutput6 = output.cast().map_err(CaptureError::DxgiOutputDescription)?;
    let desc = unsafe { six.GetDesc1() }.map_err(CaptureError::DxgiOutputDescription)?;

    if !desc.AttachedToDesktop.as_bool() {
        return Ok(None);
    }

    let name = wide_string(&desc.DeviceName);
    let rect = desc.DesktopCoordinates;
    let width = u32::try_from(rect.right - rect.left).unwrap_or_default();
    let height = u32::try_from(rect.bottom - rect.top).unwrap_or_default();

    Ok(Some(DxgiOutput {
        color: output_color(&desc, white_level(white_levels, &name)),
        name,
        adapter_name: wide_string(adapter_name),
        adapter_luid: luid_value(adapter_luid),
        position: (rect.left, rect.top),
        resolution: Resolution::new(width, height),
        adapter_index: 0,
        output_index: 0,
    }))
}

fn output_color(
    desc: &windows::Win32::Graphics::Dxgi::DXGI_OUTPUT_DESC1,
    sdr_white_nits: f32,
) -> OutputColor {
    OutputColor {
        hdr: desc.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020,
        red: desc.RedPrimary,
        green: desc.GreenPrimary,
        blue: desc.BluePrimary,
        white: desc.WhitePoint,
        min_nits: desc.MinLuminance,
        max_nits: desc.MaxLuminance,
        sdr_white_nits,
    }
}

fn white_level(levels: &[(String, f32)], name: &str) -> f32 {
    levels
        .iter()
        .find(|(device, _)| device == name)
        .map_or(DEFAULT_SDR_WHITE_NITS, |(_, nits)| *nits)
}

fn sdr_white_levels() -> Vec<(String, f32)> {
    let mut paths_len = 0;
    let mut modes_len = 0;

    if unsafe {
        GetDisplayConfigBufferSizes(
            QDC_ONLY_ACTIVE_PATHS,
            &raw mut paths_len,
            &raw mut modes_len,
        )
    } != ERROR_SUCCESS
    {
        return Vec::new();
    }

    let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); paths_len as usize];
    let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); modes_len as usize];

    if unsafe {
        QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &raw mut paths_len,
            paths.as_mut_ptr(),
            &raw mut modes_len,
            modes.as_mut_ptr(),
            None,
        )
    } != ERROR_SUCCESS
    {
        return Vec::new();
    }

    paths.truncate(paths_len as usize);

    paths
        .iter()
        .filter_map(|path| {
            let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                header: header(
                    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                    mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>(),
                    path.sourceInfo.adapterId,
                    path.sourceInfo.id,
                ),
                ..Default::default()
            };
            let mut white = DISPLAYCONFIG_SDR_WHITE_LEVEL {
                header: header(
                    DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
                    mem::size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>(),
                    path.targetInfo.adapterId,
                    path.targetInfo.id,
                ),
                SDRWhiteLevel: 0,
            };

            let named = unsafe { DisplayConfigGetDeviceInfo(&raw mut source.header) } == 0;
            let levelled = unsafe { DisplayConfigGetDeviceInfo(&raw mut white.header) } == 0;

            #[allow(clippy::cast_precision_loss)]
            let nits =
                white.SDRWhiteLevel as f32 / SDR_WHITE_LEVEL_SCALE * SDR_WHITE_LEVEL_UNIT_NITS;
            (named && levelled).then(|| (wide_string(&source.viewGdiDeviceName), nits))
        })
        .collect()
}

fn header(
    kind: windows::Win32::Devices::Display::DISPLAYCONFIG_DEVICE_INFO_TYPE,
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

pub(crate) fn wide_string(wide: &[u16]) -> String {
    let end = wide
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(wide.len());

    String::from_utf16_lossy(&wide[..end])
}
