use std::mem::ManuallyDrop;

use rusplay_core::{Codec, Resolution};
use windows::{
    Win32::{
        Media::MediaFoundation::{
            IMFActivate, IMFMediaType, IMFSample, IMFTransform, MF_E_NO_MORE_TYPES,
            MF_E_NOTACCEPTING, MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE,
            MF_LOW_LATENCY, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE,
            MF_MT_MINIMUM_DISPLAY_APERTURE, MF_MT_SUBTYPE, MF_SA_D3D11_AWARE, MFCreateMediaType,
            MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Video, MFT_CATEGORY_VIDEO_DECODER,
            MFT_ENUM_FLAG_LOCALMFT, MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT,
            MFT_MESSAGE_COMMAND_DRAIN, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
            MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_MESSAGE_SET_D3D_MANAGER,
            MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES,
            MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MFT_REGISTER_TYPE_INFO, MFTEnumEx, MFVideoArea,
            MFVideoFormat_AV1, MFVideoFormat_H264, MFVideoFormat_HEVC,
            MFVideoInterlace_Progressive,
        },
        System::Com::CoTaskMemFree,
    },
    core::{GUID, Interface},
};

use crate::{
    DecodeError,
    dxva::{self, Aperture, SurfaceFormat},
    error::{MediaFoundationCall, media_foundation},
    media_foundation::device::Device,
};

const STREAM: u32 = 0;
const MAX_STREAM_CHANGES: u32 = 4;

