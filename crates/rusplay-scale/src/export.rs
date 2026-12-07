#[cfg(windows)]
mod d3d12;
#[cfg(all(test, target_os = "linux"))]
mod tests;
#[cfg(target_os = "linux")]
mod vulkan;

#[cfg(target_os = "linux")]
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
#[cfg(windows)]
use std::os::windows::io::{AsHandle, BorrowedHandle, OwnedHandle};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::{ColorConverter, ScaleError, YuvFrame};

static NEXT_ALLOCATION: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum MemoryHandle {
    #[cfg(target_os = "linux")]
    DmaBuf,
    #[cfg(target_os = "linux")]
    OpaqueFd,
    #[cfg(windows)]
    SharedMemory,
}

#[derive(Debug)]
pub struct ExportedFrame {
    frame: YuvFrame,
    #[cfg(target_os = "linux")]
    fd: OwnedFd,
    #[cfg(windows)]
    shared: OwnedHandle,
    handle: MemoryHandle,
    allocation: u64,
    allocation_size: u64,
    dedicated: bool,
}

impl ExportedFrame {
    pub fn frame(&self) -> &YuvFrame {
        &self.frame
    }

    #[cfg(target_os = "linux")]
    pub fn fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }

    #[cfg(windows)]
    pub fn shared_handle(&self) -> BorrowedHandle<'_> {
        self.shared.as_handle()
    }

    pub fn handle(&self) -> MemoryHandle {
        self.handle
    }

    pub fn allocation(&self) -> u64 {
        self.allocation
    }

    pub fn allocation_size(&self) -> u64 {
        self.allocation_size
    }

    pub fn dedicated(&self) -> bool {
        self.dedicated
    }
}

#[cfg(target_os = "linux")]
pub fn can_export(device: &wgpu::Device, handle: MemoryHandle) -> bool {
    vulkan::Exporter::new(device, handle).is_ok_and(|exporter| exporter.exportable())
}

#[cfg(windows)]
pub fn can_export(device: &wgpu::Device, handle: MemoryHandle) -> bool {
    match handle {
        MemoryHandle::SharedMemory => d3d12::Exporter::new(device).is_ok(),
    }
}

impl ColorConverter {
    pub fn create_exported_frame(
        &self,
        device: &wgpu::Device,
        handle: MemoryHandle,
    ) -> Result<ExportedFrame, ScaleError> {
        #[cfg(target_os = "linux")]
        let buffer = vulkan::Exporter::new(device, handle)?.export(device, self.layout().size)?;
        #[cfg(windows)]
        let buffer = d3d12::Exporter::new(device)?.export(device, self.layout().size)?;

        Ok(ExportedFrame {
            frame: YuvFrame::from_parts(buffer.buffer, self.layout().clone()),
            #[cfg(target_os = "linux")]
            fd: buffer.fd,
            #[cfg(windows)]
            shared: buffer.shared,
            handle,
            allocation: NEXT_ALLOCATION.fetch_add(1, Ordering::Relaxed),
            allocation_size: buffer.allocation_size,
            dedicated: buffer.dedicated,
        })
    }
}
