// SPDX-License-Identifier: GPL-3.0-or-later

//! macOS optical drives: the disc's raw node, `/dev/rdiskN`, through the CD
//! media ioctls of `IOCDMediaBSDClient.h`.
//!
//! A disc is named by its media node, `/dev/diskN`, which macOS creates when
//! the disc goes in and removes when it comes out; with the tray empty
//! there is nothing to name. `DKIOCCDREADTOC` in format 2 gives the full TOC
//! (every field binary, which IOKit guarantees), cooked data is a plain
//! read at a 2048-byte offset of the raw node, and `DKIOCCDREAD` gives CD-DA
//! frames and whole 2352-byte sectors, from which a Mode 2 sector's 2336
//! bytes are cut. A DVD or Blu-ray disc has no CD table of contents; it is
//! read as one Mode 1 track of its 2048-byte blocks.
//!
//! The raw node is `root:operator 0640` behind the "Removable Volumes"
//! privacy check, so opening it goes through the same `authopen` prompt as a
//! host disk ([`crate::blockdev::open_read_only`]); the volume macOS mounted
//! from the disc stays mounted beside the guest.

use anyhow::{Context, Result};
use std::os::fd::AsRawFd;
use std::os::unix::fs::FileExt;
use std::path::Path;

use super::{Area, CdDevice, HostDrive, Toc};

/// `DKIOCCDREAD`: `_IOWR('d', 96, dk_cd_read_t)`.
const DKIOCCDREAD: libc::c_ulong = 0xC020_6460;
/// `DKIOCCDREADTOC`: `_IOWR('d', 100, dk_cd_read_toc_t)`.
const DKIOCCDREADTOC: libc::c_ulong = 0xC018_6464;
/// `DKIOCGETBLOCKSIZE`: `_IOR('d', 24, uint32_t)`.
const DKIOCGETBLOCKSIZE: libc::c_ulong = 0x4004_6418;
/// `DKIOCGETBLOCKCOUNT`: `_IOR('d', 25, uint64_t)`.
const DKIOCGETBLOCKCOUNT: libc::c_ulong = 0x4008_6419;

/// `kCDTOCFormatTOC`: the full TOC.
const TOC_FORMAT_FULL: u8 = 0x02;
/// `kCDSectorAreaUser`.
const AREA_USER: u8 = 0x10;
/// Sync, header, subheader, user data and auxiliary data: the whole
/// 2352-byte sector.
const AREA_WHOLE: u8 = 0xF8;
/// `kCDSectorTypeUnknown`: any type, as an XA track mixes Form 1 and 2.
const TYPE_ANY: u8 = 0x00;
/// `kCDSectorTypeCDDA`.
const TYPE_CDDA: u8 = 0x01;
/// Sync and header bytes before a Mode 2 sector's subheader.
const MODE2_HEADER: usize = 16;

/// `dk_cd_read_t` (LP64). The kernel reads the fields this code only
/// writes.
#[repr(C)]
#[allow(dead_code)]
struct DkCdRead {
    offset: u64,
    sector_area: u8,
    sector_type: u8,
    reserved: [u8; 10],
    buffer_length: u32,
    buffer: *mut u8,
}

/// `dk_cd_read_toc_t` (LP64).
#[repr(C)]
#[allow(dead_code)]
struct DkCdReadToc {
    format: u8,
    format_as_time: u8,
    reserved0: [u8; 5],
    session: u8,
    reserved1: [u8; 6],
    buffer_length: u16,
    buffer: *mut u8,
}

