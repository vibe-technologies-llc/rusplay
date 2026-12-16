use std::{marker::PhantomData, mem::ManuallyDrop, ptr, slice};

use rusplay_core::Codec;
use windows::{
    Win32::{
        Foundation::{E_INVALIDARG, E_POINTER, LUID, RPC_E_CHANGED_MODE},
        Graphics::Dxgi::{
            CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_ERROR_NOT_FOUND, IDXGIFactory1,
        },
        Media::MediaFoundation::{
            ICodecAPI, IMFActivate, IMFAttributes, IMFMediaBuffer, IMFMediaEventGenerator,
            IMFMediaType, IMFSample, IMFTransform, MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS, MEError,
            METransformHaveOutput, METransformNeedInput, MF_E_NO_EVENTS_AVAILABLE,
            MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE, MF_EVENT_FLAG_NO_WAIT,
            MF_LOW_LATENCY, MF_MT_SUBTYPE, MF_TRANSFORM_ASYNC, MF_TRANSFORM_ASYNC_UNLOCK,
            MF_VERSION, MFCreateAttributes, MFCreateMediaType, MFCreateMemoryBuffer,
            MFCreateSample, MFMediaType_Video, MFSTARTUP_LITE, MFSampleExtension_CleanPoint,
            MFShutdown, MFStartup, MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_ADAPTER_LUID,
            MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER, MFT_MESSAGE_NOTIFY_END_STREAMING,
            MFT_MESSAGE_TYPE, MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES,
            MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MFT_REGISTER_TYPE_INFO, MFTEnum2,
        },
        System::{
            Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize},
            Variant::VARIANT,
        },
    },
    core::{Error, GUID, HRESULT, Interface},
};

use super::{
    codec_api::{CodecProperty, CodecValue},
    media_type::{AttributeValue, codec_subtype},
};
use crate::EncodeError;

const NVIDIA_VENDOR: u32 = 0x10de;
const WAIT: MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS = MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS(0);

pub(super) struct Apartment {
    joined: bool,
    _thread_bound: PhantomData<*const ()>,
}

impl Apartment {
    pub(super) fn enter() -> Result<Self, EncodeError> {
        let result = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };

        if result == RPC_E_CHANGED_MODE {
            return Ok(Self {
                joined: false,
                _thread_bound: PhantomData,
            });
        }

        result.ok().map_err(EncodeError::ComApartment)?;

        Ok(Self {
            joined: true,
            _thread_bound: PhantomData,
        })
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        if self.joined {
            unsafe { CoUninitialize() };
        }
    }
}

pub(super) struct Runtime(());

impl Runtime {
    pub(super) fn start() -> Result<Self, EncodeError> {
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) }
            .map_err(EncodeError::MediaFoundationStartup)?;

        Ok(Self(()))
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        let _ = unsafe { MFShutdown() };
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AdapterInfo {
    pub luid: u64,
    pub vendor: u32,
    pub software: bool,
}

impl AdapterInfo {
    pub(crate) const fn is_nvidia(self) -> bool {
        self.vendor == NVIDIA_VENDOR
    }
}

fn luid_value(luid: LUID) -> u64 {
    (u64::from(luid.HighPart.cast_unsigned()) << 32) | u64::from(luid.LowPart)
}

pub(super) fn adapters() -> Result<Vec<AdapterInfo>, EncodeError> {
    let factory: IDXGIFactory1 =
        unsafe { CreateDXGIFactory1() }.map_err(EncodeError::AdapterEnumeration)?;
    let software = DXGI_ADAPTER_FLAG_SOFTWARE.0.cast_unsigned();
    let mut found = Vec::new();
    let mut index = 0;

    loop {
        let adapter = match unsafe { factory.EnumAdapters1(index) } {
            Ok(adapter) => adapter,
            Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => return Ok(found),
            Err(error) => return Err(EncodeError::AdapterEnumeration(error)),
        };
        let description = unsafe { adapter.GetDesc1() }.map_err(EncodeError::AdapterEnumeration)?;

        found.push(AdapterInfo {
            luid: luid_value(description.AdapterLuid),
            vendor: description.VendorId,
            software: description.Flags & software != 0,
        });
        index += 1;
    }
}

