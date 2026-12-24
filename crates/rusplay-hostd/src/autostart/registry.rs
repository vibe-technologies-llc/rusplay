use std::{io, ptr};

use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS, WIN32_ERROR},
    System::Registry::{
        HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
    },
};

use super::AutostartError;

#[derive(Clone, Copy, Debug)]
pub struct Value {
    pub key: &'static str,
    pub name: &'static str,
}

impl Value {
    pub fn write(self, data: &str) -> Result<(), AutostartError> {
        let key = wide(self.key);
        let name = wide(self.name);
        let data = wide(data);
        let bytes = u32::try_from(size_of_val(data.as_slice()))
            .map_err(|_| AutostartError::CommandTooLong { units: data.len() })?;

        let status = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                REG_SZ,
                data.as_ptr().cast(),
                bytes,
            )
        };

        check(status).map_err(AutostartError::RegistryWrite)
    }

    pub fn read(self) -> Result<Option<String>, AutostartError> {
        let key = wide(self.key);
        let name = wide(self.name);
        let mut bytes = 0;

        loop {
            let mut data = vec![0_u16; (bytes as usize).div_ceil(size_of::<u16>())];

            let buffer = if data.is_empty() {
                ptr::null_mut()
            } else {
                data.as_mut_ptr().cast()
            };

            let status = unsafe {
                RegGetValueW(
                    HKEY_CURRENT_USER,
                    key.as_ptr(),
                    name.as_ptr(),
                    RRF_RT_REG_SZ,
                    ptr::null_mut(),
                    buffer,
                    &raw mut bytes,
                )
            };

            match status {
                ERROR_FILE_NOT_FOUND => return Ok(None),
                ERROR_MORE_DATA => {}

                ERROR_SUCCESS if !data.is_empty() => {
                    let text = data.split(|unit| *unit == 0).next().unwrap_or_default();

                    return Ok(Some(String::from_utf16_lossy(text)));
                }

                other => check(other).map_err(AutostartError::RegistryRead)?,
            }
        }
    }

    pub fn delete(self) -> Result<(), AutostartError> {
        let key = wide(self.key);
        let name = wide(self.name);

        let status = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr()) };

        match status {
            ERROR_FILE_NOT_FOUND => Ok(()),
            other => check(other).map_err(AutostartError::RegistryDelete),
        }
    }
}

fn check(status: WIN32_ERROR) -> io::Result<()> {
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(status.cast_signed()))
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::System::Registry::RegDeleteKeyW;

    use super::*;

    const TEST_KEY: &str = r"Software\rusplay-hostd-test";

    #[test]
    fn a_value_is_written_replaced_read_and_deleted() {
        let value = Value {
            key: TEST_KEY,
            name: "autostart",
        };
        let first = r#""C:\Program Files\a.exe" --background"#;
        let second = r#""C:\b ü.exe" --background"#;

        value.delete().unwrap();

        let absent = value.read().unwrap();

        value.write(first).unwrap();
        value.write(first).unwrap();

        let written = value.read().unwrap();

        value.write(second).unwrap();

        let replaced = value.read().unwrap();

        value.delete().unwrap();
        value.delete().unwrap();

        let deleted = value.read().unwrap();

        let key = wide(TEST_KEY);
        let removed = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, key.as_ptr()) };

        assert_eq!(absent, None);
        assert_eq!(written.as_deref(), Some(first));
        assert_eq!(replaced.as_deref(), Some(second));
        assert_eq!(deleted, None);
        assert_eq!(removed, ERROR_SUCCESS);
    }
}
