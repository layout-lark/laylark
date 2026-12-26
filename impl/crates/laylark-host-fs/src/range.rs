//! Bound the read buffer independently of the reader's size hint.

use std::io::{self, Read};

pub(super) fn read(reader: &mut impl Read, available: u64, len: u64) -> io::Result<Vec<u8>> {
    // A caller may request one byte beyond the measured end to detect growth.
    // In particular, a zero-length snapshot must still probe the underlying file.
    let count = len.min(available.saturating_add(1));
    let limit = usize::try_from(count).map_err(|_| io::ErrorKind::OutOfMemory)?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(limit).map_err(|_| io::ErrorKind::OutOfMemory)?;
    let mut chunk = [0; 16 * 1024];
    while bytes.len() < limit {
        let n = chunk.len().min(limit - bytes.len());
        match reader.read(&mut chunk[..n]) {
            Ok(0) => break,
            Ok(got) => bytes.extend_from_slice(&chunk[..got]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_reads_and_growth_respect_the_requested_end() {
        let mut input = (&b"ab"[..]).chain(&b"cdef"[..]);
        assert_eq!(read(&mut input, 3, 4).unwrap(), b"abcd");
        assert_eq!(read(&mut input, 2, 1).unwrap(), b"e");
        assert_eq!(read(&mut input, 0, 1).unwrap(), b"f");
        assert_eq!(read(&mut &b"ab"[..], 4, 5).unwrap(), b"ab");
    }

    #[test]
    fn power_of_two_does_not_double_at_eof() {
        let data = vec![42; 65_536];
        let result = read(&mut data.as_slice(), 65_536, 65_537).unwrap();
        assert_eq!(result, data);
        assert!(result.capacity() < 2 * data.len());
    }

    #[test]
    fn impossible_buffer_is_an_io_failure() {
        let err = read(&mut io::empty(), u64::MAX, u64::MAX).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::OutOfMemory);
    }
}
