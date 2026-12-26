//! No fallback. The only foreign call in the native service.
use std::io;
#[cfg(windows)]
#[allow(unsafe_code)]
pub fn secret() -> io::Result<[u8; 32]> {
    #[link(name = "bcrypt")]
    unsafe extern "system" {
        fn BCryptGenRandom(
            handle: *mut core::ffi::c_void,
            data: *mut u8,
            len: u32,
            flags: u32,
        ) -> i32;
    }
    let mut bytes = [0; 32];
    // SAFETY: SYSTEM_PREFERRED_RNG takes a null handle. The entire 32-byte
    // buffer stays exclusively writable for this synchronous call.
    let status = unsafe { BCryptGenRandom(std::ptr::null_mut(), bytes.as_mut_ptr(), 32, 2) };
    if status < 0 {
        return Err(io::Error::other("BCryptGenRandom failed"));
    }
    Ok(bytes)
}
#[cfg(unix)]
pub fn secret() -> io::Result<[u8; 32]> {
    use io::Read;
    let mut bytes = [0; 32];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes)
}
#[cfg(not(any(windows, unix)))]
pub fn secret() -> io::Result<[u8; 32]> {
    Err(io::ErrorKind::Unsupported.into())
}