fn ioctl<T>(file: &std::fs::File, request: libc::c_ulong, arg: *mut T) -> std::io::Result<()> {
    if unsafe { libc::ioctl(file.as_raw_fd(), request, arg) } < 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// `disk4` from `/dev/disk4` or `/dev/rdisk4`; nothing for a slice
/// (`disk4s1`), which is a volume on the disc rather than the disc.
fn bsd_name(text: &str) -> Option<&str> {
    let node = text.strip_prefix("/dev/")?;
    let disk = node.strip_prefix('r').unwrap_or(node);
    let unit = disk.strip_prefix("disk")?;
    (!unit.is_empty() && unit.bytes().all(|b| b.is_ascii_digit())).then_some(disk)
}

pub(super) fn recognize(path: &Path) -> Option<String> {
    let name = bsd_name(path.to_str()?)?;
    crate::blockdev::is_optical_disc(name).then(|| format!("/dev/{name}"))
}

struct Drive {
    name: String,
    file: std::fs::File,
}

pub(super) fn open(name: &str) -> Result<Box<dyn CdDevice>> {
    let disk = bsd_name(name).with_context(|| format!("{name} is not a disc's device node"))?;
    let file = crate::blockdev::open_read_only(&format!("/dev/r{disk}"))?;
    Ok(Box::new(Drive {
        name: name.to_string(),
        file,
    }))
}

impl Drive {
    /// What a disc with no CD table of contents (a DVD) is read as.
    fn blocks_as_one_track(&self) -> Result<Toc> {
        let mut size: u32 = 0;
        let mut count: u64 = 0;
        ioctl(&self.file, DKIOCGETBLOCKSIZE, &mut size)
            .with_context(|| format!("{}: reading the block size", self.name))?;
        ioctl(&self.file, DKIOCGETBLOCKCOUNT, &mut count)
            .with_context(|| format!("{}: reading the block count", self.name))?;
        anyhow::ensure!(
            size as usize == Area::Cooked.bytes(),
            "{}: {size}-byte blocks are not a data disc's",
            self.name
        );
        let sectors = u32::try_from(count)
            .with_context(|| format!("{}: {count} blocks is too many", self.name))?;
        Ok(Toc::single_data_track(sectors))
    }

    fn cd_read(&self, lba: u32, area: u8, kind: u8, buf: &mut [u8]) -> Result<()> {
        let mut request = DkCdRead {
            offset: u64::from(lba) * crate::cdrom::RAW_SECTOR_BYTES as u64,
            sector_area: area,
            sector_type: kind,
            reserved: [0; 10],
            buffer_length: buf.len() as u32,
            buffer: buf.as_mut_ptr(),
        };
        ioctl(&self.file, DKIOCCDREAD, &mut request)
            .with_context(|| format!("{}: reading sectors from {lba}", self.name))?;
        anyhow::ensure!(
            request.buffer_length as usize == buf.len(),
            "{}: {} of {} bytes read from sector {lba}",
            self.name,
            request.buffer_length,
            buf.len()
        );
        Ok(())
    }
}

impl CdDevice for Drive {
    fn read_toc(&mut self) -> Result<Toc> {
        let mut buffer = vec![0u8; 4096];
        let mut request = DkCdReadToc {
            format: TOC_FORMAT_FULL,
            format_as_time: 0,
            reserved0: [0; 5],
            session: 0,
            reserved1: [0; 6],
            buffer_length: buffer.len() as u16,
            buffer: buffer.as_mut_ptr(),
        };
        match ioctl(&self.file, DKIOCCDREADTOC, &mut request) {
            Ok(()) => {
                buffer.truncate(usize::from(request.buffer_length));
                super::parse_full_toc(&buffer)
                    .with_context(|| format!("{}: the disc's full TOC", self.name))
            }
            // DVD and Blu-ray media have their own BSD clients, which do not
            // answer the CD calls at all.
            Err(error) if error.raw_os_error() == Some(libc::ENOTTY) => self.blocks_as_one_track(),
            Err(error) => Err(error).with_context(|| format!("{}: reading the TOC", self.name)),
        }
    }

    fn read(&mut self, lba: u32, count: u32, area: Area, buf: &mut [u8]) -> Result<()> {
        match area {
            Area::Cooked => self
                .file
                .read_exact_at(buf, u64::from(lba) * Area::Cooked.bytes() as u64)
                .with_context(|| format!("{}: reading sectors from {lba}", self.name)),
            Area::Audio => self.cd_read(lba, AREA_USER, TYPE_CDDA, buf),
            Area::Mode2 => {
                let whole = crate::cdrom::RAW_SECTOR_BYTES;
                let mut raw = vec![0u8; count as usize * whole];
                self.cd_read(lba, AREA_WHOLE, TYPE_ANY, &mut raw)?;
                for (out, sector) in buf
                    .chunks_exact_mut(Area::Mode2.bytes())
                    .zip(raw.chunks_exact(whole))
                {
                    out.copy_from_slice(&sector[MODE2_HEADER..]);
                }
                Ok(())
            }
        }
    }
}

pub(super) fn list() -> Result<Vec<HostDrive>> {
    Ok(crate::blockdev::optical_drives()?
        .into_iter()
        .map(|(disc, description)| HostDrive {
            disc: Some(disc.is_some()),
            name: disc.map(|name| format!("/dev/{name}")),
            description,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ioctl_structures_match_the_sdk() {
        assert_eq!(std::mem::size_of::<DkCdRead>(), 32);
        assert_eq!(std::mem::offset_of!(DkCdRead, sector_area), 8);
        assert_eq!(std::mem::offset_of!(DkCdRead, buffer_length), 20);
        assert_eq!(std::mem::offset_of!(DkCdRead, buffer), 24);
        assert_eq!(std::mem::size_of::<DkCdReadToc>(), 24);
        assert_eq!(std::mem::offset_of!(DkCdReadToc, session), 7);
        assert_eq!(std::mem::offset_of!(DkCdReadToc, buffer_length), 14);
        assert_eq!(std::mem::offset_of!(DkCdReadToc, buffer), 16);
    }

    #[test]
    fn media_nodes_name_whole_discs_only() {
        assert_eq!(bsd_name("/dev/disk4"), Some("disk4"));
        assert_eq!(bsd_name("/dev/rdisk12"), Some("disk12"));
        assert_eq!(bsd_name("/dev/disk4s1"), None);
        assert_eq!(bsd_name("/dev/disk"), None);
        assert_eq!(bsd_name("disk4"), None);
        assert_eq!(bsd_name("/dev/null"), None);
    }

    #[test]
    fn the_listing_opens_nothing_and_finds_no_disc_on_a_hard_disk() {
        // Every Mac has disk0, and it is never an optical disc.
        assert_eq!(recognize(Path::new("/dev/disk0")), None);
        assert!(list().is_ok());
    }
}
