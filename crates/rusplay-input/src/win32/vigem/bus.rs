use std::{ffi::c_void, io, mem, ptr, rc::Rc};

use windows_sys::Win32::{
    Devices::DeviceAndDriverInstallation::{
        DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, HDEVINFO, SP_DEVICE_INTERFACE_DATA,
        SP_DEVICE_INTERFACE_DETAIL_DATA_W, SetupDiDestroyDeviceInfoList,
        SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
    },
    Foundation::{
        CloseHandle, ERROR_IO_INCOMPLETE, ERROR_IO_PENDING, ERROR_NO_MORE_ITEMS, GENERIC_READ,
        GENERIC_WRITE, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
    },
    Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_NO_BUFFERING, FILE_FLAG_OVERLAPPED,
        FILE_FLAG_WRITE_THROUGH, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    },
    System::{
        IO::{CancelIoEx, DeviceIoControl, GetOverlappedResult, OVERLAPPED},
        Threading::CreateEventW,
    },
};

use crate::{
    InputError,
    win32::vigem::protocol::{
        BUS_INTERFACE, COMMON_VERSION, CheckVersion, IOCTL_CHECK_VERSION, Notification, wire_size,
    },
};

const DETAIL_WORDS: usize = 512;
const INVALID_DEVICE_LIST: HDEVINFO = -1;

pub(super) struct Bus {
    handle: HANDLE,
    event: HANDLE,
}

impl Bus {
    pub fn open() -> Result<Self, InputError> {
        let paths = interface_paths()?;
        let mut last = InputError::ViGEmBusMissing;

        for path in paths {
            match Self::open_path(&path) {
                Ok(bus) => return Ok(bus),
                Err(error) => last = error,
            }
        }

        Err(last)
    }

    fn open_path(path: &[u16]) -> Result<Self, InputError> {
        let handle = unsafe {
            CreateFileW(
                path.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL
                    | FILE_FLAG_NO_BUFFERING
                    | FILE_FLAG_WRITE_THROUGH
                    | FILE_FLAG_OVERLAPPED,
                ptr::null_mut(),
            )
        };

        if handle == INVALID_HANDLE_VALUE {
            return Err(InputError::ViGEmBusOpen(io::Error::last_os_error()));
        }

        let event = new_event().map_err(InputError::ViGEmBusOpen);
        let bus = match event {
            Ok(event) => Self { handle, event },

            Err(error) => {
                unsafe { CloseHandle(handle) };
                return Err(error);
            }
        };

        let version = CheckVersion {
            size: wire_size::<CheckVersion>(),
            version: COMMON_VERSION,
        };

        bus.call(IOCTL_CHECK_VERSION, &version)
            .map_err(|source| InputError::ViGEmBusVersion {
                version: COMMON_VERSION,
                source,
            })?;

        Ok(bus)
    }

    pub fn call<T>(&self, code: u32, input: &T) -> io::Result<()> {
        let mut overlapped = OVERLAPPED {
            hEvent: self.event,
            ..OVERLAPPED::default()
        };
        let mut transferred = 0;

        let started = unsafe {
            DeviceIoControl(
                self.handle,
                code,
                ptr::from_ref(input).cast::<c_void>(),
                wire_size::<T>(),
                ptr::null_mut(),
                0,
                &raw mut transferred,
                &raw mut overlapped,
            )
        };

        if started == 0 && unsafe { GetLastError() } != ERROR_IO_PENDING {
            return Err(io::Error::last_os_error());
        }

        let finished = unsafe {
            GetOverlappedResult(self.handle, &raw const overlapped, &raw mut transferred, 1)
        };

        if finished == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.handle);
            CloseHandle(self.event);
        }
    }
}

struct InFlight<T> {
    overlapped: OVERLAPPED,
    buffer: T,
}

pub(super) struct NotificationRequest<T: Notification> {
    bus: Rc<Bus>,
    serial: u32,
    event: HANDLE,
    in_flight: Option<Box<InFlight<T>>>,
}

impl<T: Notification> NotificationRequest<T> {
    pub fn start(bus: Rc<Bus>, serial: u32) -> io::Result<Self> {
        let event = new_event()?;
        let mut request = Self {
            bus,
            serial,
            event,
            in_flight: None,
        };

        request.issue()?;
        Ok(request)
    }

    pub fn poll(&mut self) -> io::Result<Option<T>> {
        let Some(in_flight) = self.in_flight.as_mut() else {
            return Ok(None);
        };
        let mut transferred = 0;

        let finished = unsafe {
            GetOverlappedResult(
                self.bus.handle,
                &raw const in_flight.overlapped,
                &raw mut transferred,
                0,
            )
        };

        if finished == 0 {
            let error = io::Error::last_os_error();

            if error.raw_os_error() == Some(os_code(ERROR_IO_INCOMPLETE)) {
                return Ok(None);
            }

            self.in_flight = None;
            return Err(error);
        }

        let answer = in_flight.buffer;

        self.issue()?;
        Ok(Some(answer))
    }

