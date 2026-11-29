// SPDX-License-Identifier: GPL-3.0-or-later

//! Windows optical drives: `\\.\D:`, through the CD-ROM class driver's own
//! ioctls.
//!
//! Only calls an ordinary user may make are used, so a CD drive needs none
//! of the elevation a host disk does (`src/blockdev/windows.rs`): the class
//! driver opens CD-ROM devices to interactive users by default, and
//! `IOCTL_CDROM_READ_TOC_EX` and `IOCTL_CDROM_RAW_READ` need only read
//! access, where SCSI pass-through would need an administrator.
//!
//! `IOCTL_CDROM_READ_TOC_EX` in the formatted-TOC format with LBA addresses
//! gives the tracks; the same call in the full-TOC format gives each
//! session's disc type, which says whether a data track is CD-ROM XA.
//! Cooked data is a plain read of the device at a 2048-byte offset, CD-DA
//! is `IOCTL_CDROM_RAW_READ` in its `CDDA` mode, and Mode 2 sectors come
//! from its `RawWithSubCode` mode (the whole sector, any type, then the
//! subchannel). A drive without that falls back to `XAForm2`, which reads
//! only Form 2 sectors, so a Form 1 sector it refuses is read as user data
//! and rebuilt ([`super::read_mode2_by_form`]). Nothing locks the tray, so
//! the media-change count `IOCTL_STORAGE_CHECK_VERIFY2` reports is how a
//! disc swapped by hand is noticed.

use anyhow::{bail, Context, Result};
use std::ffi::c_void;
use std::os::windows::fs::FileExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::path::Path;

use super::{Area, CdDevice, HostDrive, Toc};

type Handle = *mut c_void;

const INVALID_HANDLE_VALUE: Handle = usize::MAX as Handle;
const GENERIC_READ: u32 = 0x8000_0000;
const FILE_SHARE_READ: u32 = 0x0000_0001;
const FILE_SHARE_WRITE: u32 = 0x0000_0002;
const OPEN_EXISTING: u32 = 3;
/// `GetDriveTypeW`'s answer for a CD-ROM (or DVD, or Blu-ray) drive.
const DRIVE_CDROM: u32 = 5;
const ERROR_NOT_READY: i32 = 21;
const ERROR_MEDIA_CHANGED: i32 = 1110;

/// `CTL_CODE(IOCTL_CDROM_BASE, 0x0015, METHOD_BUFFERED, FILE_READ_ACCESS)`.
const IOCTL_CDROM_READ_TOC_EX: u32 = 0x0002_4054;
/// `CTL_CODE(IOCTL_CDROM_BASE, 0x000F, METHOD_OUT_DIRECT, FILE_READ_ACCESS)`.
const IOCTL_CDROM_RAW_READ: u32 = 0x0002_403E;
/// `CTL_CODE(IOCTL_STORAGE_BASE, 0x0200, METHOD_BUFFERED, FILE_ANY_ACCESS)`:
/// TEST UNIT READY, which needs no read access and spins nothing up.
const IOCTL_STORAGE_CHECK_VERIFY2: u32 = 0x002D_0800;
const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;

/// `CDROM_READ_TOC_EX_FORMAT_TOC` and `_FULL_TOC`.
const TOC_FORMAT_TOC: u8 = 0;
const TOC_FORMAT_FULL: u8 = 2;
/// The `Msf` bit of `CDROM_READ_TOC_EX`'s first byte, which the full TOC
/// requires set (its addresses are always MSF).
const TOC_MSF: u8 = 0x80;

/// `TRACK_MODE_TYPE` values.
const XA_FORM2: i32 = 1;
const CDDA: i32 = 2;
const RAW_WITH_SUBCODE: i32 = 5;
/// Bytes a `RawWithSubCode` sector takes: the whole sector, then its 96
/// bytes of subchannel.
const RAW_SUBCODE_SECTOR: usize = crate::cdrom::RAW_SECTOR_BYTES + 96;
/// Sync and header bytes before a Mode 2 sector's subheader.
const MODE2_HEADER: usize = 16;

