//! Windows handle identity. Stable Rust does not yet expose windows_by_handle.
use std::{ffi::c_void, fs::File, io, mem::offset_of, os::windows::io::AsRawHandle};

#[derive(PartialEq, Eq)]
pub(super) enum Identity {
    Id128(u64, [u8; 16]),
    Id64(u32, u64),
}

// winbase.h FILE_ID_INFO and fileapi.h BY_HANDLE_FILE_INFORMATION.
// FILETIME is two DWORDs (low, high), with DWORD alignment.
#[repr(C)]
#[derive(Default)]
struct FileIdInfo {
    volume: u64,
    id: [u8; 16],
}

#[repr(C)]
#[derive(Default)]
struct ByHandleFileInformation {
    attributes: u32,
    creation: [u32; 2],
    access: [u32; 2],
    write: [u32; 2],
    volume: u32,
    size_high: u32,
    size_low: u32,
    links: u32,
    index_high: u32,
    index_low: u32,
}

const FILE_ID_INFO: i32 = 18;
const ID_SIZE: u32 = 24;
const _: () = {
    assert!(size_of::<FileIdInfo>() == ID_SIZE as usize);
    assert!(offset_of!(FileIdInfo, id) == 8);
    assert!(size_of::<ByHandleFileInformation>() == 52);
    assert!(offset_of!(ByHandleFileInformation, volume) == 28);
    assert!(offset_of!(ByHandleFileInformation, index_high) == 44);
    assert!(offset_of!(ByHandleFileInformation, index_low) == 48);
};

#[allow(unsafe_code)]
pub(super) fn query(file: &File) -> io::Result<Identity> {
    // SAFETY: The declarations use the Windows system ABI. HANDLE and
    // LPVOID are pointers, BOOL and FILE_INFO_BY_HANDLE_CLASS are 32-bit
    // integers, and the byte count is a DWORD. Neither API retains pointers.
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandleEx(
            file: *mut c_void,
            class: i32,
            info: *mut c_void,
            size: u32,
        ) -> i32;
        fn GetFileInformationByHandle(file: *mut c_void, info: *mut ByHandleFileInformation)
        -> i32;
    }

    let handle = file.as_raw_handle();
    let mut info = FileIdInfo::default();
    // SAFETY: The borrowed File keeps handle live. The zeroed, exclusive
    // output matches FileIdInfo and spans exactly ID_SIZE bytes (24).
    let ok = unsafe {
        GetFileInformationByHandleEx(handle, FILE_ID_INFO, (&raw mut info).cast(), ID_SIZE)
    };
    if ok != 0 {
        return Ok(Identity::Id128(info.volume, info.id));
    }
    let err = io::Error::last_os_error();
    // ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED, ERROR_INVALID_PARAMETER.
    if !matches!(err.raw_os_error(), Some(1 | 50 | 87)) {
        return Err(err);
    }

    let mut legacy = ByHandleFileInformation::default();
    // SAFETY: Same live handle, with exclusive access to a zeroed 52-byte
    // BY_HANDLE_FILE_INFORMATION for the duration of this synchronous call.
    if unsafe { GetFileInformationByHandle(handle, &mut legacy) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let index = (u64::from(legacy.index_high) << 32) | u64::from(legacy.index_low);
    Ok(Identity::Id64(legacy.volume, index))
}