    fn issue(&mut self) -> io::Result<()> {
        let mut in_flight = self.in_flight.take().unwrap_or_else(|| {
            Box::new(InFlight {
                overlapped: OVERLAPPED::default(),
                buffer: T::default(),
            })
        });

        in_flight.overlapped = OVERLAPPED {
            hEvent: self.event,
            ..OVERLAPPED::default()
        };
        in_flight.buffer = T::for_serial(self.serial);

        let buffer = ptr::from_mut(&mut in_flight.buffer).cast::<c_void>();
        let started = unsafe {
            DeviceIoControl(
                self.bus.handle,
                T::IOCTL,
                buffer,
                wire_size::<T>(),
                buffer,
                wire_size::<T>(),
                ptr::null_mut(),
                &raw mut in_flight.overlapped,
            )
        };

        if started == 0 && unsafe { GetLastError() } != ERROR_IO_PENDING {
            return Err(io::Error::last_os_error());
        }

        self.in_flight = Some(in_flight);
        Ok(())
    }
}

impl<T: Notification> Drop for NotificationRequest<T> {
    fn drop(&mut self) {
        if let Some(in_flight) = self.in_flight.take() {
            let mut transferred = 0;

            unsafe {
                CancelIoEx(self.bus.handle, &raw const in_flight.overlapped);
                GetOverlappedResult(
                    self.bus.handle,
                    &raw const in_flight.overlapped,
                    &raw mut transferred,
                    1,
                );
            }
        }

        unsafe { CloseHandle(self.event) };
    }
}

fn new_event() -> io::Result<HANDLE> {
    let event = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };

    if event.is_null() {
        Err(io::Error::last_os_error())
    } else {
        Ok(event)
    }
}

struct DeviceList(HDEVINFO);

impl Drop for DeviceList {
    fn drop(&mut self) {
        unsafe { SetupDiDestroyDeviceInfoList(self.0) };
    }
}

fn interface_paths() -> Result<Vec<Vec<u16>>, InputError> {
    let list = unsafe {
        SetupDiGetClassDevsW(
            &BUS_INTERFACE,
            ptr::null(),
            ptr::null_mut(),
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        )
    };

    if list == INVALID_DEVICE_LIST {
        return Err(InputError::ViGEmBusEnumerate(io::Error::last_os_error()));
    }

    let list = DeviceList(list);
    let mut paths = Vec::new();

    for index in 0.. {
        let mut interface = SP_DEVICE_INTERFACE_DATA {
            cbSize: wire_size::<SP_DEVICE_INTERFACE_DATA>(),
            ..SP_DEVICE_INTERFACE_DATA::default()
        };

        let found = unsafe {
            SetupDiEnumDeviceInterfaces(
                list.0,
                ptr::null(),
                &BUS_INTERFACE,
                index,
                &raw mut interface,
            )
        };

        if found == 0 {
            let error = io::Error::last_os_error();

            if error.raw_os_error() == Some(os_code(ERROR_NO_MORE_ITEMS)) {
                break;
            }

            return Err(InputError::ViGEmBusEnumerate(error));
        }

        if let Some(path) = interface_path(&list, &interface) {
            paths.push(path);
        }
    }

    Ok(paths)
}

fn interface_path(list: &DeviceList, interface: &SP_DEVICE_INTERFACE_DATA) -> Option<Vec<u16>> {
    let mut words = vec![0u32; DETAIL_WORDS];

    let detail = words
        .as_mut_ptr()
        .cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
    let capacity = u32::try_from(words.len() * mem::size_of::<u32>()).ok()?;

    unsafe {
        (*detail).cbSize = wire_size::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
    }

    let found = unsafe {
        SetupDiGetDeviceInterfaceDetailW(
            list.0,
            ptr::from_ref(interface),
            detail,
            capacity,
            ptr::null_mut(),
            ptr::null_mut(),
        )
    };

    if found == 0 {
        return None;
    }

    let path_offset = mem::offset_of!(SP_DEVICE_INTERFACE_DETAIL_DATA_W, DevicePath);
    let bytes = words
        .iter()
        .flat_map(|word| word.to_ne_bytes())
        .skip(path_offset);
    let units = bytes.collect::<Vec<u8>>();

    let mut path = units
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_ne_bytes(*pair))
        .take_while(|unit| *unit != 0)
        .collect::<Vec<u16>>();

    path.push(0);
    Some(path)
}

pub(super) fn os_code(code: u32) -> i32 {
    i32::from_ne_bytes(code.to_ne_bytes())
}