/// `RAW_READ_INFO`. Passed to the driver as bytes, so no field is read
/// here.
#[repr(C)]
#[allow(dead_code)]
struct RawReadInfo {
    /// The first sector's byte offset, counted in 2048-byte sectors.
    disk_offset: i64,
    sector_count: u32,
    track_mode: i32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateFileW(
        name: *const u16,
        access: u32,
        share: u32,
        security: *mut c_void,
        disposition: u32,
        flags: u32,
        template: Handle,
    ) -> Handle;
    fn DeviceIoControl(
        device: Handle,
        code: u32,
        input: *const c_void,
        input_size: u32,
        output: *mut c_void,
        output_size: u32,
        returned: *mut u32,
        overlapped: *mut c_void,
    ) -> i32;
    fn GetDriveTypeW(root: *const u16) -> u32;
    fn GetLogicalDrives() -> u32;
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// `DeviceIoControl`, answering how many bytes came back.
fn device_io(
    handle: RawHandle,
    code: u32,
    input: &[u8],
    output: &mut [u8],
) -> std::io::Result<usize> {
    let mut returned = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            handle as Handle,
            code,
            if input.is_empty() {
                std::ptr::null()
            } else {
                input.as_ptr().cast()
            },
            input.len() as u32,
            if output.is_empty() {
                std::ptr::null_mut()
            } else {
                output.as_mut_ptr().cast()
            },
            output.len() as u32,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(returned as usize)
    }
}

