//! A program file's version resource: its version number and product name.

use std::path::Path;

use windows::core::HSTRING;
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, VS_FIXEDFILEINFO,
};

/// The whole resource, read once. u32s keep it aligned for the structure and text read from it.
pub struct VersionInfo(Vec<u32>);

impl VersionInfo {
    /// None when the file has no version resource, or one over 1 MB.
    pub fn read(path: &Path) -> Option<VersionInfo> {
        let path = HSTRING::from(path.as_os_str());
        unsafe {
            let size = GetFileVersionInfoSizeW(&path, None);
            if size == 0 || size > 1024 * 1024 {
                return None;
            }
            let mut data = vec![0u32; (size as usize).div_ceil(4)];
            GetFileVersionInfoW(&path, None, size, data.as_mut_ptr() as *mut _).ok()?;
            Some(VersionInfo(data))
        }
    }

    /// `key`'s value and its length as Windows reports it.
    fn query<T>(&self, key: &str) -> Option<(*const T, u32)> {
        let mut value: *mut T = std::ptr::null_mut();
        let mut len = 0u32;
        let block = self.0.as_ptr() as *const std::ffi::c_void;
        let found = unsafe { VerQueryValueW(block, &HSTRING::from(key), &mut value as *mut _ as *mut _, &mut len) };
        (found.as_bool() && !value.is_null()).then_some((value as *const T, len))
    }

    /// The file version's major, minor and build parts.
    pub fn file_version(&self) -> Option<(u16, u16, u16)> {
        let (info, len) = self.query::<VS_FIXEDFILEINFO>("\\")?;
        if (len as usize) < std::mem::size_of::<VS_FIXEDFILEINFO>() {
            return None;
        }
        let i = unsafe { &*info };
        Some(((i.dwFileVersionMS >> 16) as u16, i.dwFileVersionMS as u16, (i.dwFileVersionLS >> 16) as u16))
    }

    /// The product name in each language the resource gives one in.
    pub fn product_names(&self) -> Vec<String> {
        // The translation table's length is in bytes; a text value's in characters, with the NUL.
        let Some((table, bytes)) = self.query::<u16>("\\VarFileInfo\\Translation") else { return Vec::new() };
        let table = unsafe { std::slice::from_raw_parts(table, bytes as usize / 2) };
        table
            .as_chunks::<2>()
            .0
            .iter()
            .filter_map(|[language, code_page]| {
                let key = format!("\\StringFileInfo\\{language:04x}{code_page:04x}\\ProductName");
                let (text, chars) = self.query::<u16>(&key)?;
                let text = unsafe { std::slice::from_raw_parts(text, chars as usize) };
                Some(String::from_utf16_lossy(text).trim_end_matches('\0').to_string())
            })
            .collect()
    }
}
