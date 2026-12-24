use std::mem;

use windows::Win32::{
    Graphics::Gdi::{BITMAP, DeleteObject, GetBitmapBits, GetObjectW, HBITMAP},
    UI::WindowsAndMessaging::{
        CURSOR_SHOWING, CURSORINFO, GetCursorInfo, GetIconInfo, HCURSOR, HICON, ICONINFO,
    },
};

use crate::{
    CursorBitmap, CursorObservation, CursorShape,
    window::{CursorBits, DesktopArea, cursor_bitmap},
};

#[derive(Debug, Default)]
pub(super) struct Pointer {
    read: Option<HCURSOR>,
}

impl Pointer {
    pub fn observe(&mut self, client: DesktopArea) -> Option<CursorObservation> {
        let mut info = CURSORINFO {
            cbSize: u32::try_from(mem::size_of::<CURSORINFO>()).unwrap_or_default(),
            ..CURSORINFO::default()
        };

        unsafe { GetCursorInfo(&raw mut info) }.ok()?;

        let (x, y) = client.relative((info.ptScreenPos.x, info.ptScreenPos.y));
        let is_shown = info.flags.0 & CURSOR_SHOWING.0 != 0 && !info.hCursor.is_invalid();
        let shape = if is_shown {
            self.shape(info.hCursor)
        } else {
            CursorShape::Absent
        };

        Some(CursorObservation { x, y, shape })
    }

    fn shape(&mut self, cursor: HCURSOR) -> CursorShape {
        if self.read == Some(cursor) {
            return CursorShape::Unchanged;
        }

        match read_cursor(cursor) {
            Some(bitmap) => {
                self.read = Some(cursor);
                CursorShape::Bitmap(bitmap)
            }

            None => CursorShape::Unchanged,
        }
    }
}

struct Bitmap(HBITMAP);

impl Bitmap {
    fn bits(&self) -> Option<CursorBits> {
        let mut described = BITMAP::default();

        let written = unsafe {
            GetObjectW(
                self.0.into(),
                i32::try_from(mem::size_of::<BITMAP>()).ok()?,
                Some((&raw mut described).cast()),
            )
        };

        if written == 0 {
            return None;
        }

        let pitch = usize::try_from(described.bmWidthBytes).ok()?;
        let rows = usize::try_from(described.bmHeight).ok()?;

        let mut data = vec![0_u8; pitch.checked_mul(rows)?];

        let read = unsafe {
            GetBitmapBits(
                self.0,
                i32::try_from(data.len()).ok()?,
                data.as_mut_ptr().cast(),
            )
        };

        (usize::try_from(read).ok()? == data.len()).then_some(CursorBits {
            width: u32::try_from(described.bmWidth).ok()?,
            height: u32::try_from(described.bmHeight).ok()?,
            pitch,
            depth: described.bmBitsPixel,
            data,
        })
    }
}

impl Drop for Bitmap {
    fn drop(&mut self) {
        let _ = unsafe { DeleteObject(self.0.into()) };
    }
}

fn read_cursor(cursor: HCURSOR) -> Option<CursorBitmap> {
    let mut info = ICONINFO::default();

    unsafe { GetIconInfo(HICON(cursor.0), &raw mut info) }.ok()?;

    let mask = Bitmap(info.hbmMask);
    let color = Bitmap(info.hbmColor);

    let color = if color.0.is_invalid() {
        None
    } else {
        Some(color.bits()?)
    };

    cursor_bitmap(
        &mask.bits()?,
        color,
        (
            i32::try_from(info.xHotspot).ok()?,
            i32::try_from(info.yHotspot).ok()?,
        ),
    )
}

#[cfg(test)]
mod tests {
    use windows::Win32::UI::WindowsAndMessaging::{IDC_ARROW, LoadCursorW};

    use super::*;

    #[test]
    fn the_arrow_cursor_is_read_with_its_hotspot() {
        let arrow = unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap();
        let mut pointer = Pointer::default();

        let first = pointer.shape(arrow);
        let second = pointer.shape(arrow);
        let CursorShape::Bitmap(bitmap) = first else {
            panic!("expected a bitmap, got {first:?}");
        };

        assert!(bitmap.width > 0);
        assert!(!bitmap.is_transparent());
        assert_eq!(
            bitmap.rgba.len(),
            (bitmap.width * bitmap.height * 4) as usize
        );
        assert_eq!(second, CursorShape::Unchanged);
    }
}
