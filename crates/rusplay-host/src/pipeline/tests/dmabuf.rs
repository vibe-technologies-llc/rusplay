use std::os::fd::{AsFd, OwnedFd};

use rusplay_capture::{BufferLease, DRM_FORMAT_MOD_LINEAR, DrmFourcc, Plane};
use rusplay_scale::{DmaBufImporter, ScaleError, udmabuf};

use super::*;

const DMABUF_STRIDE: u32 = 256;

pub(super) fn dmabuf_pipeline(config: Config) -> Option<GpuPipeline> {
    let pipeline = pipeline(config)?;

    hardware::require(
        DmaBufImporter::new(&pipeline.gpu.device).ok(),
        "dma-buf import",
    )?;
    hardware::require(udmabuf::create(&[0]), "udmabuf")?;

    Some(pipeline)
}

fn dmabuf_frame(fourcc: [u8; 4], color: ColorSpace, texel: impl Fn(u32) -> u32) -> Frame {
    let row_padding = (DMABUF_STRIDE - SIZE.width * 4) as usize;
    let bytes: Vec<u8> = (0..SIZE.height)
        .flat_map(|_| {
            (0..SIZE.width)
                .map(&texel)
                .flat_map(u32::to_le_bytes)
                .chain(std::iter::repeat_n(0, row_padding))
        })
        .collect();

    Frame {
        resolution: SIZE,
        format: DrmFourcc::from_code(fourcc),
        color,
        timestamp: Timestamp::ZERO,
        buffer: FrameBuffer::DmaBuf {
            fd: udmabuf::create(&bytes).unwrap(),
            modifier: DRM_FORMAT_MOD_LINEAR,
            planes: vec![Plane {
                offset: 0,
                stride: DMABUF_STRIDE,
            }],
            lease: BufferLease::detached(),
        },
    }
}

fn unimportable_frame() -> Frame {
    Frame {
        resolution: SIZE,
        format: DrmFourcc::from_code(*b"YUYV"),
        color: srgb(),
        timestamp: Timestamp::ZERO,
        buffer: FrameBuffer::DmaBuf {
            fd: OwnedFd::from(tempfile::tempfile().unwrap()),
            modifier: DRM_FORMAT_MOD_LINEAR,
            planes: vec![Plane {
                offset: 0,
                stride: DMABUF_STRIDE,
            }],
            lease: BufferLease::detached(),
        },
    }
}

#[test]
fn dmabuf_captures_convert_like_the_same_shared_memory_frames() {
    let Some(mut pipeline) = dmabuf_pipeline(config(pq_bt2020(), BitDepth::Ten)) else {
        return;
    };
    let gradient = |column: u32| column * 60;

    let shared_srgb = luma_row(
        &mut pipeline,
        &frame(*b"XR24", srgb(), |column| {
            xrgb8888(column * 15, 200, 255 - column * 15)
        }),
    );
    let imported_srgb = luma_row(
        &mut pipeline,
        &dmabuf_frame(*b"XR24", srgb(), |column| {
            xrgb8888(column * 15, 200, 255 - column * 15)
        }),
    );
    let shared_pq = luma_row(
        &mut pipeline,
        &frame(*b"XR30", pq_bt2020(), |column| {
            xrgb2101010(gradient(column), 400, 1023 - gradient(column))
        }),
    );
    let imported_pq = luma_row(
        &mut pipeline,
        &dmabuf_frame(*b"XR30", pq_bt2020(), |column| {
            xrgb2101010(gradient(column), 400, 1023 - gradient(column))
        }),
    );

    assert_eq!(shared_srgb, imported_srgb);
    assert_eq!(shared_pq, imported_pq);
}

#[test]
fn swizzled_dmabuf_formats_read_their_channel_order() {
    let Some(mut pipeline) = dmabuf_pipeline(config(srgb(), BitDepth::Eight)) else {
        return;
    };
    let colour = |column: u32| (column * 15, 255 - column * 15, 90);

    let reference = luma_row(
        &mut pipeline,
        &frame(*b"XR24", srgb(), |column| {
            let (red, green, blue) = colour(column);
            xrgb8888(red, green, blue)
        }),
    );
    let red_first = luma_row(
        &mut pipeline,
        &dmabuf_frame(*b"XB24", srgb(), |column| {
            let (red, green, blue) = colour(column);
            xbgr8888(red, green, blue)
        }),
    );
    let alpha_last = luma_row(
        &mut pipeline,
        &dmabuf_frame(*b"BX24", srgb(), |column| {
            let (red, green, blue) = colour(column);
            bgrx8888(red, green, blue)
        }),
    );

    assert_eq!(reference, red_first);

    for (expected, code) in reference.iter().zip(&alpha_last) {
        assert!(
            expected.abs_diff(*code) <= 1,
            "bx24: code {code}, expected {expected}"
        );
    }
}

