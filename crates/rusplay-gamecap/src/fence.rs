use std::os::fd::{AsRawFd, BorrowedFd};

use rustix::ioctl::{Setter, ioctl, opcode};

use crate::GamecapError;

const DMA_BUF_BASE: u8 = b'b';
const DMA_BUF_IMPORT_SYNC_FILE: u8 = 3;
const DMA_BUF_SYNC_WRITE: u32 = 2;

#[repr(C)]
struct ImportSyncFile {
    flags: u32,
    fd: i32,
}

const IMPORT: rustix::ioctl::Opcode =
    opcode::write::<ImportSyncFile>(DMA_BUF_BASE, DMA_BUF_IMPORT_SYNC_FILE);

pub fn attach_write_fence(
    dmabuf: BorrowedFd<'_>,
    sync_file: BorrowedFd<'_>,
) -> Result<(), GamecapError> {
    let request = unsafe {
        Setter::<IMPORT, ImportSyncFile>::new(ImportSyncFile {
            flags: DMA_BUF_SYNC_WRITE,
            fd: sync_file.as_raw_fd(),
        })
    };

    unsafe { ioctl(dmabuf, request) }.map_err(|errno| GamecapError::FenceImport(errno.into()))
}