fn adapter_filter(luid: u64) -> Result<IMFAttributes, EncodeError> {
    let mut attributes = None;

    unsafe { MFCreateAttributes(&raw mut attributes, 1) }.map_err(EncodeError::MftEnum)?;

    let attributes = attributes.ok_or_else(|| EncodeError::MftEnum(Error::from(E_POINTER)))?;

    unsafe { attributes.SetBlob(&MFT_ENUM_ADAPTER_LUID, &luid.to_le_bytes()) }
        .map_err(EncodeError::MftEnum)?;

    Ok(attributes)
}

pub(super) fn hardware_encoders(
    codec: Codec,
    luid: Option<u64>,
) -> Result<Vec<IMFActivate>, EncodeError> {
    let output = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: codec_subtype(codec),
    };
    let filter = luid.map(adapter_filter).transpose()?;
    let mut list: *mut Option<IMFActivate> = ptr::null_mut();
    let mut count = 0_u32;

    unsafe {
        MFTEnum2(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
            None,
            Some(&raw const output),
            filter.as_ref(),
            &raw mut list,
            &raw mut count,
        )
    }
    .map_err(EncodeError::MftEnum)?;

    if list.is_null() {
        return Ok(Vec::new());
    }

    let entries = unsafe { slice::from_raw_parts_mut(list, count as usize) };
    let found = entries.iter_mut().filter_map(Option::take).collect();

    unsafe { CoTaskMemFree(Some(list.cast_const().cast())) };

    Ok(found)
}

pub(super) fn media_type(attributes: &[(GUID, AttributeValue)]) -> Result<IMFMediaType, Error> {
    let media_type = unsafe { MFCreateMediaType() }?;

    apply(&media_type, attributes)?;

    Ok(media_type)
}

pub(super) fn apply(
    target: &IMFAttributes,
    attributes: &[(GUID, AttributeValue)],
) -> Result<(), Error> {
    for (key, value) in attributes {
        match value {
            AttributeValue::U32(number) => unsafe { target.SetUINT32(key, *number) }?,
            AttributeValue::U64(number) => unsafe { target.SetUINT64(key, *number) }?,
            AttributeValue::Guid(guid) => unsafe { target.SetGUID(key, guid) }?,
        }
    }

    Ok(())
}

pub(super) fn subtype(media_type: &IMFMediaType) -> Option<GUID> {
    unsafe { media_type.GetGUID(&MF_MT_SUBTYPE) }.ok()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Event {
    NeedInput,
    HaveOutput,
    Failed(HRESULT),
    Other,
}

pub(super) enum Output {
    Sample(IMFSample),
    StreamChange,
    NeedMoreInput,
}

pub(super) struct Transform {
    activate: IMFActivate,
    mft: IMFTransform,
    codec_api: ICodecAPI,
    events: IMFMediaEventGenerator,
    input_stream: u32,
    output_stream: u32,
}

struct Interfaces {
    codec_api: ICodecAPI,
    events: IMFMediaEventGenerator,
    input_stream: u32,
    output_stream: u32,
}

fn prepare(transform: &IMFTransform) -> Result<Interfaces, EncodeError> {
    let attributes = unsafe { transform.GetAttributes() }.map_err(EncodeError::MftAttributes)?;

    if unsafe { attributes.GetUINT32(&MF_TRANSFORM_ASYNC) }.unwrap_or(0) == 0 {
        return Err(EncodeError::MftNotAsync);
    }

    unsafe { attributes.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1) }
        .map_err(EncodeError::MftAttributes)?;
    unsafe { attributes.SetUINT32(&MF_LOW_LATENCY, 1) }.map_err(EncodeError::MftAttributes)?;

    let codec_api = transform.cast().map_err(EncodeError::CodecApiMissing)?;
    let events = transform.cast().map_err(EncodeError::MftEvent)?;
    let mut inputs = [0_u32];
    let mut outputs = [0_u32];

    let listed = unsafe { transform.GetStreamIDs(&mut inputs, &mut outputs) }.is_ok();

    Ok(Interfaces {
        codec_api,
        events,
        input_stream: if listed { inputs[0] } else { 0 },
        output_stream: if listed { outputs[0] } else { 0 },
    })
}