#[test]
fn an_unimportable_dmabuf_asks_the_capture_for_shared_memory() {
    let Some(gpu) = open_gpu() else {
        return;
    };
    let fallback = ShmFallback::default();

    let mut with_fallback =
        GpuPipeline::new(gpu.clone(), Config::default(), Some(fallback.clone()));
    let mut without = GpuPipeline::new(gpu, Config::default(), None);

    let skipped = with_fallback.encode(&unimportable_frame(), true);
    let again = with_fallback.encode(&unimportable_frame(), true);
    let failed = without.encode(&unimportable_frame(), true);

    assert!(matches!(skipped, Ok(None)));
    assert!(matches!(again, Ok(None)));
    assert!(fallback.is_requested());
    assert_eq!(with_fallback.take_notices().dmabuf_fallbacks, 1);
    assert_eq!(with_fallback.take_notices(), PipelineNotices::default());
    assert!(with_fallback.encoder.is_none());
    assert!(matches!(
        failed,
        Err(HostError::Scale(
            ScaleError::DmaBufFormatUnsupported(_)
                | ScaleError::DmaBufImportUnavailable
                | ScaleError::DmaBufNeedsVulkan
        ))
    ));
}

#[test]
fn a_transient_import_error_drops_the_frame_without_leaving_dmabuf() {
    let Some(gpu) = open_gpu() else {
        return;
    };
    let fallback = ShmFallback::default();

    let mut pipeline = GpuPipeline::new(gpu, Config::default(), Some(fallback.clone()));
    let transient = || HostError::Scale(ScaleError::DmaBufNoMemoryType);

    let dropped = pipeline.import_failed(transient());
    let notices = pipeline.take_notices();
    let exhausted =
        (1..CONSECUTIVE_IMPORT_FAILURES).find_map(|_| pipeline.import_failed(transient()).err());

    assert!(matches!(dropped, Ok(None)));
    assert!(!fallback.is_requested());
    assert_eq!(notices.dmabuf_import_failures, 1);
    assert_eq!(notices.dmabuf_fallbacks, 0);
    assert!(exhausted.is_some());
}

#[test]
fn only_a_format_or_modifier_rejection_asks_for_shared_memory() {
    assert!(rejects_dmabuf(&HostError::Scale(
        ScaleError::DmaBufModifierUnsupported {
            fourcc: 0,
            modifier: 0
        }
    )));
    assert!(rejects_dmabuf(&HostError::CaptureFormatUnsupported {
        fourcc: DrmFourcc::from_code(*b"XR24")
    }));
    assert!(!rejects_dmabuf(&HostError::Scale(
        ScaleError::DmaBufNoMemoryType
    )));
    assert!(!rejects_dmabuf(&HostError::CaptureOpaqueFd));
}

#[test]
fn gpu_fence_waits_convert_like_cpu_fence_waits() {
    let mut on = config(srgb(), BitDepth::Eight);

    on.capture.dmabuf_gpu_fence_wait = true;

    let mut off = on.clone();

    off.capture.dmabuf_gpu_fence_wait = false;

    let (Some(mut gpu_wait), Some(mut cpu_wait)) = (dmabuf_pipeline(on), dmabuf_pipeline(off))
    else {
        return;
    };
    let texel = |column: u32| xrgb8888(column * 15, 200, 255 - column * 15);

    let gpu_waited = luma_row(&mut gpu_wait, &dmabuf_frame(*b"XR24", srgb(), texel));
    let cpu_waited = luma_row(&mut cpu_wait, &dmabuf_frame(*b"XR24", srgb(), texel));

    assert!(gpu_wait.fence_waiter.is_some());
    assert!(cpu_wait.fence_waiter.is_none());
    assert_eq!(gpu_waited, cpu_waited);
}

#[test]
fn a_fence_the_gpu_cannot_wait_on_falls_back_to_the_cpu_wait() {
    let mut config = config(srgb(), BitDepth::Eight);

    config.capture.dmabuf_fence_timeout_ms = 5;

    let Some(pipeline) = dmabuf_pipeline(config) else {
        return;
    };
    let (unready, _peer) = std::os::unix::net::UnixStream::pair().unwrap();

    let fence = pipeline.gate_on_writes(unready.as_fd()).unwrap();

    assert!(pipeline.fence_waiter.is_some());
    assert!(fence.is_none());
}

fn xbgr8888(red: u32, green: u32, blue: u32) -> u32 {
    (0xff << 24) | (blue << 16) | (green << 8) | red
}

fn bgrx8888(red: u32, green: u32, blue: u32) -> u32 {
    (blue << 24) | (green << 16) | (red << 8) | 0xff
}