const fn input_subtype(codec: Codec) -> GUID {
    match codec {
        Codec::H264 => MFVideoFormat_H264,
        Codec::Hevc => MFVideoFormat_HEVC,
        Codec::Av1 => MFVideoFormat_AV1,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OutputFormat {
    pub surface: SurfaceFormat,
    pub visible: Resolution,
}

pub(crate) struct Output {
    pub sample: IMFSample,
    pub format: OutputFormat,
}

pub(crate) enum Accepted {
    Yes,
    Full(windows::core::Error),
}

pub(crate) struct Transform {
    codec: Codec,
    mft: IMFTransform,
    format: Option<OutputFormat>,
}

impl Transform {
    pub fn open(codec: Codec, device: &Device) -> Result<Self, DecodeError> {
        let mft = find(codec)?;
        let attributes = unsafe { mft.GetAttributes() }
            .map_err(media_foundation(MediaFoundationCall::TransformAttributes))?;

        unsafe { attributes.SetUINT32(&MF_LOW_LATENCY, 1) }
            .map_err(media_foundation(MediaFoundationCall::SetLowLatency))?;
        unsafe {
            mft.ProcessMessage(
                MFT_MESSAGE_SET_D3D_MANAGER,
                device.manager.as_raw() as usize,
            )
        }
        .map_err(media_foundation(MediaFoundationCall::SetD3dManager))?;

        let input = unsafe { MFCreateMediaType() }
            .map_err(media_foundation(MediaFoundationCall::CreateMediaType))?;
        let subtype = input_subtype(codec);

        unsafe { input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video) }
            .and_then(|()| unsafe { input.SetGUID(&MF_MT_SUBTYPE, &raw const subtype) })
            .and_then(|()| unsafe {
                input.SetUINT32(
                    &MF_MT_INTERLACE_MODE,
                    MFVideoInterlace_Progressive.0.cast_unsigned(),
                )
            })
            .map_err(media_foundation(MediaFoundationCall::SetMediaTypeAttribute))?;
        unsafe { mft.SetInputType(STREAM, &input, 0) }
            .map_err(media_foundation(MediaFoundationCall::SetInputType))?;

        let mut transform = Self {
            codec,
            mft,
            format: None,
        };

        transform.negotiate()?;
        transform.require_provided_samples()?;
        unsafe {
            transform
                .mft
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
        }
        .and_then(|()| unsafe {
            transform
                .mft
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
        })
        .map_err(media_foundation(MediaFoundationCall::BeginStreaming))?;
        Ok(transform)
    }

    pub fn push(&mut self, sample: &IMFSample) -> Result<Accepted, DecodeError> {
        match unsafe { self.mft.ProcessInput(STREAM, sample, 0) } {
            Ok(()) => Ok(Accepted::Yes),
            Err(source) if source.code() == MF_E_NOTACCEPTING => Ok(Accepted::Full(source)),
            Err(source) => Err(DecodeError::MediaFoundation {
                call: MediaFoundationCall::ProcessInput,
                source,
            }),
        }
    }

    pub fn pull(&mut self) -> Result<Option<Output>, DecodeError> {
        let mut changes = 0;

        loop {
            let mut buffers = [MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: STREAM,
                pSample: ManuallyDrop::new(None),
                dwStatus: 0,
                pEvents: ManuallyDrop::new(None),
            }];
            let mut status = 0;

            let result = unsafe { self.mft.ProcessOutput(0, &mut buffers, &raw mut status) };
            let [mut buffer] = buffers;
            let sample = unsafe { ManuallyDrop::take(&mut buffer.pSample) };

            drop(unsafe { ManuallyDrop::take(&mut buffer.pEvents) });

            match result {
                Ok(()) => {
                    let Some(format) = self.format else {
                        return Err(DecodeError::MediaFoundationOutputTypeMissing {
                            codec: self.codec,
                        });
                    };

                    return Ok(sample.map(|sample| Output { sample, format }));
                }

                Err(source) if source.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                    return Ok(None);
                }

                Err(source) if source.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    changes += 1;

                    if changes > MAX_STREAM_CHANGES {
                        return Err(DecodeError::MediaFoundationStreamChangeLoop {
                            codec: self.codec,
                            changes,
                        });
                    }

                    self.negotiate()?;
                }

                Err(source) => {
                    return Err(DecodeError::MediaFoundation {
                        call: MediaFoundationCall::ProcessOutput,
                        source,
                    });
                }
            }
        }
    }

    pub fn drain(&mut self) -> Result<(), DecodeError> {
        unsafe { self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0) }
            .map_err(media_foundation(MediaFoundationCall::Drain))
    }

    fn negotiate(&mut self) -> Result<(), DecodeError> {
        for index in 0.. {
            let offered = match unsafe { self.mft.GetOutputAvailableType(STREAM, index) } {
                Ok(offered) => offered,
                Err(source) if source.code() == MF_E_NO_MORE_TYPES => break,

                Err(source) => {
                    return Err(DecodeError::MediaFoundation {
                        call: MediaFoundationCall::OutputAvailableType,
                        source,
                    });
                }
            };
            let Ok(subtype) = (unsafe { offered.GetGUID(&MF_MT_SUBTYPE) }) else {
                continue;
            };
            let Some(surface) = SurfaceFormat::from_subtype(subtype.to_u128()) else {
                continue;
            };

            unsafe { self.mft.SetOutputType(STREAM, &offered, 0) }
                .map_err(media_foundation(MediaFoundationCall::SetOutputType))?;

            let current = unsafe { self.mft.GetOutputCurrentType(STREAM) }
                .map_err(media_foundation(MediaFoundationCall::OutputCurrentType))?;

            self.format = Some(self.output_format(&current, surface)?);
            return Ok(());
        }
        Err(DecodeError::MediaFoundationOutputTypeMissing { codec: self.codec })
    }

    fn output_format(
        &self,
        media: &IMFMediaType,
        surface: SurfaceFormat,
    ) -> Result<OutputFormat, DecodeError> {
        let packed = unsafe { media.GetUINT64(&MF_MT_FRAME_SIZE) }
            .map_err(media_foundation(MediaFoundationCall::OutputTypeAttribute))?;
        let coded = dxva::unpack_frame_size(packed);
        let visible = dxva::visible_size(coded, aperture(media)).map_err(|origin| {
            DecodeError::CropOriginUnsupported {
                codec: self.codec,
                left: origin.left,
                top: origin.top,
            }
        })?;

        Ok(OutputFormat { surface, visible })
    }

    fn require_provided_samples(&self) -> Result<(), DecodeError> {
        let info = unsafe { self.mft.GetOutputStreamInfo(STREAM) }
            .map_err(media_foundation(MediaFoundationCall::OutputStreamInfo))?;
        let provided = (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0
            | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0)
            .cast_unsigned();

        if info.dwFlags & provided == 0 {
            return Err(DecodeError::MediaFoundationOutputNotTexture { codec: self.codec });
        }
        Ok(())
    }
}

