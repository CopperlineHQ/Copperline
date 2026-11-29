// SPDX-License-Identifier: GPL-3.0-or-later

//! Linux optical drives: `/dev/srN`, through the kernel's CD-ROM ioctls.
//!
//! The uniform CD-ROM layer (`include/uapi/linux/cdrom.h`) answers the
//! same calls for every drive, so no SCSI command is built here:
//! `CDROMREADTOCHDR`/`CDROMREADTOCENTRY` give the tracks, ordinary reads at
//! 2048-byte offsets give cooked data, `CDROMREADAUDIO` gives CD-DA and
//! `CDROMREADMODE2` gives Mode 2 sectors (subheader first, 2336 bytes).
//! Whether a data track is CD-ROM XA is read from the mode byte of its
//! first sector's header (`CDROMREADRAW`): the sr driver's own XA probe,
//! behind `CDROMMULTISESSION`'s `xa_flag`, is off unless the `xa_test`
//! module parameter is set, so that flag is only a fallback.
//!
//! The node is opened `O_NONBLOCK`, which the CD layer requires to open a
//! drive whose tray is empty or still spinning up, and read only: nothing
//! here ever writes to a disc. That open leaves the tray unlocked, so the
//! disc can be swapped by hand under the machine; `CDROM_MEDIA_CHANGED`
//! is what notices. Desktop distributions give the logged-in user access
//! to the node (logind's `uaccess` tag), and otherwise membership of the
//! group that owns it (`cdrom` or `optical`) does.

use anyhow::{bail, Context, Result};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, FileTypeExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use super::{Area, CdDevice, HostDrive, Toc, TocTrack};

const CDROMREADTOCHDR: libc::c_ulong = 0x5305;
const CDROMREADTOCENTRY: libc::c_ulong = 0x5306;
const CDROMREADMODE2: libc::c_ulong = 0x530c;
const CDROMREADMODE1: libc::c_ulong = 0x530d;
const CDROMREADAUDIO: libc::c_ulong = 0x530e;
const CDROMMULTISESSION: libc::c_ulong = 0x5310;
const CDROMREADRAW: libc::c_ulong = 0x5314;
const CDROM_MEDIA_CHANGED: libc::c_ulong = 0x5325;
const CDROM_DRIVE_STATUS: libc::c_ulong = 0x5326;

const CDROM_LBA: u8 = 0x01;
const CDROM_LEADOUT: u8 = 0xAA;
const CDROM_DATA_TRACK: u8 = 0x04;

/// The slot a changer has loaded; what a single drive always means.
const CDSL_CURRENT: libc::c_int = libc::c_int::MAX;

const CDS_NO_DISC: libc::c_int = 1;
const CDS_TRAY_OPEN: libc::c_int = 2;
const CDS_DRIVE_NOT_READY: libc::c_int = 3;
const CDS_DISC_OK: libc::c_int = 4;

/// `SCSI_CDROM_MAJOR`: the sr driver's block major.
const SR_MAJOR: u64 = 11;
/// `CDROMREADAUDIO` takes at most this many frames a call.
const MAX_AUDIO_FRAMES: u32 = 75;

#[repr(C)]
#[derive(Default)]
struct CdromTochdr {
    first: u8,
    last: u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
union CdromAddr {
    msf: [u8; 3],
    lba: libc::c_int,
}

#[repr(C)]
// Mirrors the kernel ABI, including fields this code never reads.
#[allow(dead_code)]
struct CdromTocentry {
    track: u8,
    /// `cdte_adr:4, cdte_ctrl:4`: GCC allocates bitfields from the low bit
    /// on little-endian targets and from the high bit on big-endian ones.
    adr_ctrl: u8,
    format: u8,
    addr: CdromAddr,
    datamode: u8,
}

#[repr(C)]
// Mirrors the kernel ABI, including fields this code never reads.
#[allow(dead_code)]
struct CdromMultisession {
    addr: CdromAddr,
    xa_flag: u8,
    addr_format: u8,
}

#[repr(C)]
struct CdromReadAudio {
    addr: CdromAddr,
    addr_format: u8,
    nframes: libc::c_int,
    buf: *mut u8,
}

#[repr(C)]
// Mirrors the kernel ABI, including fields this code never reads.
#[allow(dead_code)]
struct CdromMsf {
    min0: u8,
    sec0: u8,
    frame0: u8,
    min1: u8,
    sec1: u8,
    frame1: u8,
}

impl CdromTocentry {
    fn control(&self) -> u8 {
        if cfg!(target_endian = "little") {
            self.adr_ctrl >> 4
        } else {
            self.adr_ctrl & 0x0F
        }
    }
}

/// `ioctl` with a pointer argument, as an `io::Result`.
fn ioctl<T>(file: &std::fs::File, request: libc::c_ulong, arg: *mut T) -> std::io::Result<i32> {
    // The request type differs between libc flavours (`c_ulong` on glibc,
    // `c_int` on musl), so it is converted at the call.
    let rc = unsafe { libc::ioctl(file.as_raw_fd(), request as _, arg) };
    if rc < 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(rc)
    }
}

