// Copyright 2025 The ChromiumOS Authors
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

use std::{cell::RefCell, rc::Rc};

use v4l2r::ioctl;

use crate::{
    backend::v4l2::decoder::{
        stateless::{V4l2Picture, V4l2StatelessDecoderBackend},
        V4l2StreamInfo, ADDITIONAL_REFERENCE_FRAME_BUFFER,
    },
    codec::av1::parser::{FrameHeaderObu, StreamInfo, TileGroupObu, NUM_REF_FRAMES},
    decoder::{
        stateless::{
            av1::{Av1, StatelessAV1DecoderBackend},
            NewPictureError, NewPictureResult, NewStatelessDecoderError, StatelessBackendError,
            StatelessBackendResult, StatelessDecoder, StatelessDecoderBackendPicture,
        },
        BlockingMode,
    },
    device::v4l2::stateless::controls::av1::{
        Av1V4l2FilmGrainCtrl, Av1V4l2FrameCtrl, Av1V4l2SequenceCtrl, Av1V4l2TileGroupEntryCtrl,
        V4l2CtrlAv1FilmGrainParams, V4l2CtrlAv1FrameParams, V4l2CtrlAv1SequenceParams,
        V4l2CtrlAv1TileGroupEntryParams,
    },
    video_frame::VideoFrame,
    Fourcc, Rect, Resolution,
};

impl V4l2StreamInfo for &StreamInfo {
    fn min_num_frames(&self) -> usize {
        NUM_REF_FRAMES + ADDITIONAL_REFERENCE_FRAME_BUFFER
    }

    fn coded_size(&self) -> Resolution {
        Resolution::from((
            self.seq_header.max_frame_width_minus_1 as u32 + 1,
            self.seq_header.max_frame_height_minus_1 as u32 + 1,
        ))
    }

    fn visible_rect(&self) -> Rect {
        Rect::from(((0, 0), (self.render_width, self.render_height)))
    }
}

impl<V: VideoFrame> StatelessDecoderBackendPicture<Av1> for V4l2StatelessDecoderBackend<V> {
    type Picture = Rc<RefCell<V4l2Picture<V>>>;
}

impl<V: VideoFrame> StatelessAV1DecoderBackend for V4l2StatelessDecoderBackend<V> {
    fn change_stream_info(&mut self, stream_info: &StreamInfo) -> StatelessBackendResult<()> {
        self.new_sequence(stream_info, Fourcc::from(b"AV1F"))
    }

    fn new_picture(
        &mut self,
        _hdr: &FrameHeaderObu,
        _timestamp: u64,
        alloc_cb: &mut dyn FnMut() -> Option<V>,
    ) -> NewPictureResult<Self::Picture> {
        let timestamp = self.frame_counter;
        let frame = alloc_cb().ok_or(NewPictureError::OutOfOutputBuffers)?;

        let request_buffer = match self.device.alloc_request(timestamp, frame) {
            Ok(buffer) => buffer,
            _ => return Err(NewPictureError::OutOfOutputBuffers),
        };
        let picture = Rc::new(RefCell::new(V4l2Picture::new(request_buffer.clone())));

        request_buffer
            .as_ref()
            .borrow_mut()
            .set_picture_ref(Rc::<RefCell<V4l2Picture<V>>>::downgrade(&picture));

        self.frame_counter = self.frame_counter + 1;
        Ok(picture)
    }

    fn begin_picture(
        &mut self,
        picture: &mut Self::Picture,
        stream_info: &StreamInfo,
        hdr: &FrameHeaderObu,
        _reference_frames: &[Option<Self::Handle>; NUM_REF_FRAMES],
    ) -> StatelessBackendResult<()> {
        let mut picture = picture.borrow_mut();

        let request = picture.request();
        let request = request.as_ref().borrow_mut();

        if hdr.film_grain_params.apply_grain {
            let mut film_grain_params = V4l2CtrlAv1FilmGrainParams::new();

            film_grain_params.set_film_grain_params(&hdr);

            let mut film_grain_params_ctrl = Av1V4l2FilmGrainCtrl::from(&film_grain_params);
            let which = request.which();

            ioctl::s_ext_ctrls(&self.device, which, &mut film_grain_params_ctrl)
                .map_err(|e| StatelessBackendError::Other(anyhow::anyhow!(e)))?;
        }

        let mut frame_params = V4l2CtrlAv1FrameParams::new();

        frame_params
            .set_frame_params(&hdr)
            .set_global_motion_params(&hdr.global_motion_params)
            .set_loop_restoration_params(&hdr.loop_restoration_params)
            .set_cdef_params(&hdr.cdef_params)
            .set_loop_filter_params(&hdr.loop_filter_params)
            .set_segmentation_params(&hdr.segmentation_params)
            .set_quantization_params(&hdr.quantization_params)
            .set_tile_info_params(&hdr);

        let mut frame_params_ctrl = Av1V4l2FrameCtrl::from(&frame_params);
        let which = request.which();

        ioctl::s_ext_ctrls(&self.device, which, &mut frame_params_ctrl)
            .map_err(|e| StatelessBackendError::Other(anyhow::anyhow!(e)))?;

        let mut sequence_params = V4l2CtrlAv1SequenceParams::new();

        sequence_params.set_ctrl_sequence(&stream_info.seq_header);

        let mut sequence_params_ctrl = Av1V4l2SequenceCtrl::from(&sequence_params);
        let which = request.which();

        ioctl::s_ext_ctrls(&self.device, which, &mut sequence_params_ctrl)
            .map_err(|e| StatelessBackendError::Other(anyhow::anyhow!(e)))?;

        todo!()
    }

    fn decode_tile_group(
        &mut self,
        picture: &mut Self::Picture,
        tile_group: TileGroupObu,
    ) -> crate::decoder::stateless::StatelessBackendResult<()> {
        let mut tile_group_params = V4l2CtrlAv1TileGroupEntryParams::new();

        for tile in &tile_group.tiles {
            tile_group_params.set_tile_group_entry(&tile);
        }

        let mut picture = picture.borrow_mut();

        let request = picture.request();
        let request = request.as_ref().borrow_mut();

        let mut tile_group_params_ctrl = Av1V4l2TileGroupEntryCtrl::from(&tile_group_params);
        let which = request.which();

        ioctl::s_ext_ctrls(&self.device, which, &mut tile_group_params_ctrl)
            .map_err(|e| StatelessBackendError::Other(anyhow::anyhow!(e)))?;

        todo!()
    }

    fn submit_picture(&mut self, _picture: Self::Picture) -> StatelessBackendResult<Self::Handle> {
        todo!()
    }
}

impl<V: VideoFrame> StatelessDecoder<Av1, V4l2StatelessDecoderBackend<V>> {
    pub fn new_v4l2(blocking_mode: BlockingMode) -> Result<Self, NewStatelessDecoderError> {
        Self::new(V4l2StatelessDecoderBackend::new()?, blocking_mode)
    }
}