fn aperture(media: &IMFMediaType) -> Option<Aperture> {
    let mut area = MFVideoArea::default();

    let bytes = unsafe {
        std::slice::from_raw_parts_mut((&raw mut area).cast::<u8>(), size_of::<MFVideoArea>())
    };

    unsafe { media.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, bytes, None) }.ok()?;
    Some(Aperture {
        left: area.OffsetX.value,
        top: area.OffsetY.value,
        width: area.Area.cx,
        height: area.Area.cy,
    })
}

pub(crate) fn available(codec: Codec) -> bool {
    find(codec).is_ok()
}

fn find(codec: Codec) -> Result<IMFTransform, DecodeError> {
    let activates = activates(codec)?;

    if activates.is_empty() {
        return Err(DecodeError::MediaFoundationTransformMissing { codec });
    }

    for activate in activates {
        let Ok(transform) = (unsafe { activate.ActivateObject::<IMFTransform>() }) else {
            continue;
        };
        let aware = unsafe { transform.GetAttributes() }
            .and_then(|attributes| unsafe { attributes.GetUINT32(&MF_SA_D3D11_AWARE) })
            .is_ok_and(|aware| aware != 0);

        if aware {
            return Ok(transform);
        }

        drop(unsafe { activate.ShutdownObject() });
    }
    Err(DecodeError::MediaFoundationNotD3d11Aware { codec })
}

fn activates(codec: Codec) -> Result<Vec<IMFActivate>, DecodeError> {
    let input = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: input_subtype(codec),
    };
    let mut array: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0_u32;

    unsafe {
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_DECODER,
            MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_LOCALMFT | MFT_ENUM_FLAG_SORTANDFILTER,
            Some(&raw const input),
            None,
            &raw mut array,
            &raw mut count,
        )
    }
    .map_err(media_foundation(MediaFoundationCall::EnumTransforms))?;

    if array.is_null() {
        return Ok(Vec::new());
    }

    let found = (0..count as usize)
        .filter_map(|index| unsafe { array.add(index).read() })
        .collect();

    unsafe { CoTaskMemFree(Some(array.cast_const().cast())) };
    Ok(found)
}

pub(crate) fn input_sample(data: &[u8], time: i64) -> Result<IMFSample, DecodeError> {
    let length = u32::try_from(data.len())
        .map_err(|_| DecodeError::MediaFoundationPacketTooLarge { bytes: data.len() })?;
    let buffer = unsafe { MFCreateMemoryBuffer(length) }
        .map_err(media_foundation(MediaFoundationCall::CreateBuffer))?;
    let mut pointer = std::ptr::null_mut();

    unsafe { buffer.Lock(&raw mut pointer, None, None) }
        .map_err(media_foundation(MediaFoundationCall::LockBuffer))?;
    unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), pointer, data.len()) };
    unsafe { buffer.Unlock() }
        .and_then(|()| unsafe { buffer.SetCurrentLength(length) })
        .map_err(media_foundation(MediaFoundationCall::LockBuffer))?;

    let sample =
        unsafe { MFCreateSample() }.map_err(media_foundation(MediaFoundationCall::CreateSample))?;

    unsafe { sample.AddBuffer(&buffer) }
        .and_then(|()| unsafe { sample.SetSampleTime(time) })
        .map_err(media_foundation(MediaFoundationCall::CreateSample))?;
    Ok(sample)
}