/// `ioctl` with an integer argument.
fn ioctl_int(
    file: &std::fs::File,
    request: libc::c_ulong,
    arg: libc::c_int,
) -> std::io::Result<i32> {
    let rc = unsafe { libc::ioctl(file.as_raw_fd(), request as _, arg) };
    if rc < 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(rc)
    }
}

/// Whether the node at `path` is an sr drive, and its canonical path.
fn optical_node(path: &Path) -> Option<PathBuf> {
    let canonical = std::fs::canonicalize(path).ok()?;
    let meta = std::fs::metadata(&canonical).ok()?;
    (meta.file_type().is_block_device() && libc::major(meta.rdev()) as u64 == SR_MAJOR)
        .then_some(canonical)
}

pub(super) fn recognize(path: &Path) -> Option<String> {
    optical_node(path).map(|p| p.to_string_lossy().into_owned())
}

struct Drive {
    name: String,
    file: std::fs::File,
}

pub(super) fn open(name: &str) -> Result<Box<dyn CdDevice>> {
    // Asked on every open, a state's reopen included, not only by the
    // first recognition of the name.
    if optical_node(Path::new(name)).is_none() {
        bail!("{name} is not a CD or DVD drive");
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(name)
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::PermissionDenied {
                anyhow::anyhow!(
                    "{name}: permission denied; add your user to the group that owns \
                     the drive (`ls -l {name}`, usually `cdrom` or `optical`) and log in again"
                )
            } else {
                anyhow::Error::new(error).context(format!("opening {name}"))
            }
        })?;
    // A disc that has just gone in reports "not ready" while it spins up.
    for attempt in 0.. {
        let status = ioctl_int(&file, CDROM_DRIVE_STATUS, CDSL_CURRENT).unwrap_or(-1);
        match status {
            CDS_NO_DISC => bail!("{name}: there is no disc in the drive"),
            CDS_TRAY_OPEN => bail!("{name}: the drive's tray is open"),
            CDS_DRIVE_NOT_READY if attempt < 20 => {
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            CDS_DRIVE_NOT_READY => bail!("{name}: the drive did not become ready"),
            _ => break,
        }
    }
    let mut drive = Drive {
        name: name.to_string(),
        file,
    };
    // A change from before this open (the disc just put in) is no news.
    drive.media_changed();
    Ok(Box::new(drive))
}

impl Drive {
    /// The mode byte of `lba`'s header, from the whole sector.
    fn sector_mode(&self, lba: u32) -> Option<u8> {
        let mut raw = [0u8; crate::cdrom::RAW_SECTOR_BYTES];
        self.read_one(CDROMREADRAW, lba, &mut raw).ok()?;
        Some(raw[15])
    }

    fn is_xa(&self) -> bool {
        let mut session = CdromMultisession {
            addr: CdromAddr { lba: 0 },
            xa_flag: 0,
            addr_format: CDROM_LBA,
        };
        ioctl(&self.file, CDROMMULTISESSION, &mut session).is_ok() && session.xa_flag != 0
    }

    fn entry(&self, track: u8) -> Result<CdromTocentry> {
        let mut entry = CdromTocentry {
            track,
            adr_ctrl: 0,
            format: CDROM_LBA,
            addr: CdromAddr { lba: 0 },
            datamode: 0,
        };
        ioctl(&self.file, CDROMREADTOCENTRY, &mut entry)
            .with_context(|| format!("{}: reading the TOC entry for track {track}", self.name))?;
        Ok(entry)
    }

    /// One sector through a `CDROMREADMODE1`/`CDROMREADMODE2` call: the
    /// buffer carries the sector's MSF address in and its bytes out.
    fn read_one(&self, request: libc::c_ulong, lba: u32, out: &mut [u8]) -> Result<()> {
        let (m, s, f) = super::lba_msf(lba);
        let mut buf = vec![0u8; out.len().max(std::mem::size_of::<CdromMsf>())];
        let msf = CdromMsf {
            min0: m,
            sec0: s,
            frame0: f,
            min1: 0,
            sec1: 0,
            frame1: 0,
        };
        unsafe { std::ptr::write_unaligned(buf.as_mut_ptr().cast::<CdromMsf>(), msf) };
        ioctl(&self.file, request, buf.as_mut_ptr())
            .with_context(|| format!("{}: reading sector {lba}", self.name))?;
        out.copy_from_slice(&buf[..out.len()]);
        Ok(())
    }
}