/// Open `\\.\X:` with `access` (0 asks only for the device's attributes).
fn open_device(letter: char, access: u32) -> std::io::Result<OwnedHandle> {
    let path = wide(&format!(r"\\.\{letter}:"));
    let handle = unsafe {
        CreateFileW(
            path.as_ptr(),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null_mut(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(std::io::Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(handle as RawHandle) })
}

fn is_cd_drive(letter: char) -> bool {
    let root = wide(&format!(r"{letter}:\"));
    unsafe { GetDriveTypeW(root.as_ptr()) == DRIVE_CDROM }
}

/// Whether a disc is in the drive and ready.
fn disc_ready(handle: RawHandle) -> std::io::Result<()> {
    device_io(handle, IOCTL_STORAGE_CHECK_VERIFY2, &[], &mut []).map(drop)
}

/// The drive's media-change count, which `IOCTL_STORAGE_CHECK_VERIFY2`
/// returns when given room for it (`None` from a driver that does not).
fn change_count(handle: RawHandle) -> std::io::Result<Option<u32>> {
    let mut count = [0u8; 4];
    let returned = device_io(handle, IOCTL_STORAGE_CHECK_VERIFY2, &[], &mut count)?;
    Ok((returned == count.len()).then(|| u32::from_le_bytes(count)))
}

pub(super) fn recognize(path: &Path) -> Option<String> {
    let letter = super::drive_letter(path.to_str()?)?;
    is_cd_drive(letter).then(|| format!("{letter}:"))
}

struct Drive {
    name: String,
    file: std::fs::File,
    /// The media-change count when the drive was opened.
    changes: Option<u32>,
}

pub(super) fn open(name: &str) -> Result<Box<dyn CdDevice>> {
    let letter = super::drive_letter(name).with_context(|| format!("{name} is not a drive"))?;
    if !is_cd_drive(letter) {
        bail!("{name} is not a CD or DVD drive");
    }
    let handle = open_device(letter, GENERIC_READ).with_context(|| format!("opening {name}"))?;
    // A disc that has just gone in reports "not ready" while it spins up.
    for attempt in 0.. {
        match disc_ready(handle.as_raw_handle()) {
            Ok(()) => break,
            Err(error) if error.raw_os_error() == Some(ERROR_NOT_READY) && attempt < 20 => {
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            Err(error) if error.raw_os_error() == Some(ERROR_NOT_READY) => {
                bail!("{name}: there is no disc in the drive, or it is not ready")
            }
            Err(error) => return Err(error).with_context(|| format!("{name}: checking the disc")),
        }
    }
    let changes = change_count(handle.as_raw_handle()).ok().flatten();
    Ok(Box::new(Drive {
        name: name.to_string(),
        file: std::fs::File::from(handle),
        changes,
    }))
}

impl Drive {
    fn read_toc_format(&self, format: u8) -> Result<Vec<u8>> {
        let msf = if format == TOC_FORMAT_FULL {
            TOC_MSF
        } else {
            0
        };
        // Format and MSF bit, then the first track or session wanted.
        let request = [format | msf, 1, 0, 0];
        let mut buffer = vec![0u8; 4096];
        let returned = device_io(
            self.file.as_raw_handle(),
            IOCTL_CDROM_READ_TOC_EX,
            &request,
            &mut buffer,
        )
        .with_context(|| format!("{}: reading the TOC (format {format})", self.name))?;
        buffer.truncate(returned);
        Ok(buffer)
    }

    fn raw_read(&self, lba: u32, count: u32, mode: i32, buf: &mut [u8]) -> std::io::Result<usize> {
        let info = RawReadInfo {
            disk_offset: i64::from(lba) * crate::cdrom::DATA_SECTOR_BYTES as i64,
            sector_count: count,
            track_mode: mode,
        };
        let input = unsafe {
            std::slice::from_raw_parts(
                (&info as *const RawReadInfo).cast::<u8>(),
                std::mem::size_of::<RawReadInfo>(),
            )
        };
        device_io(self.file.as_raw_handle(), IOCTL_CDROM_RAW_READ, input, buf)
    }

    fn read_mode2(&self, lba: u32, count: u32, buf: &mut [u8]) -> Result<()> {
        let mode2 = Area::Mode2.bytes();
        let mut raw = vec![0u8; count as usize * RAW_SUBCODE_SECTOR];
        if self.raw_read(lba, count, RAW_WITH_SUBCODE, &mut raw).ok() == Some(raw.len()) {
            for (out, sector) in buf
                .chunks_exact_mut(mode2)
                .zip(raw.chunks_exact(RAW_SUBCODE_SECTOR))
            {
                out.copy_from_slice(&sector[MODE2_HEADER..MODE2_HEADER + mode2]);
            }
            return Ok(());
        }
        super::read_mode2_by_form(
            lba,
            count,
            buf,
            |lba, count, out| self.read_form2(lba, count, out),
            |lba, out| self.read_cooked(lba, out),
        )
    }

    /// Form 2 sectors through `XAForm2`, which returns either the 2336
    /// bytes from the subheader on or the whole sector, depending on the
    /// driver; the length says which.
    fn read_form2(&self, lba: u32, count: u32, buf: &mut [u8]) -> Result<()> {
        let sectors = count as usize;
        let mode2 = Area::Mode2.bytes();
        let whole = crate::cdrom::RAW_SECTOR_BYTES;
        let mut raw = vec![0u8; sectors * whole];
        let returned = self
            .raw_read(lba, count, XA_FORM2, &mut raw)
            .with_context(|| format!("{}: reading Mode 2 sectors from {lba}", self.name))?;
        if returned == sectors * mode2 {
            buf.copy_from_slice(&raw[..returned]);
        } else if returned == sectors * whole {
            for (out, sector) in buf.chunks_exact_mut(mode2).zip(raw.chunks_exact(whole)) {
                out.copy_from_slice(&sector[MODE2_HEADER..]);
            }
        } else {
            bail!(
                "{}: {returned} bytes for {count} Mode 2 sectors from {lba}",
                self.name
            );
        }
        Ok(())
    }

    /// User data: a plain read of the device at a 2048-byte offset.
    fn read_cooked(&self, lba: u32, buf: &mut [u8]) -> Result<()> {
        let mut done = 0;
        let offset = u64::from(lba) * Area::Cooked.bytes() as u64;
        while done < buf.len() {
            let n = self
                .file
                .seek_read(&mut buf[done..], offset + done as u64)
                .with_context(|| format!("{}: reading sectors from {lba}", self.name))?;
            if n == 0 {
                bail!("{}: the disc ends before sector {lba}", self.name);
            }
            done += n;
        }
        Ok(())
    }
}

impl CdDevice for Drive {
    fn read_toc(&mut self) -> Result<Toc> {
        let formatted = self.read_toc_format(TOC_FORMAT_TOC)?;
        let mut toc = super::parse_formatted_toc(&formatted)
            .with_context(|| format!("{}: the disc's TOC", self.name))?;
        // The full TOC only adds which data tracks are XA; a drive that will
        // not give it has its data read as Mode 1/Form 1.
        match self
            .read_toc_format(TOC_FORMAT_FULL)
            .and_then(|full| super::parse_full_toc(&full))
        {
            Ok(full) => {
                for track in &mut toc.tracks {
                    track.xa = full.tracks.iter().any(|t| t.number == track.number && t.xa);
                }
            }
            Err(error) => log::debug!("cd: {}: no full TOC ({error:#})", self.name),
        }
        Ok(toc)
    }

    fn read(&mut self, lba: u32, count: u32, area: Area, buf: &mut [u8]) -> Result<()> {
        match area {
            Area::Cooked => self.read_cooked(lba, buf),
            Area::Audio => {
                let returned = self
                    .raw_read(lba, count, CDDA, buf)
                    .with_context(|| format!("{}: reading audio sectors from {lba}", self.name))?;
                if returned != buf.len() {
                    bail!(
                        "{}: {returned} of {} audio bytes from {lba}",
                        self.name,
                        buf.len()
                    );
                }
                Ok(())
            }
            Area::Mode2 => self.read_mode2(lba, count, buf),
        }
    }

    fn media_changed(&mut self) -> bool {
        match change_count(self.file.as_raw_handle()) {
            Ok(count) => self.changes.is_some() && count != self.changes,
            // The driver reports a change once as an error, and an empty
            // drive as not ready.
            Err(error) => matches!(
                error.raw_os_error(),
                Some(ERROR_MEDIA_CHANGED | ERROR_NOT_READY)
            ),
        }
    }
}

/// Vendor and product of a drive, from its storage device descriptor.
fn description(handle: RawHandle) -> String {
    // STORAGE_PROPERTY_QUERY: StorageDeviceProperty, PropertyStandardQuery.
    let query = [0u8; 12];
    let mut buffer = vec![0u8; 1024];
    let Ok(returned) = device_io(handle, IOCTL_STORAGE_QUERY_PROPERTY, &query, &mut buffer) else {
        return String::new();
    };
    buffer.truncate(returned);
    // STORAGE_DEVICE_DESCRIPTOR: VendorIdOffset at 12, ProductIdOffset at 16.
    let string_at = |field: usize| -> Option<String> {
        let offset = u32::from_le_bytes(buffer.get(field..field + 4)?.try_into().ok()?) as usize;
        if offset == 0 || offset >= buffer.len() {
            return None;
        }
        let bytes = &buffer[offset..];
        let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        let text = String::from_utf8_lossy(&bytes[..end]).trim().to_string();
        (!text.is_empty()).then_some(text)
    };
    [string_at(12), string_at(16)]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) fn list() -> Result<Vec<HostDrive>> {
    let mask = unsafe { GetLogicalDrives() };
    let mut drives = Vec::new();
    for (bit, letter) in ('A'..='Z').enumerate() {
        if mask & (1 << bit) == 0 || !is_cd_drive(letter) {
            continue;
        }
        let (description, disc) = match open_device(letter, 0) {
            Ok(handle) => (
                description(handle.as_raw_handle()),
                Some(disc_ready(handle.as_raw_handle()).is_ok()),
            ),
            Err(_) => (String::new(), None),
        };
        drives.push(HostDrive {
            name: Some(format!("{letter}:")),
            description,
            disc,
        });
    }
    Ok(drives)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_read_info_matches_the_sdk() {
        assert_eq!(std::mem::size_of::<RawReadInfo>(), 16);
        assert_eq!(std::mem::offset_of!(RawReadInfo, sector_count), 8);
        assert_eq!(std::mem::offset_of!(RawReadInfo, track_mode), 12);
    }

    #[test]
    fn a_file_path_is_never_a_drive() {
        assert_eq!(recognize(Path::new(r"C:\Windows\notepad.exe")), None);
    }
}