impl Transform {
    pub(super) fn activate(activate: IMFActivate) -> Result<Self, EncodeError> {
        let transform: IMFTransform =
            unsafe { activate.ActivateObject() }.map_err(EncodeError::MftActivate)?;

        match prepare(&transform) {
            Ok(Interfaces {
                codec_api,
                events,
                input_stream,
                output_stream,
            }) => Ok(Self {
                activate,
                mft: transform,
                codec_api,
                events,
                input_stream,
                output_stream,
            }),

            Err(error) => {
                drop(transform);

                let _ = unsafe { activate.ShutdownObject() };
                Err(error)
            }
        }
    }

    pub(super) fn set_value(
        &self,
        property: CodecProperty,
        value: CodecValue,
    ) -> Result<(), Error> {
        let variant = VARIANT::from(value);

        unsafe {
            self.codec_api
                .SetValue(&property.guid(), &raw const variant)
        }
    }

    pub(super) fn set_output_type(&self, media_type: &IMFMediaType) -> Result<(), Error> {
        unsafe { self.mft.SetOutputType(self.output_stream, media_type, 0) }
    }

    pub(super) fn set_input_type(&self, media_type: &IMFMediaType) -> Result<(), Error> {
        unsafe { self.mft.SetInputType(self.input_stream, media_type, 0) }
    }

    pub(super) fn input_types(&self) -> Vec<IMFMediaType> {
        (0..)
            .map_while(|index| {
                unsafe { self.mft.GetInputAvailableType(self.input_stream, index) }.ok()
            })
            .collect()
    }

    pub(super) fn renegotiate_output(&self) -> Result<(), Error> {
        let offered = unsafe { self.mft.GetOutputAvailableType(self.output_stream, 0) }?;

        self.set_output_type(&offered)
    }

    pub(super) fn message(&self, message: MFT_MESSAGE_TYPE) -> Result<(), Error> {
        unsafe { self.mft.ProcessMessage(message, 0) }
    }

    pub(super) fn next_event(&self, wait: bool) -> Result<Option<Event>, Error> {
        let flags = if wait { WAIT } else { MF_EVENT_FLAG_NO_WAIT };
        let event = match unsafe { self.events.GetEvent(flags) } {
            Ok(event) => event,
            Err(error) if error.code() == MF_E_NO_EVENTS_AVAILABLE => return Ok(None),
            Err(error) => return Err(error),
        };
        let kind = unsafe { event.GetType() }?;
        let status = unsafe { event.GetStatus() }?;

        if status.is_err() {
            return Ok(Some(Event::Failed(status)));
        }

        Ok(Some(match kind {
            kind if kind == METransformNeedInput.0.cast_unsigned() => Event::NeedInput,
            kind if kind == METransformHaveOutput.0.cast_unsigned() => Event::HaveOutput,
            kind if kind == MEError.0.cast_unsigned() => Event::Failed(status),
            _ => Event::Other,
        }))
    }

    pub(super) fn process_input(&self, sample: &IMFSample) -> Result<(), Error> {
        unsafe { self.mft.ProcessInput(self.input_stream, sample, 0) }
    }

    pub(super) fn output_buffer_size(&self) -> Result<Option<u32>, Error> {
        let info = unsafe { self.mft.GetOutputStreamInfo(self.output_stream) }?;
        let provides = (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0
            | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0)
            .cast_unsigned();

        Ok((info.dwFlags & provides == 0).then_some(info.cbSize))
    }

