//! Simple self-extracting gzipped bundle appended to the installer PE stub.
//!
//! Layout at end of the setup executable:
//!   [PE stub bytes (stub_len)]
//!   [gzip stream of entries (payload_len)]
//!   [magic: b"MMUXPKG1" (8 bytes)]
//!   [payload_len: u64 LE]
//!   [crc32: u32 LE]
//!
//! Each entry inside the gzip stream:
//!   [name_len: u16 LE]  (0 terminates the stream)
//!   [name: UTF-8 bytes]
//!   [data_len: u64 LE]
//!   [data: bytes]

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

use flate2::read::GzDecoder;
use flate2::Crc;

pub const MAGIC: &[u8; 8] = b"MMUXPKG1";
pub const TRAILER_LEN: u64 = 8 + 8 + 4;

pub struct BundleInfo {
    pub stub_len: u64,
    pub payload_len: u64,
    pub crc32: u32,
}

/// Inspects `exe_path` and locates the appended bundle trailer.
pub fn locate_bundle(exe_path: &Path) -> io::Result<BundleInfo> {
    let mut f = File::open(exe_path)?;
    let total = f.metadata()?.len();
    if total < TRAILER_LEN {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "installer package is truncated"));
    }
    f.seek(SeekFrom::End(-(TRAILER_LEN as i64)))?;
    let mut trailer = [0u8; TRAILER_LEN as usize];
    f.read_exact(&mut trailer)?;
    if &trailer[0..8] != MAGIC {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "no embedded installation package found"));
    }
    let payload_len = u64::from_le_bytes(trailer[8..16].try_into().unwrap());
    let crc32 = u32::from_le_bytes(trailer[16..20].try_into().unwrap());
    let stub_len = total
        .checked_sub(TRAILER_LEN)
        .and_then(|n| n.checked_sub(payload_len))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "corrupt bundle length"))?;
    Ok(BundleInfo { stub_len, payload_len, crc32 })
}

/// Verifies CRC32 of the compressed payload and extracts every entry into `dest_dir`.
/// Returns the total uncompressed size in bytes.
pub fn extract_bundle(exe_path: &Path, info: &BundleInfo, dest_dir: &Path) -> io::Result<u64> {
    let mut f = File::open(exe_path)?;
    f.seek(SeekFrom::Start(info.stub_len))?;

    // Verify compressed stream integrity first.
    let mut crc = Crc::new();
    let mut limited = (&mut f).take(info.payload_len);
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = limited.read(&mut buf)?;
        if n == 0 {
            break;
        }
        crc.update(&buf[..n]);
    }
    if crc.sum() != info.crc32 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "installer payload checksum mismatch (download may be corrupted)"));
    }

    // Extract entries.
    f.seek(SeekFrom::Start(info.stub_len))?;
    let mut dec = GzDecoder::new(f.take(info.payload_len));
    fs::create_dir_all(dest_dir)?;
    let mut total_written = 0u64;

    loop {
        let mut len_buf = [0u8; 2];
        dec.read_exact(&mut len_buf)?;
        let name_len = u16::from_le_bytes(len_buf) as usize;
        if name_len == 0 {
            break;
        }
        let mut name_bytes = vec![0u8; name_len];
        dec.read_exact(&mut name_bytes)?;
        let name =
            String::from_utf8(name_bytes).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid UTF-8 file name in package"))?;
        if name.contains("..") || name.contains('/') || name.contains('\\') {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("unsafe file name in package: {name}")));
        }

        let mut size_buf = [0u8; 8];
        dec.read_exact(&mut size_buf)?;
        let data_len = u64::from_le_bytes(size_buf);

        let target = dest_dir.join(&name);
        let tmp = dest_dir.join(format!("{name}.tmp"));
        {
            let mut out = File::create(&tmp)?;
            let copied = io::copy(&mut (&mut dec).take(data_len), &mut out)?;
            if copied != data_len {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, format!("truncated entry {name}")));
            }
            out.flush()?;
        }
        replace_with_retry(&tmp, &target)?;
        total_written += data_len;
    }

    Ok(total_written)
}

/// Copies only the PE stub bytes (`0..stub_len`) to `dest`, creating a tiny uninstaller executable.
pub fn write_stub(exe_path: &Path, stub_len: u64, dest: &Path) -> io::Result<()> {
    let mut src = File::open(exe_path)?;
    let tmp = dest.with_extension("exe.tmp");
    {
        let mut out = File::create(&tmp)?;
        let copied = io::copy(&mut (&mut src).take(stub_len), &mut out)?;
        if copied != stub_len {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "short read copying uninstaller stub"));
        }
        out.flush()?;
    }
    replace_with_retry(&tmp, dest)
}

fn replace_with_retry(tmp: &Path, target: &Path) -> io::Result<()> {
    for attempt in 0..20 {
        let _ = fs::remove_file(target);
        match fs::rename(tmp, target) {
            Ok(()) => return Ok(()),
            Err(_) if attempt < 19 => std::thread::sleep(std::time::Duration::from_millis(250)),
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;

    #[test]
    fn round_trip_pack_and_extract() {
        let dir = std::env::temp_dir().join(format!("meshmux-pkg-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let stub = b"MZfake-pe-stub-bytes";
        let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
        for (name, data) in [("hello.txt", &b"world"[..]), ("bin.dat", &[1u8, 2, 3, 4])] {
            gz.write_all(&(name.len() as u16).to_le_bytes()).unwrap();
            gz.write_all(name.as_bytes()).unwrap();
            gz.write_all(&(data.len() as u64).to_le_bytes()).unwrap();
            gz.write_all(data).unwrap();
        }
        gz.write_all(&0u16.to_le_bytes()).unwrap();
        let payload = gz.finish().unwrap();

        let mut crc = Crc::new();
        crc.update(&payload);

        let fake_exe = dir.join("setup.exe");
        let mut out = File::create(&fake_exe).unwrap();
        out.write_all(stub).unwrap();
        out.write_all(&payload).unwrap();
        out.write_all(MAGIC).unwrap();
        out.write_all(&(payload.len() as u64).to_le_bytes()).unwrap();
        out.write_all(&crc.sum().to_le_bytes()).unwrap();
        drop(out);

        let info = locate_bundle(&fake_exe).unwrap();
        assert_eq!(info.stub_len, stub.len() as u64);
        assert_eq!(info.payload_len, payload.len() as u64);

        let extract_dir = dir.join("out");
        let total = extract_bundle(&fake_exe, &info, &extract_dir).unwrap();
        assert_eq!(total, 9);
        assert_eq!(fs::read_to_string(extract_dir.join("hello.txt")).unwrap(), "world");
        assert_eq!(fs::read(extract_dir.join("bin.dat")).unwrap(), vec![1, 2, 3, 4]);

        let uninst = dir.join("uninstall.exe");
        write_stub(&fake_exe, info.stub_len, &uninst).unwrap();
        assert_eq!(fs::read(&uninst).unwrap(), stub);

        let _ = fs::remove_dir_all(&dir);
    }
}