impl CdDevice for Drive {
    fn read_toc(&mut self) -> Result<Toc> {
        let mut header = CdromTochdr::default();
        ioctl(&self.file, CDROMREADTOCHDR, &mut header)
            .with_context(|| format!("{}: reading the TOC header", self.name))?;
        if header.first == 0 || header.last < header.first {
            bail!(
                "{}: the drive reports tracks {} to {}",
                self.name,
                header.first,
                header.last
            );
        }
        let session_xa = self.is_xa();
        let mut tracks = Vec::new();
        for number in header.first..=header.last {
            let entry = self.entry(number)?;
            let lba = unsafe { entry.addr.lba };
            let data = entry.control() & CDROM_DATA_TRACK != 0;
            let start = u32::try_from(lba)
                .with_context(|| format!("{}: track {number} at {lba}", self.name))?;
            let xa = data
                && match self.sector_mode(start) {
                    Some(mode) => mode == 2,
                    None => session_xa,
                };
            tracks.push(TocTrack {
                number,
                data,
                xa,
                start,
            });
        }
        let leadout = self.entry(CDROM_LEADOUT)?;
        let leadout = unsafe { leadout.addr.lba };
        Ok(Toc {
            tracks,
            leadout: u32::try_from(leadout)
                .with_context(|| format!("{}: lead-out at {leadout}", self.name))?,
        })
    }

    fn read(&mut self, lba: u32, count: u32, area: Area, buf: &mut [u8]) -> Result<()> {
        let bytes = area.bytes();
        match area {
            Area::Cooked => {
                let offset = u64::from(lba) * bytes as u64;
                if self.file.read_exact_at(buf, offset).is_ok() {
                    return Ok(());
                }
                // The block device refuses some reads the CD layer will do
                // (near a data track's end on a mixed-mode disc, say).
                for (i, sector) in buf.chunks_exact_mut(bytes).enumerate() {
                    self.read_one(CDROMREADMODE1, lba + i as u32, sector)?;
                }
                Ok(())
            }
            Area::Mode2 => {
                for (i, sector) in buf.chunks_exact_mut(bytes).enumerate() {
                    self.read_one(CDROMREADMODE2, lba + i as u32, sector)?;
                }
                Ok(())
            }
            Area::Audio => {
                let mut done = 0;
                while done < count {
                    let frames = (count - done).min(MAX_AUDIO_FRAMES);
                    let start = done as usize * bytes;
                    let chunk = &mut buf[start..start + frames as usize * bytes];
                    let mut request = CdromReadAudio {
                        addr: CdromAddr {
                            lba: (lba + done) as libc::c_int,
                        },
                        addr_format: CDROM_LBA,
                        nframes: frames as libc::c_int,
                        buf: chunk.as_mut_ptr(),
                    };
                    ioctl(&self.file, CDROMREADAUDIO, &mut request).with_context(|| {
                        format!("{}: reading audio sectors from {}", self.name, lba + done)
                    })?;
                    done += frames;
                }
                Ok(())
            }
        }
    }

    fn media_changed(&mut self) -> bool {
        // The ioctl's flag is the CD layer's own record of a change since
        // the last ioctl asked; a tray standing open, or empty, is a change
        // too, whatever the flag says.
        let changed = matches!(
            ioctl_int(&self.file, CDROM_MEDIA_CHANGED, CDSL_CURRENT),
            Ok(1)
        );
        let status = ioctl_int(&self.file, CDROM_DRIVE_STATUS, CDSL_CURRENT).ok();
        changed || status.is_some_and(|status| status != CDS_DISC_OK)
    }
}

/// One line of a sysfs attribute, trimmed.
fn sysfs(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

pub(super) fn list() -> Result<Vec<HostDrive>> {
    let mut names: Vec<String> = match std::fs::read_dir("/sys/block") {
        Ok(entries) => entries
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with("sr"))
            .collect(),
        Err(_) => Vec::new(),
    };
    names.sort_by_key(|name| name[2..].parse::<u32>().unwrap_or(u32::MAX));
    Ok(names
        .into_iter()
        .map(|name| {
            let dir = Path::new("/sys/block").join(&name);
            let description = [
                sysfs(&dir.join("device/vendor")),
                sysfs(&dir.join("device/model")),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ");
            // Whether a disc is in is not answered: the capacity sysfs
            // shows can outlive the disc (sr seeds it nonzero and skips
            // revalidating an empty drive), and asking the drive means
            // opening it, which listing does not do.
            HostDrive {
                name: Some(format!("/dev/{name}")),
                description,
                disc: None,
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ioctl_structures_match_the_kernel_abi() {
        assert_eq!(std::mem::size_of::<CdromTocentry>(), 12);
        assert_eq!(std::mem::offset_of!(CdromTocentry, addr), 4);
        assert_eq!(std::mem::offset_of!(CdromTocentry, datamode), 8);
        assert_eq!(std::mem::size_of::<CdromMultisession>(), 8);
        assert_eq!(std::mem::offset_of!(CdromReadAudio, nframes), 8);
        assert_eq!(
            std::mem::offset_of!(CdromReadAudio, buf),
            if cfg!(target_pointer_width = "64") {
                16
            } else {
                12
            }
        );
        assert_eq!(std::mem::size_of::<CdromMsf>(), 6);
    }

    #[test]
    fn ordinary_files_are_not_drives() {
        assert_eq!(recognize(Path::new("/dev/null")), None);
        assert_eq!(recognize(Path::new("/dev/does-not-exist")), None);
    }
}