    pub(super) fn process_output(&self, provided: Option<IMFSample>) -> Result<Output, Error> {
        let mut buffers = [MFT_OUTPUT_DATA_BUFFER {
            dwStreamID: self.output_stream,
            pSample: ManuallyDrop::new(provided),
            dwStatus: 0,
            pEvents: ManuallyDrop::new(None),
        }];
        let mut status = 0_u32;

        let result = unsafe { self.mft.ProcessOutput(0, &mut buffers, &raw mut status) };

        let [buffer] = &mut buffers;
        let sample = unsafe { ManuallyDrop::take(&mut buffer.pSample) };

        drop(unsafe { ManuallyDrop::take(&mut buffer.pEvents) });

        match result {
            Ok(()) => Ok(sample.map_or(Output::NeedMoreInput, Output::Sample)),
            Err(error) if error.code() == MF_E_TRANSFORM_STREAM_CHANGE => Ok(Output::StreamChange),

            Err(error) if error.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                Ok(Output::NeedMoreInput)
            }

            Err(error) => Err(error),
        }
    }
}

impl Drop for Transform {
    fn drop(&mut self) {
        let _ = self.message(MFT_MESSAGE_NOTIFY_END_STREAMING);
        let _ = unsafe { self.activate.ShutdownObject() };
    }
}

struct Locked<'a> {
    buffer: &'a IMFMediaBuffer,
    data: *mut u8,
    capacity: usize,
    length: usize,
}

impl<'a> Locked<'a> {
    fn new(buffer: &'a IMFMediaBuffer) -> Result<Self, Error> {
        let mut data = ptr::null_mut();
        let mut capacity = 0_u32;
        let mut length = 0_u32;

        unsafe {
            buffer.Lock(
                &raw mut data,
                Some(&raw mut capacity),
                Some(&raw mut length),
            )
        }?;

        if data.is_null() {
            let _ = unsafe { buffer.Unlock() };

            return Err(Error::from(E_POINTER));
        }

        Ok(Self {
            buffer,
            data,
            capacity: capacity as usize,
            length: length as usize,
        })
    }

    fn written(&self) -> &[u8] {
        unsafe { slice::from_raw_parts(self.data, self.length.min(self.capacity)) }
    }

    fn whole(&mut self) -> &mut [u8] {
        unsafe { slice::from_raw_parts_mut(self.data, self.capacity) }
    }
}

impl Drop for Locked<'_> {
    fn drop(&mut self) {
        let _ = unsafe { self.buffer.Unlock() };
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct SampleTiming {
    pub time: i64,
    pub duration: i64,
}

pub(super) fn input_sample(
    len: usize,
    fill: impl FnOnce(&mut [u8]),
    timing: SampleTiming,
) -> Result<IMFSample, Error> {
    let length = u32::try_from(len).map_err(|_| Error::from(E_INVALIDARG))?;
    let buffer = unsafe { MFCreateMemoryBuffer(length) }?;

    {
        let mut locked = Locked::new(&buffer)?;

        let Some(target) = locked.whole().get_mut(..len) else {
            return Err(Error::from(E_INVALIDARG));
        };

        fill(target);
    }

    unsafe { buffer.SetCurrentLength(length) }?;

    let sample = unsafe { MFCreateSample() }?;

    unsafe { sample.AddBuffer(&buffer) }?;
    unsafe { sample.SetSampleTime(timing.time) }?;
    unsafe { sample.SetSampleDuration(timing.duration) }?;

    Ok(sample)
}

pub(super) fn output_sample(size: u32) -> Result<IMFSample, Error> {
    let buffer = unsafe { MFCreateMemoryBuffer(size) }?;
    let sample = unsafe { MFCreateSample() }?;

    unsafe { sample.AddBuffer(&buffer) }?;

    Ok(sample)
}

pub(super) struct CodedSample {
    pub time: Option<i64>,
    pub clean_point: bool,
}

pub(super) fn read_sample(
    sample: &IMFSample,
    out: impl FnOnce(&[u8]),
) -> Result<CodedSample, Error> {
    let buffer = unsafe { sample.ConvertToContiguousBuffer() }?;

    {
        let locked = Locked::new(&buffer)?;

        out(locked.written());
    }

    Ok(CodedSample {
        time: unsafe { sample.GetSampleTime() }.ok(),
        clean_point: unsafe { sample.GetUINT32(&MFSampleExtension_CleanPoint) }
            .is_ok_and(|flag| flag != 0),
    })
}
