// Copyright 2022 The ChromiumOS Authors
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

//! This file contains a dummy backend whose only purpose is to let the decoder
//! run so we can test it in isolation.

use std::{cell::RefCell, rc::Rc};

use crate::{
    backend::dummy::decoder::{Backend, Handle},
    codec::vp9::parser::{Header, MAX_SEGMENTS, NUM_REF_FRAMES},
    decoder::{
        stateless::{
            vp9::{Segmentation, StatelessVp9DecoderBackend, Vp9},
            NewPictureResult, NewStatelessDecoderError, StatelessBackendResult, StatelessDecoder,
        },
        BlockingMode,
    },
};

impl StatelessVp9DecoderBackend for Backend {
    fn new_sequence(&mut self, _: &Header) -> StatelessBackendResult<()> {
        Ok(())
    }

    fn new_picture(&mut self, _: u64) -> NewPictureResult<Self::Picture> {
        Ok(())
    }

    fn submit_picture(
        &mut self,
        _: Self::Picture,
        _: &Header,
        _: &[Option<Self::Handle>; NUM_REF_FRAMES],
        _: &[u8],
        _: &[Segmentation; MAX_SEGMENTS],
    ) -> StatelessBackendResult<Self::Handle> {
        Ok(Handle { handle: Rc::new(RefCell::new(Default::default())) })
    }
}

impl StatelessDecoder<Vp9, Backend> {
    // Creates a new instance of the decoder using the dummy backend.
    pub fn new_dummy(blocking_mode: BlockingMode) -> Result<Self, NewStatelessDecoderError> {
        Self::new(Backend::new(), blocking_mode)
    }
}
