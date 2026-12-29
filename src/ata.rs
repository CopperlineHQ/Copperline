// SPDX-License-Identifier: GPL-3.0-or-later

//! ATA (IDE) task file and command engine, shared by the machines that have an
//! IDE port: the A600/A1200's Gayle ([`crate::gayle`]) and the A4000's
//! motherboard interface ([`crate::ide_a4000`]).
//!
//! Both are the same 16-bit ATA-1 cable with the same eight task-file registers
//! and the same control block; only the address decode and the gate array's own
//! registers differ, so the front-ends keep those and hand every register access
//! to [`AtaBus`].
//!
//! An untimed drive (the default) completes a transfer within the access
//! that triggers it: a command reads or writes its sectors immediately and
//! BSY is never observable. A drive given period mechanics
//! ([`crate::harddrive::mechanics`]) holds BSY while it seeks, waits for
//! the platter and reads or writes the media, and presents each DRQ block
//! and its completion interrupt at the colour clock the mechanism allows.

use crate::harddrive::{HardDriveImage, RDB_HEADS, RDB_SPT};
use std::path::Path;

pub use crate::harddrive::SECTOR_SIZE;
/// Maximum sectors per READ/WRITE MULTIPLE block we advertise in IDENTIFY
/// word 47 and accept from SET MULTIPLE.
pub const MAX_MULTIPLE: u8 = 16;

// ATA status bits. BSY is only ever observable on a drive with mechanics.
pub(crate) const ST_BSY: u8 = 0x80;
pub(crate) const ST_DRDY: u8 = 0x40;
pub(crate) const ST_DSC: u8 = 0x10;
pub(crate) const ST_DRQ: u8 = 0x08;
pub(crate) const ST_ERR: u8 = 0x01;
// ATA error bits.
pub(crate) const ERR_ABRT: u8 = 0x04;
pub(crate) const ERR_IDNF: u8 = 0x10;
pub(crate) const ERR_UNC: u8 = 0x40;

/// Maps a `read_sector`/`write_sector` failure to the ATA error-register
/// bit this drive reports for it: a fault-injected `error: {code:
/// "media"}` (recovered via `crate::diskfault::fault_error_code`) is
/// uncorrectable-data (`ERR_UNC`), distinct from a command simply being
/// aborted. Every other code still reports `ERR_ABRT` -- real ATA has no
/// dedicated bit for "not ready" (that lives in the status register's
/// `DRDY`, not here) or for a write refused as write-protected (PATA
/// hard drives have no such concept the way SCSI/floppy media do), so
/// `ERR_ABRT` is already the correct, not merely the fallback, answer
/// for those.
fn ata_error_bits(err: &std::io::Error) -> u8 {
    if matches!(
        crate::diskfault::fault_error_code(err),
        Some(crate::diskfault::ErrorCode::Media)
    ) {
        ERR_UNC
    } else {
        ERR_ABRT
    }
}
// Device control bits.
pub(crate) const CTL_NIEN: u8 = 0x02;
pub(crate) const CTL_SRST: u8 = 0x04;
// Device/head bits.
pub(crate) const DH_LBA: u8 = 0x40;
pub(crate) const DH_DRV: u8 = 0x10;

/// A register in the task file, or the control block's shared
/// alternate-status/device-control address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdeReg {
    Data,
    ErrorFeature,
    SectorCount,
    SectorNumber,
    CylLow,
    CylHigh,
    DriveHead,
    StatusCommand,
    AltStatusDevCtl,
}

/// The task-file register at `offset` bytes from the base of the file. Both
/// Amiga interfaces space the eight registers four bytes apart, and each
/// register occupies both 16-bit halves of its slot, so it answers at offsets
/// 4n and 4n+2 (the `& !0x02` folds the two halfword addresses together).
pub fn task_file_reg(offset: u32) -> Option<IdeReg> {
    Some(match offset & !0x02 {
        0x00 => IdeReg::Data,
        0x04 => IdeReg::ErrorFeature,
        0x08 => IdeReg::SectorCount,
        0x0C => IdeReg::SectorNumber,
        0x10 => IdeReg::CylLow,
        0x14 => IdeReg::CylHigh,
        0x18 => IdeReg::DriveHead,
        0x1C => IdeReg::StatusCommand,
        _ => return None,
    })
}

// Not `Copy`: the PACKET data-phase variants carry a `Vec<u8>` (the SCSI
// command engine's own data buffer, reused directly rather than copied
// sector-by-sector like the ATA disk path). Call sites that used to rely on
// `Transfer` being `Copy` now clone or `mem::replace` explicitly.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
enum Transfer {
    None,
    /// Device-to-host PIO (READ SECTORS / READ MULTIPLE / IDENTIFY).
    PioIn {
        /// Sectors still owed after the words currently in the buffer.
        remaining: u32,
        /// Sectors per DRQ block (1, or the SET MULTIPLE count).
        block: u32,
    },
    /// Host-to-device PIO (WRITE SECTORS / WRITE MULTIPLE).
    PioOut {
        remaining: u32,
        block: u32,
    },
    /// ATAPI PACKET (0xA0): the host is clocking the 12-byte command packet
    /// into the data port; `buf`/`buf_pos` hold it directly.
    PacketCmd,
    /// ATAPI PACKET data-in phase: `data` is the whole response from
    /// [`AtapiDrive::execute`], `pos` is how much of it has already been
    /// staged into `buf` (i.e. `data[pos..]` is not yet buffered), and
    /// `byte_limit` is the host's byte-count-limit from cyl_low/cyl_high at
    /// PACKET issue time, chunking `data` into DRQ blocks no larger than it.
    PacketDataIn {
        data: Vec<u8>,
        pos: usize,
        byte_limit: u16,
    },
    /// ATAPI PACKET data-out phase: `cdb` is replayed to
    /// [`AtapiDrive::complete_out`] once `received` reaches `expected`
    /// bytes, chunked the same way as the data-in phase.
    PacketDataOut {
        cdb: [u8; 12],
        expected: usize,
        byte_limit: u16,
        received: Vec<u8>,
    },
}

/// What a timed drive does when its pending step comes due.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum PendingStep {
    /// Read the next `chunk` sectors from the image and offer them (DRQ,
    /// INTRQ).
    ReadBlock { chunk: u32 },
    /// Offer the already-prepared buffer (IDENTIFY).
    DataReady,
    /// The buffer has room: take the next `chunk` write sectors (DRQ,
    /// INTRQ).
    WriteBlock { chunk: u32 },
    /// The buffer has room for a WRITE's first block: DRQ without an
    /// interrupt, as PIO data-out offers its first block.
    FirstWriteBlock { chunk: u32 },
    /// The command is done (INTRQ).
    Complete,
}

/// A timed drive's next step and the device-clock time it fires at. BSY is
/// set until then.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Pending {
    due: u64,
    slot: usize,
    step: PendingStep,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct IdeDrive {
    /// The sector store (shared with the SCSI targets): HDF file,
    /// directory-built FFS volume, synthesized-RDB overlay handling.
    pub disk: HardDriveImage,
    // Default geometry from the image size; INITIALIZE DEVICE PARAMETERS
    // (0x91) overrides the current translation.
    default_heads: u8,
    default_spt: u8,
    cylinders: u16,
    heads: u8,
    spt: u8,
    multiple: u8,
    /// Period drive mechanics; `None` completes transfers instantly.
    #[serde(default)]
    mechanics: Option<Box<crate::harddrive::mechanics::DriveMechanics>>,
}

impl IdeDrive {
    /// Give the drive period mechanics (or take them away).
    pub fn set_mechanics(
        &mut self,
        mechanics: Option<crate::harddrive::mechanics::DriveMechanics>,
    ) {
        self.mechanics = mechanics.map(Box::new);
    }

    pub fn mechanics(&self) -> Option<&crate::harddrive::mechanics::DriveMechanics> {
        self.mechanics.as_deref()
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn materialize_host_disk(&mut self) -> anyhow::Result<()> {
        self.disk.materialize_host_disk()
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn pending_host_disk(&self) -> Option<(String, String, bool)> {
        self.disk.pending_host_disk()
    }

    /// Open an IDE unit; `unit` picks the DHn device name a synthesized RDB
    /// advertises, so callers with more than one master/slave pair on the
    /// bus (e.g. a multi-channel `[lide]` board) must pass a value that is
    /// unique across every drive on the bus, not just channel-relative
    /// master=0/slave=1. The path may be a raw HDF image file, or a host
    /// directory, which is built into an in-memory FFS or OFS volume at open
    /// time (`filesystem` picks which; directory mounts only -- ignored for
    /// every other path form). `volume_name` labels that volume (directory
    /// mounts only). `boot_pri` is the synthesized partition's `de_BootPri`.
    pub fn open(
        path: &Path,
        unit: usize,
        volume_name: Option<&str>,
        boot_pri: i8,
        filesystem: crate::diskimage::FileSystem,
    ) -> anyhow::Result<Self> {
        let disk = HardDriveImage::open(
            path,
            &format!("DH{unit}"),
            "ide",
            volume_name,
            boot_pri,
            filesystem,
        )?;
        Ok(Self::from_disk(disk))
    }

    /// The default CHS translation a drive built over `disk` reports.
    ///
    /// A disk that carries a Rigid Disk Block was partitioned on a drive of
    /// some geometry, and the RDSK block records it. The drive presents that
    /// geometry again, so every block the partition table describes stays
    /// reachable by CHS: a drive translating with fewer sectors per track
    /// than the disk was laid out for rounds its capacity down to a whole
    /// number of its own cylinders and loses the tail of the last partition.
    /// Without a usable RDSK geometry the drive reports 16 surfaces and 32
    /// sectors per track, the geometry Amiga hardfile tooling defaults to
    /// and the one a synthesized RDB is built with.
    fn default_geometry(disk: &mut HardDriveImage) -> (u8, u8, u16) {
        let total = disk.total_sectors();
        let (heads, spt) = disk
            .rdb_physical_geometry()
            .filter(|&(cylinders, heads, spt)| {
                // What an ATA task file can address: head 0-15, sector 1-255.
                (1..=16).contains(&heads)
                    && (1..=255).contains(&spt)
                    && cylinders >= 1
                    && u64::from(cylinders) * u64::from(heads) * u64::from(spt) <= total
            })
            .map_or((RDB_HEADS as u8, RDB_SPT as u8), |(_, heads, spt)| {
                (heads as u8, spt as u8)
            });
        let cylinders = (total / (u64::from(heads) * u64::from(spt))).clamp(1, 65535) as u16;
        (heads, spt, cylinders)
    }

    pub(crate) fn from_disk(mut disk: HardDriveImage) -> Self {
        let (heads, spt, cylinders) = Self::default_geometry(&mut disk);
        Self {
            disk,
            default_heads: heads,
            default_spt: spt,
            cylinders,
            heads,
            spt,
            multiple: 0,
            mechanics: None,
        }
    }

    /// Open a real host disk as an IDE drive.
    ///
    /// The geometry comes from the disk's own capacity and Rigid Disk Block,
    /// exactly as it does for an image: the guest's driver reads the RDB the
    /// disk already carries, so nothing here invents a partition table over
    /// media that came out of a real Amiga. That is also why there is no unit number to
    /// pass -- it names the device a synthesized RDB advertises, and a real
    /// disk brings its own.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn open_host_disk(
        device: &str,
        fingerprint: Option<&str>,
        identity_confirmed: bool,
        writable: bool,
    ) -> anyhow::Result<Self> {
        let mut disk =
            HardDriveImage::open_device(device, fingerprint, identity_confirmed, "ide", writable)?;
        let (heads, spt, cylinders) = Self::default_geometry(&mut disk);
        Ok(Self {
            disk,
            default_heads: heads,
            default_spt: spt,
            cylinders,
            heads,
            spt,
            multiple: 0,
            mechanics: None,
        })
    }

    /// IDENTIFY DEVICE data. The Amiga IDE ports wire the drive's data bus
    /// byte-swapped relative to the 68000 (IDE D7-D0 land on CPU D15-D8), so
    /// the CPU reads every ATA word with its bytes exchanged. The ROM driver's
    /// scsi.device depends on this: it parses the stored block assuming PC byte
    /// order per word (its word helper at $FB788C and string helper at $FB7B22
    /// swap each pair back). Sector data is unaffected because the swap puts
    /// file bytes back in natural memory order. We therefore store each ATA
    /// word low-byte-first here, since the data port read returns
    /// `buf[2i] << 8 | buf[2i+1]`.
    fn identify_block(&self) -> Vec<u8> {
        let mut buf = vec![0u8; SECTOR_SIZE];
        let mut word = |idx: usize, val: u16| {
            buf[idx * 2] = (val & 0xFF) as u8;
            buf[idx * 2 + 1] = (val >> 8) as u8;
        };
        // Word 0 mirrors the Conner drives the A600HD shipped with
        // (soft-sectored, fixed, MFM-encoded transfer-rate bits).
        word(0, 0x045A);
        word(1, self.cylinders);
        word(3, u16::from(self.default_heads));
        // ATA-1 unformatted bytes per track/sector: vintage drivers
        // (ROM scsi.device) read these for the block size.
        word(4, u16::from(self.default_spt) * 512);
        word(5, 512);
        word(6, u16::from(self.default_spt));
        word(20, 3); // dual-ported buffer with read caching
        word(21, 64); // buffer size in sectors
        word(22, 4); // ECC bytes for READ/WRITE LONG
        word(48, 1); // can perform doubleword I/O (32-bit host transfers)
        word(51, 0x0200); // PIO data transfer timing mode 2
        word(52, 0x0200); // DMA data transfer timing mode (legacy field)
        word(47, 0x8000 | u16::from(MAX_MULTIPLE));
        word(49, 0x0200); // LBA supported
        word(53, 0x0001); // words 54-58 valid
        word(54, self.cylinders);
        word(55, u16::from(self.heads));
        word(56, u16::from(self.spt));
        let current = u32::from(self.cylinders) * u32::from(self.heads) * u32::from(self.spt);
        word(57, (current & 0xFFFF) as u16);
        word(58, (current >> 16) as u16);
        let lba = self.disk.total_sectors().min(u64::from(u32::MAX)) as u32;
        word(60, (lba & 0xFFFF) as u16);
        word(61, (lba >> 16) as u16);
        word(
            59,
            if self.multiple > 0 {
                0x0100 | u16::from(self.multiple)
            } else {
                0
            },
        );

        // ATA strings carry the first character of each pair in bits 15-8,
        // so with the low-byte-first storage above the pair lands swapped.
        let mut string = |start: usize, len_words: usize, text: &str| {
            let mut bytes = text.as_bytes().to_vec();
            bytes.resize(len_words * 2, b' ');
            for (i, pair) in bytes.chunks(2).enumerate() {
                buf[(start + i) * 2] = pair[1];
                buf[(start + i) * 2 + 1] = pair[0];
            }
        };
        string(10, 10, "CPRLN-0000000000");
        string(23, 4, "1.0 ");
        string(27, 20, "COPPERLINE IDE DISK");
        buf
    }
}

/// A device attached to one drive slot of an [`AtaBus`]: a plain ATA hard
/// disk, or an ATAPI CD-ROM behind the shared SCSI-2 command engine in
/// [`crate::scsi::cd`].
#[derive(serde::Serialize, serde::Deserialize)]
pub enum AtaDevice {
    Disk(IdeDrive),
    Atapi(AtapiDrive),
}

impl AtaDevice {
    /// Give a hard disk period mechanics built for its image size; an
    /// ATAPI drive has no spindle model here and is left as it is.
    pub fn with_mechanics(
        mut self,
        build: impl FnOnce(u64) -> Option<crate::harddrive::mechanics::DriveMechanics>,
    ) -> Self {
        if let AtaDevice::Disk(drive) = &mut self {
            drive.set_mechanics(build(drive.disk.total_sectors()));
        }
        self
    }
}

impl From<IdeDrive> for AtaDevice {
    fn from(drive: IdeDrive) -> Self {
        AtaDevice::Disk(drive)
    }
}

impl From<AtapiDrive> for AtaDevice {
    fn from(drive: AtapiDrive) -> Self {
        AtaDevice::Atapi(drive)
    }
}

/// An ATAPI CD-ROM drive on an ATA cable: a thin wrapper around the
/// bus-agnostic SCSI-2 CD-ROM command engine ([`crate::scsi::ScsiCdRom`],
/// the same one the SCSI host adapters use), reached through the PACKET
/// (0xA0) command instead of a WD33C93 select/transfer sequence.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct AtapiDrive {
    cdrom: crate::scsi::ScsiCdRom,
}

impl AtapiDrive {
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        Ok(Self {
            cdrom: crate::scsi::ScsiCdRom::open(path)?,
        })
    }

    fn execute(&mut self, cdb: &[u8], lun: u8) -> (crate::scsi::ScsiExec, u8) {
        self.cdrom.execute_atapi(cdb, lun)
    }

    fn complete_out(&mut self, cdb: &[u8], data: &[u8]) -> u8 {
        self.cdrom.complete_out(cdb, data)
    }

    fn sense_key(&self) -> u8 {
        self.cdrom.sense_key()
    }

    /// IDENTIFY PACKET DEVICE data, in the same byte-swapped-word storage
    /// convention as [`IdeDrive::identify_block`] (see its doc comment): the
    /// Amiga IDE port's byte swap means each ATA word is stored low-byte-first
    /// here.
    fn identify_packet_block() -> Vec<u8> {
        let mut buf = vec![0u8; SECTOR_SIZE];
        let mut word = |idx: usize, val: u16| {
            buf[idx * 2] = (val & 0xFF) as u8;
            buf[idx * 2 + 1] = (val >> 8) as u8;
        };
        // Word 0: bit 15 set (ATAPI device), bits 13-12 = 00 (12-byte command
        // packet), bits 9-8 = 00 (DRQ asserted within 3ms of PACKET, typical
        // for a CD-ROM), bits 12-8 = 00101 (device type 5, CD-ROM). 0x85C0 is
        // the conventional ATAPI-4/5 CD-ROM signature word real drives report.
        word(0, 0x85C0);
        word(49, 0x0200); // LBA supported

        // Same swapped-pair string convention as `IdeDrive::identify_block`.
        let mut string = |start: usize, len_words: usize, text: &str| {
            let mut bytes = text.as_bytes().to_vec();
            bytes.resize(len_words * 2, b' ');
            for (i, pair) in bytes.chunks(2).enumerate() {
                buf[(start + i) * 2] = pair[1];
                buf[(start + i) * 2 + 1] = pair[0];
            }
        };
        string(10, 10, "CPRLN-CDROM0000");
        string(23, 4, "1.0 ");
        string(27, 20, "COPPERLINE ATAPI CDROM");
        buf
    }
}

/// One ATA cable: the master/slave pair, the task file they share, and the
/// command engine.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct AtaBus {
    drives: [Option<AtaDevice>; 2],
    // Shared task file. On a real cable each device carries its own
    // register file, but host writes reach both devices at once (only the
    // DEV bit picks which one executes commands and answers reads), so a
    // single copy is observationally the same -- except for the cylinder
    // registers below.
    feature: u8,
    error: u8,
    sector_count: u8,
    sector_number: u8,
    /// Cylinder registers, one pair per device slot: a host write lands in
    /// both (task-file writes broadcast down the cable), a read comes from
    /// the selected slot, and a device's own updates (PACKET byte counts,
    /// task-file advance after a transfer) touch only its slot. Per-slot
    /// because these are where the post-reset device signature lives: a
    /// PACKET device's 0x14/0xEB has to sit beside the disk's zeros so
    /// device-select can reveal either without rewriting -- and clobbering
    /// -- a cylinder address the host just programmed.
    cyl_low: [u8; 2],
    cyl_high: [u8; 2],
    drive_head: u8,
    status: u8,
    devctl: u8,
    /// INTRQ, the drive's interrupt line: raised on command completion and on
    /// each DRQ block, dropped when the host reads the status register.
    intrq: bool,
    /// INTRQ went high since the front-end last looked. Gayle latches this in
    /// its own interrupt-change register.
    irq_edge: bool,

    buf: Vec<u8>,
    buf_pos: usize,
    transfer: Transfer,
    /// Byte-count-limit for the in-progress PACKET data phase, captured from
    /// cyl_low/cyl_high when the host issues 0xA0 (they are repurposed as an
    /// ordinary task-file register outside PACKET protocol).
    packet_byte_limit: u16,
    /// Set whenever the drive does real work (command issued or data port
    /// moved during a transfer); drained by the bus for the HDD LED.
    activity: bool,
    /// A timed drive's next step (drive mechanics); BSY until it fires.
    #[serde(default)]
    pending: Option<Pending>,
    /// Device-clock ready times of the current timed READ's sectors, and
    /// how many of them have been offered to the host.
    #[serde(default)]
    read_ready: Vec<u64>,
    #[serde(default)]
    read_next: usize,
}

impl Default for AtaBus {
    fn default() -> Self {
        Self::new()
    }
}

impl AtaBus {
    pub fn new() -> Self {
        Self {
            drives: [None, None],
            feature: 0,
            error: 0x01, // diagnostics passed
            sector_count: 0x01,
            sector_number: 0x01,
            cyl_low: [0; 2],
            cyl_high: [0; 2],
            drive_head: 0,
            status: ST_DRDY | ST_DSC,
            devctl: 0,
            intrq: false,
            irq_edge: false,
            buf: Vec::new(),
            buf_pos: 0,
            transfer: Transfer::None,
            packet_byte_limit: 0,
            activity: false,
            pending: None,
            read_ready: Vec::new(),
            read_next: 0,
        }
    }

    pub fn attach_drive(&mut self, slot: usize, drive: impl Into<AtaDevice>) {
        self.drives[slot.min(1)] = Some(drive.into());
    }

    /// Whether either drive slot is populated. A front-end whose cable
    /// connector is entirely unpopulated (as opposed to one drive present
    /// and the other slot empty) can use this to float every task-file
    /// register, not just status: [`Self::read_reg`] only special-cases
    /// status/alt-status for "no drive selected", so an unattached second
    /// physical channel needs this check to avoid presenting registers like
    /// device/head as a hard zero, which some drivers' probes read as "a
    /// device answered" rather than "floating bus".
    pub fn any_drive_attached(&self) -> bool {
        self.drives.iter().any(Option::is_some)
    }

    /// The host path behind a slot's hard disk, if the slot holds one.
    pub fn drive_path(&self, slot: usize) -> Option<&Path> {
        match self.drives.get(slot)? {
            Some(AtaDevice::Disk(drive)) => Some(drive.disk.path()),
            _ => None,
        }
    }

    /// A slot's hard-disk capacity in sectors, if the slot holds one.
    pub fn drive_total_sectors(&self, slot: usize) -> Option<u64> {
        match self.drives.get(slot)? {
            Some(AtaDevice::Disk(drive)) => Some(drive.disk.total_sectors()),
            _ => None,
        }
    }

    /// The hard-disk images on this cable in slot order, for naming the
    /// machine's media (a save state's metadata, the state browser).
    pub fn hard_disk_images(&self) -> impl Iterator<Item = &HardDriveImage> {
        self.drives
            .iter()
            .flatten()
            .filter_map(|device| match device {
                AtaDevice::Disk(drive) => Some(&drive.disk),
                AtaDevice::Atapi(_) => None,
            })
    }

    /// The hard disk in a numbered ATA slot, for frontend save persistence.
    pub fn hard_disk_mut(&mut self, slot: usize) -> Option<&mut HardDriveImage> {
        match self.drives.get_mut(slot)?.as_mut()? {
            AtaDevice::Disk(drive) => Some(&mut drive.disk),
            AtaDevice::Atapi(_) => None,
        }
    }

    /// The first ATAPI CD-ROM drive on this cable, if either slot holds one;
    /// the runtime disc-swap target (`--insert-cd-after`, the status bar's CD
    /// buttons, the control protocol).
    pub fn first_atapi_ref(&self) -> Option<&crate::scsi::ScsiCdRom> {
        self.drives.iter().flatten().find_map(|d| match d {
            AtaDevice::Atapi(drive) => Some(&drive.cdrom),
            AtaDevice::Disk(_) => None,
        })
    }

    /// Whether an ATAPI drive on this cable is playing CD-DA.
    pub fn cd_audio_playing(&self) -> bool {
        self.drives.iter().flatten().any(|d| match d {
            AtaDevice::Atapi(drive) => drive.cdrom.audio_playing(),
            AtaDevice::Disk(_) => false,
        })
    }

    /// Mutable counterpart of [`Self::first_atapi_ref`].
    pub fn first_atapi_mut(&mut self) -> Option<&mut crate::scsi::ScsiCdRom> {
        self.drives.iter_mut().flatten().find_map(|d| match d {
            AtaDevice::Atapi(drive) => Some(&mut drive.cdrom),
            AtaDevice::Disk(_) => None,
        })
    }

    /// Advance every drive on this cable (master and slave alike): ATAPI
    /// drives run their disc-swap countdowns and CD-DA playback -- a second
    /// CD-ROM needs its own tick just as much as
    /// [`Self::first_atapi_mut`]'s disc-swap target -- and timed hard disks
    /// advance their mechanics, firing a pending step that came due.
    pub fn tick(&mut self, cck: u32, cd_audio: &mut crate::chipset::paula::CdAudioRing) {
        for drive in self.drives.iter_mut().flatten() {
            match drive {
                AtaDevice::Atapi(drive) => drive.cdrom.tick(cck, cd_audio),
                AtaDevice::Disk(drive) => {
                    if let Some(mechanics) = drive.mechanics.as_mut() {
                        mechanics.advance(cck);
                    }
                }
            }
        }
        self.fire_pending();
    }

    /// Colour clocks until a timed drive's pending step fires, for the
    /// emulator's idle fast-forward.
    pub fn next_event_cck(&self) -> Option<u32> {
        let pending = self.pending?;
        let now = self.slot_now(pending.slot).unwrap_or(pending.due);
        Some(
            u32::try_from(pending.due.saturating_sub(now))
                .unwrap_or(u32::MAX)
                .max(1),
        )
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn pending_host_disks(&self, out: &mut Vec<(String, String, bool)>) {
        out.extend(self.drives.iter().flatten().filter_map(|d| match d {
            AtaDevice::Disk(disk) => disk.pending_host_disk(),
            // A CD image is never a "host disk" (a real disk lent by the
            // host); only ATA disks can be.
            AtaDevice::Atapi(_) => None,
        }));
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn materialize_host_disks(&mut self) -> anyhow::Result<()> {
        for drive in self.drives.iter_mut().flatten() {
            if let AtaDevice::Disk(disk) = drive {
                disk.materialize_host_disk()?;
            }
        }
        Ok(())
    }

    /// Let go of any real disk of the host's, and say how many went.
    ///
    /// A drive is powered by the machine, so a machine that is switched off
    /// does not hold one: the disk goes back to the host, where it can be
    /// unmounted, taken out, or given to the next machine this window builds.
    /// Image-backed drives stay exactly where they are -- a file is not held
    /// against anybody.
    pub fn release_host_disks(&mut self) -> usize {
        let mut released = 0;
        for (slot, drive) in self.drives.iter_mut().enumerate() {
            let is_host_disk = matches!(drive, Some(AtaDevice::Disk(d)) if d.disk.is_host_disk());
            if !is_host_disk {
                continue;
            }
            *drive = None;
            released += 1;
            log::info!(
                "ide: {} released; the machine is off and the host has the disk back",
                if slot == 0 { "master" } else { "slave" }
            );
        }
        released
    }

    /// System reset: clear the register file and any in-flight transfer but
    /// keep the mounted drives.
    pub fn reset(&mut self) {
        self.feature = 0;
        self.sector_count = 0x01;
        self.sector_number = 0x01;
        self.drive_head = 0;
        self.devctl = 0;
        // cyl_low/cyl_high are stamped by soft_reset(), below, since they
        // carry each device's post-reset signature.
        self.soft_reset();
    }

    /// Drain the activity latch set by command issue and data-port traffic.
    /// The bus polls this after each access to time the HDD LED.
    pub fn take_activity(&mut self) -> bool {
        // A timed drive is busy for the whole seek and transfer, not just
        // while the host moves words.
        std::mem::take(&mut self.activity) || self.pending.is_some()
    }

    /// The INTRQ line as the host sees it: masked by the control block's
    /// interrupt disable.
    pub fn irq_level(&self) -> bool {
        self.intrq && self.devctl & CTL_NIEN == 0
    }

    /// Drain the "INTRQ went high" edge, for a front-end that latches it.
    pub fn take_irq_edge(&mut self) -> bool {
        std::mem::take(&mut self.irq_edge)
    }

    fn selected(&self) -> usize {
        usize::from(self.drive_head & DH_DRV != 0)
    }

    fn drive(&mut self) -> Option<&mut IdeDrive> {
        match self.drives[self.selected()].as_mut() {
            Some(AtaDevice::Disk(drive)) => Some(drive),
            _ => None,
        }
    }

    fn atapi_drive(&mut self) -> Option<&mut AtapiDrive> {
        match self.drives[self.selected()].as_mut() {
            Some(AtaDevice::Atapi(drive)) => Some(drive),
            _ => None,
        }
    }

    fn selected_is_atapi(&self) -> bool {
        matches!(self.drives[self.selected()], Some(AtaDevice::Atapi(_)))
    }

    fn pair_present(&self) -> bool {
        self.drives[1 - self.selected().min(1)].is_some()
    }

    /// The status register as the host reads it: a timed drive still
    /// spinning up from power-on holds BSY alone, as a real drive does
    /// until it is ready.
    fn visible_status(&mut self) -> u8 {
        if self.mechanics().is_some_and(|m| m.spinning_up()) {
            return ST_BSY;
        }
        self.status
    }

    /// The selected drive's mechanics, when it is a timed hard disk.
    fn mechanics(&mut self) -> Option<&mut crate::harddrive::mechanics::DriveMechanics> {
        self.drive()?.mechanics.as_deref_mut()
    }

    /// The device clock of the drive in `slot`, when it is timed.
    fn slot_now(&self, slot: usize) -> Option<u64> {
        match self.drives.get(slot)? {
            Some(AtaDevice::Disk(drive)) => drive.mechanics.as_ref().map(|m| m.now()),
            _ => None,
        }
    }

    /// Run `step` for the selected drive at `due`: at once if that time has
    /// already come, otherwise with BSY held until it does.
    fn schedule(&mut self, due: u64, step: PendingStep) {
        let slot = self.selected();
        let now = self.slot_now(slot).unwrap_or(due);
        if due <= now {
            self.run_step(step);
        } else {
            self.status = ST_BSY | ST_DRDY;
            self.pending = Some(Pending { due, slot, step });
        }
    }

    fn fire_pending(&mut self) {
        while let Some(pending) = self.pending {
            if self
                .slot_now(pending.slot)
                .is_some_and(|now| now < pending.due)
            {
                return;
            }
            self.pending = None;
            self.run_step(pending.step);
        }
    }

    fn run_step(&mut self, step: PendingStep) {
        match step {
            PendingStep::ReadBlock { chunk } => {
                if self.fill_read_buffer(chunk).is_ok() {
                    self.read_next += chunk as usize;
                    self.status = ST_DRDY | ST_DSC | ST_DRQ;
                    self.raise_irq();
                }
            }
            PendingStep::DataReady => {
                self.status = ST_DRDY | ST_DSC | ST_DRQ;
                self.raise_irq();
            }
            PendingStep::WriteBlock { chunk } => {
                self.buf.clear();
                self.buf.resize(chunk as usize * SECTOR_SIZE, 0);
                self.buf_pos = 0;
                self.status = ST_DRDY | ST_DSC | ST_DRQ;
                self.raise_irq();
            }
            PendingStep::FirstWriteBlock { chunk } => {
                self.buf.clear();
                self.buf.resize(chunk as usize * SECTOR_SIZE, 0);
                self.buf_pos = 0;
                self.status = ST_DRDY | ST_DSC | ST_DRQ;
            }
            PendingStep::Complete => {
                self.status = ST_DRDY | ST_DSC;
                self.raise_irq();
            }
        }
    }

    /// Offer the next `chunk` sectors of a READ: when the timed drive has
    /// them in its buffer, or at once on an untimed one.
    fn offer_read_block(&mut self, chunk: u32) {
        if self.mechanics().is_none() || self.read_ready.is_empty() {
            if self.fill_read_buffer(chunk).is_ok() {
                self.status = ST_DRDY | ST_DSC | ST_DRQ;
                self.raise_irq();
            }
            return;
        }
        let last = (self.read_next + chunk as usize).min(self.read_ready.len()) - 1;
        let due = self.read_ready[last.min(self.read_ready.len() - 1)];
        self.schedule(due, PendingStep::ReadBlock { chunk });
    }

    fn raise_irq(&mut self) {
        self.intrq = true;
        if self.devctl & CTL_NIEN == 0 {
            self.irq_edge = true;
        }
    }

    fn clear_irq(&mut self) {
        self.intrq = false;
    }

    // ----- register access ---------------------------------------------------

    pub fn read_reg(&mut self, reg: Option<IdeReg>, size: usize) -> u32 {
        // Selected device absent: the status register reads 0x01 (ERR set,
        // not ready) when the other device is present and 0xFF when the
        // cable is empty; every other task-file register reads zero, and a
        // status read drops a pending interrupt (the INTRQ line is shared).
        // This is how the ROM probe concludes a unit does not exist
        // instead of classifying it as a pre-ATA drive (matches WinUAE).
        if self.drives[self.selected()].is_none() {
            return match reg {
                Some(IdeReg::StatusCommand) | Some(IdeReg::AltStatusDevCtl) => {
                    self.clear_irq();
                    if self.pair_present() {
                        0x01
                    } else {
                        0xFF
                    }
                }
                _ => 0,
            };
        }
        match reg {
            Some(IdeReg::Data) => {
                let word = self.data_read_word();
                if size == 1 {
                    u32::from(word >> 8)
                } else {
                    u32::from(word)
                }
            }
            Some(IdeReg::ErrorFeature) => u32::from(self.error),
            Some(IdeReg::SectorCount) => u32::from(self.sector_count),
            Some(IdeReg::SectorNumber) => u32::from(self.sector_number),
            Some(IdeReg::CylLow) => u32::from(self.cyl_low[self.selected()]),
            Some(IdeReg::CylHigh) => u32::from(self.cyl_high[self.selected()]),
            Some(IdeReg::DriveHead) => u32::from(self.drive_head),
            Some(IdeReg::StatusCommand) => {
                let v = self.visible_status();
                self.clear_irq();
                u32::from(v)
            }
            Some(IdeReg::AltStatusDevCtl) => u32::from(self.visible_status()),
            None => 0,
        }
    }

    pub fn write_reg(&mut self, reg: Option<IdeReg>, size: usize, value: u32) {
        let byte = value as u8;
        match reg {
            Some(IdeReg::Data) => {
                let word = if size == 1 {
                    (value as u16) << 8
                } else {
                    value as u16
                };
                self.data_write_word(word);
            }
            Some(IdeReg::ErrorFeature) => self.feature = byte,
            Some(IdeReg::SectorCount) => self.sector_count = byte,
            Some(IdeReg::SectorNumber) => self.sector_number = byte,
            // A cylinder write reaches both devices on the cable, so both
            // slots take the value; the per-slot split only shows once a
            // reset stamps each device's own signature.
            Some(IdeReg::CylLow) => self.cyl_low = [byte; 2],
            Some(IdeReg::CylHigh) => self.cyl_high = [byte; 2],
            // Selecting a device must not touch the cylinder registers: the
            // signature is placed only by a reset (and DEVICE RESET), never
            // by device-select. Drivers routinely program the cylinder
            // address before drive/head -- KS3.1 scsi.device does -- and a
            // select that rewrote them sent every read to cylinder 0.
            Some(IdeReg::DriveHead) => self.drive_head = byte,
            Some(IdeReg::StatusCommand) => self.command(byte),
            Some(IdeReg::AltStatusDevCtl) => {
                let was_reset = self.devctl & CTL_SRST != 0;
                self.devctl = byte;
                if byte & CTL_SRST != 0 && !was_reset {
                    self.soft_reset();
                }
            }
            None => {}
        }
    }

    fn soft_reset(&mut self) {
        self.status = ST_DRDY | ST_DSC;
        self.error = 0x01;
        self.transfer = Transfer::None;
        self.buf.clear();
        self.buf_pos = 0;
        self.pending = None;
        self.read_ready.clear();
        self.read_next = 0;
        self.clear_irq();
        // A soft reset resets both devices on the cable, so both slots get
        // their signatures; a mixed disk+ATAPI bus probed by toggling
        // device-select afterwards (no further reset) sees each slot's own.
        self.stamp_signature(0);
        self.stamp_signature(1);
    }

    /// One slot's post-reset device signature (ATA/ATAPI-4 9.1): a PACKET
    /// device reports cyl_low/cyl_high = 0x14/0xEB (sector_count/
    /// sector_number are already 0x01/0x01 for either device type) so a
    /// host driver can probe for a PACKET device without issuing a command.
    /// A disk (or an absent slot) keeps the plain-ATA convention of zero.
    /// Stamped only by a reset -- and, for the one device it addresses, by
    /// DEVICE RESET -- never by device-select.
    fn stamp_signature(&mut self, slot: usize) {
        if matches!(self.drives[slot], Some(AtaDevice::Atapi(_))) {
            self.cyl_low[slot] = 0x14;
            self.cyl_high[slot] = 0xEB;
        } else {
            self.cyl_low[slot] = 0;
            self.cyl_high[slot] = 0;
        }
    }

    // ----- data port -------------------------------------------------------

    fn data_read_word(&mut self) -> u16 {
        if !matches!(
            self.transfer,
            Transfer::PioIn { .. } | Transfer::PacketDataIn { .. }
        ) || self.buf_pos + 1 >= self.buf.len()
        {
            return 0;
        }
        let word = (u16::from(self.buf[self.buf_pos]) << 8) | u16::from(self.buf[self.buf_pos + 1]);
        self.buf_pos += 2;
        self.activity = true;
        if self.buf_pos >= self.buf.len() {
            match self.transfer {
                Transfer::PioIn { .. } => self.pio_in_block_consumed(),
                Transfer::PacketDataIn { .. } => self.packet_in_block_consumed(),
                _ => unreachable!("gated by the matches! above"),
            }
        }
        word
    }

    fn data_write_word(&mut self, word: u16) {
        if !matches!(
            self.transfer,
            Transfer::PioOut { .. } | Transfer::PacketCmd | Transfer::PacketDataOut { .. }
        ) || self.buf_pos + 1 >= self.buf.len()
        {
            return;
        }
        self.buf[self.buf_pos] = (word >> 8) as u8;
        self.buf[self.buf_pos + 1] = (word & 0xFF) as u8;
        self.buf_pos += 2;
        self.activity = true;
        if self.buf_pos >= self.buf.len() {
            match self.transfer {
                Transfer::PioOut { .. } => self.pio_out_block_filled(),
                Transfer::PacketCmd => self.packet_command_received(),
                Transfer::PacketDataOut { .. } => self.packet_out_block_filled(),
                _ => unreachable!("gated by the matches! above"),
            }
        }
    }

    /// The sector-buffer range the next `len` bytes through the data
    /// register occupy, when they lie strictly inside the DRQ block the
    /// selected drive has open in the given direction.
    ///
    /// Until the word that ends the block, a data-register cycle only steps
    /// the drive's buffer pointer: ATA lets INTRQ, BSY, DRQ and the rest of
    /// the task file change at a block boundary alone. Neither the value
    /// nor the drive's state depends on when within the block the cycle
    /// runs. The last word is not covered: it can complete the command,
    /// start the next media transfer and raise INTRQ.
    fn within_block(&self, len: usize, to_host: bool) -> Option<std::ops::Range<usize>> {
        let direction = match self.transfer {
            Transfer::PioIn { .. } | Transfer::PacketDataIn { .. } => to_host,
            Transfer::PioOut { .. } | Transfer::PacketCmd | Transfer::PacketDataOut { .. } => {
                !to_host
            }
            Transfer::None => false,
        };
        let end = self.buf_pos + len;
        (direction
            && end < self.buf.len()
            && self.status & (ST_BSY | ST_DRQ) == ST_DRQ
            && self.pending.is_none()
            && self.drives[self.selected()].is_some())
        .then_some(self.buf_pos..end)
    }

    /// Whether another word can pass through the data register, in either
    /// direction, without ending the current DRQ block.
    pub(crate) fn inside_data_block(&self) -> bool {
        self.within_block(2, true).is_some() || self.within_block(2, false).is_some()
    }

    /// Read `size` bytes (whole words) through the data register if that
    /// stays inside the DRQ block (see [`Self::within_block`]); `None`, with
    /// nothing changed, otherwise. The caller owns the activity light: the
    /// `activity` latch is not set.
    #[inline]
    pub(crate) fn read_within_block(&mut self, size: usize) -> Option<u32> {
        let range = self.within_block(size, true)?;
        self.buf_pos = range.end;
        Some(
            self.buf[range]
                .iter()
                .fold(0, |value, &byte| (value << 8) | u32::from(byte)),
        )
    }

    /// Write counterpart of [`Self::read_within_block`]; false when nothing
    /// was written.
    #[inline]
    pub(crate) fn write_within_block(&mut self, size: usize, value: u32) -> bool {
        let Some(range) = self.within_block(size, false) else {
            return false;
        };
        self.buf_pos = range.end;
        self.buf[range].copy_from_slice(&value.to_be_bytes()[4 - size..]);
        true
    }

    /// Pad an odd-length PACKET data-phase chunk to an even word count: the
    /// data port always moves whole words, so an odd byte count (a plausible
    /// REQUEST SENSE allocation length, for instance) needs one pad byte the
    /// host is expected to ignore -- the true byte count travels separately,
    /// in cyl_low/cyl_high (data-in) or is already known to the host
    /// (data-out).
    fn pad_to_even(mut v: Vec<u8>) -> Vec<u8> {
        if !v.len().is_multiple_of(2) {
            v.push(0);
        }
        v
    }

    fn pio_in_block_consumed(&mut self) {
        // `Transfer` is not `Copy` (the PACKET variants carry a `Vec<u8>`);
        // cloning is cheap here since this is only reached once `matches!`
        // in `data_read_word` has already confirmed `self.transfer` is the
        // (small, Copy-field-only) `PioIn` variant.
        let Transfer::PioIn { remaining, block } = self.transfer.clone() else {
            // IDENTIFY-style single buffer: transfer complete.
            self.status = ST_DRDY | ST_DSC;
            self.transfer = Transfer::None;
            return;
        };
        if remaining == 0 {
            self.status = ST_DRDY | ST_DSC;
            self.transfer = Transfer::None;
            return;
        }
        let chunk = remaining.min(block);
        self.transfer = Transfer::PioIn {
            remaining: remaining - chunk,
            block,
        };
        self.offer_read_block(chunk);
    }

    fn pio_out_block_filled(&mut self) {
        let Transfer::PioOut { remaining, block } = self.transfer.clone() else {
            return;
        };
        let sectors = (self.buf.len() / SECTOR_SIZE) as u32;
        // Commit the buffered sectors at the current task-file position.
        if self.commit_write_buffer().is_err() {
            return;
        }
        // A timed drive takes the block into its buffer now and writes it
        // to the media as the platter comes round.
        let committed = self.mechanics().map(|m| {
            let now = m.now();
            m.write_sectors(sectors, now)
        });
        if remaining == 0 {
            if let Some(drive) = self.drive() {
                if let Err(error) = drive.disk.flush() {
                    log::warn!("IDE flush: {error}");
                    self.command_error(ERR_ABRT);
                    return;
                }
            }
            self.transfer = Transfer::None;
            match committed {
                Some(_) => {
                    let mechanics = self.mechanics().expect("timed drive");
                    let now = mechanics.now();
                    let on_media = mechanics.end_write();
                    let done = if mechanics.write_cache() {
                        now
                    } else {
                        on_media
                    };
                    self.schedule(done, PendingStep::Complete);
                }
                None => {
                    self.status = ST_DRDY | ST_DSC;
                    self.raise_irq();
                }
            }
            return;
        }
        let chunk = remaining.min(block);
        self.transfer = Transfer::PioOut {
            remaining: remaining - chunk,
            block,
        };
        if committed.is_some() {
            let room = self.mechanics().expect("timed drive").write_room_at(chunk);
            self.schedule(room, PendingStep::WriteBlock { chunk });
            return;
        }
        self.buf.clear();
        self.buf.resize(chunk as usize * SECTOR_SIZE, 0);
        self.buf_pos = 0;
        self.status = ST_DRDY | ST_DSC | ST_DRQ;
        self.raise_irq();
    }

    // ----- ATAPI PACKET protocol --------------------------------------------

    /// Set the task file's interrupt-reason overlay. There is no dedicated
    /// register in this model: PACKET protocol repurposes sector_count's low
    /// three bits (C/D, I/O, REL) for exactly this, the same register that
    /// otherwise only matters to plain ATA commands, which an ATAPI slot
    /// aborts before this is ever called.
    fn set_interrupt_reason(&mut self, cd: bool, io: bool) {
        self.sector_count = (self.sector_count & !0x07) | (u8::from(cd)) | (u8::from(io) << 1);
    }

    /// The error register's sense-key nibble a real ATAPI drive reports
    /// immediately on CHECK CONDITION, ahead of any REQUEST SENSE follow-up.
    fn atapi_sense_key_error(&mut self) -> u8 {
        let key = self.atapi_drive().map(|d| d.sense_key()).unwrap_or(0);
        (key & 0x0F) << 4
    }

    /// Abort an ATA-only command (READ SECTORS, IDENTIFY DEVICE, DEVICE
    /// RESET, ...) because the selected slot is ATAPI, not a disk. Beyond
    /// the usual `ERR_ABRT`, this also posts an ILLEGAL REQUEST sense entry
    /// on the ATAPI drive so a following REQUEST SENSE agrees with the error
    /// the driver just saw, instead of reporting "no sense". Scoped to this
    /// one case -- ordinary ATA-disk error paths (bad LBA, I/O error, ...)
    /// keep going through the plain `command_error`.
    fn atapi_type_mismatch_abort(&mut self) {
        if let Some(drive) = self.atapi_drive() {
            drive.cdrom.post_illegal_command_sense();
        }
        self.command_error(ERR_ABRT);
    }

    /// Finish a PACKET command that produced neither a data-in nor a
    /// data-out phase: go straight to the final status phase, mapping the
    /// SCSI status byte to the ATAPI error/status convention.
    fn packet_finish_no_data(&mut self, scsi_status: u8) {
        self.set_interrupt_reason(true, true); // C/D=1, I/O=1
        if scsi_status == crate::scsi::GOOD {
            self.error = 0;
            self.status = ST_DRDY | ST_DSC;
        } else {
            self.error = self.atapi_sense_key_error();
            self.status = ST_DRDY | ST_DSC | ST_ERR;
        }
        self.transfer = Transfer::None;
        self.raise_irq();
    }

    /// The 12-byte command packet has been fully clocked into `buf`: hand it
    /// to the ATAPI drive's SCSI command engine and set up whichever phase
    /// follows.
    fn packet_command_received(&mut self) {
        let cdb: [u8; 12] = self.buf[..12].try_into().unwrap();
        let byte_limit = self.packet_byte_limit;
        // A PACKET CDB's LBA (READ(10)/READ(12)/READ CD all put it at
        // cdb[2..6], big-endian) is not visible in `command()`'s own
        // COPPERLINE_DIAG_GAYLE trace -- that fires at 0xA0 issue, before
        // the CDB has been clocked in through the data port -- so trace it
        // separately here, once the CDB is actually in hand.
        if crate::envcfg::flag("COPPERLINE_DIAG_GAYLE") {
            log::info!(
                "ide packet cdb drv={} op={:#04X} lba={}",
                self.selected(),
                cdb[0],
                u32::from_be_bytes([cdb[2], cdb[3], cdb[4], cdb[5]])
            );
        }
        let Some(drive) = self.atapi_drive() else {
            // The selected drive vanished mid-command (should not happen in
            // practice); abort cleanly rather than panic.
            self.command_error(ERR_ABRT);
            return;
        };
        let (exec, scsi_status) = drive.execute(&cdb, 0);
        // A second trace, after execute() rather than before: the CDB-issue
        // trace above only proves the driver asked for something, not that
        // the command actually succeeded or returned real data -- a
        // regression that made execute() fail or return garbage would still
        // satisfy that one. For a data-in response, also note whether an
        // ISO9660 primary volume descriptor signature ("CD001") is present,
        // so a test reading a real disc's PVD can assert on content
        // actually round-tripping through the SCSI engine, not merely a
        // status byte.
        if crate::envcfg::flag("COPPERLINE_DIAG_GAYLE") {
            let outcome = match &exec {
                crate::scsi::ScsiExec::DataIn(data) => format!(
                    "data_in bytes={} status={scsi_status:#04X} pvd_signature={}",
                    data.len(),
                    data.windows(5).any(|w| w == b"CD001")
                ),
                crate::scsi::ScsiExec::DataOut(n) => {
                    format!("data_out bytes={n} status={scsi_status:#04X}")
                }
                crate::scsi::ScsiExec::NoData => format!("no_data status={scsi_status:#04X}"),
            };
            log::info!("ide packet result drv={} {outcome}", self.selected());
        }
        match exec {
            // A legitimate ATAPI idiom (INQUIRY/REQUEST SENSE/MODE SENSE
            // with an allocation length of 0): there is no DRQ phase to
            // enter at all, since `data_write_word`/`data_read_word` never
            // complete a zero-length `buf` -- going through
            // `Transfer::PacketDataIn` here would hang the bus forever with
            // DRQ asserted and no interrupt to follow.
            crate::scsi::ScsiExec::DataIn(data) if data.is_empty() => {
                self.packet_finish_no_data(scsi_status);
            }
            crate::scsi::ScsiExec::DataIn(data) => {
                self.set_interrupt_reason(false, true); // C/D=0, I/O=1
                let chunk = data.len().min(byte_limit as usize);
                self.buf = Self::pad_to_even(data[..chunk].to_vec());
                self.buf_pos = 0;
                self.set_packet_byte_count(chunk);
                self.transfer = Transfer::PacketDataIn {
                    data,
                    pos: chunk,
                    byte_limit,
                };
                self.status = ST_DRDY | ST_DSC | ST_DRQ;
                self.raise_irq();
            }
            // Same idiom as the empty DataIn case above, for a zero-length
            // data-out phase: no bytes to collect, so complete the command
            // immediately rather than entering `Transfer::PacketDataOut`
            // with an empty `buf` that `data_write_word` can never fill.
            crate::scsi::ScsiExec::DataOut(0) => {
                let status = self
                    .atapi_drive()
                    .map(|d| d.complete_out(&cdb, &[]))
                    .unwrap_or(crate::scsi::CHECK_CONDITION);
                self.packet_finish_no_data(status);
            }
            crate::scsi::ScsiExec::DataOut(expected) => {
                self.set_interrupt_reason(false, false); // C/D=0, I/O=0
                let chunk = expected.min(byte_limit as usize);
                self.buf = Self::pad_to_even(vec![0u8; chunk]);
                self.buf_pos = 0;
                self.set_packet_byte_count(chunk);
                self.transfer = Transfer::PacketDataOut {
                    cdb,
                    expected,
                    byte_limit,
                    received: Vec::new(),
                };
                // First DRQ block is ready without an interrupt, as for
                // WRITE SECTORS' first block.
                self.status = ST_DRDY | ST_DSC | ST_DRQ;
            }
            crate::scsi::ScsiExec::NoData => self.packet_finish_no_data(scsi_status),
        }
    }

    /// Report a PACKET data-phase chunk's byte count in the cylinder
    /// registers (ATAPI repurposes them for this during the data phase).
    /// The reporting device writes only its own register file, so the
    /// other slot's registers are untouched.
    fn set_packet_byte_count(&mut self, chunk: usize) {
        let slot = self.selected();
        self.cyl_low[slot] = (chunk & 0xFF) as u8;
        self.cyl_high[slot] = ((chunk >> 8) & 0xFF) as u8;
    }

    /// A PACKET data-in DRQ block has been fully read: stage the next chunk
    /// of `data`, or transition to the final status phase once all of it has
    /// been delivered.
    fn packet_in_block_consumed(&mut self) {
        let Transfer::PacketDataIn {
            data,
            pos,
            byte_limit,
        } = std::mem::replace(&mut self.transfer, Transfer::None)
        else {
            return;
        };
        if pos >= data.len() {
            self.packet_finish_no_data(crate::scsi::GOOD);
            return;
        }
        let chunk = (data.len() - pos).min(byte_limit as usize);
        self.buf = Self::pad_to_even(data[pos..pos + chunk].to_vec());
        self.buf_pos = 0;
        self.set_packet_byte_count(chunk);
        self.set_interrupt_reason(false, true); // C/D=0, I/O=1
        self.transfer = Transfer::PacketDataIn {
            data,
            pos: pos + chunk,
            byte_limit,
        };
        self.status = ST_DRDY | ST_DSC | ST_DRQ;
        self.raise_irq();
    }

    /// A PACKET data-out DRQ block has been fully written: fold it into the
    /// accumulated payload, then either stage the next chunk or, once
    /// `expected` bytes are in hand, complete the command.
    fn packet_out_block_filled(&mut self) {
        let Transfer::PacketDataOut {
            cdb,
            expected,
            byte_limit,
            mut received,
        } = std::mem::replace(&mut self.transfer, Transfer::None)
        else {
            return;
        };
        // Recompute this block's real (unpadded) length the same way it was
        // originally sized, so the pad byte `pad_to_even` may have appended
        // to `buf` (only ever the last byte) is not folded into the payload.
        let chunk = (expected - received.len()).min(byte_limit as usize);
        received.extend_from_slice(&self.buf[..chunk]);
        if received.len() >= expected {
            let scsi_status = self
                .atapi_drive()
                .map(|d| d.complete_out(&cdb, &received))
                .unwrap_or(crate::scsi::CHECK_CONDITION);
            self.packet_finish_no_data(scsi_status);
            return;
        }
        let next_chunk = (expected - received.len()).min(byte_limit as usize);
        self.buf = Self::pad_to_even(vec![0u8; next_chunk]);
        self.buf_pos = 0;
        self.set_packet_byte_count(next_chunk);
        self.transfer = Transfer::PacketDataOut {
            cdb,
            expected,
            byte_limit,
            received,
        };
        self.status = ST_DRDY | ST_DSC | ST_DRQ;
        // No interrupt for a mid-transfer block, matching WRITE SECTORS.
    }

    // ----- addressing -------------------------------------------------------

    /// Current LBA from the task file (LBA28 or CHS translation).
    fn current_lba(&mut self) -> Option<u64> {
        let lba_mode = self.drive_head & DH_LBA != 0;
        let head = u64::from(self.drive_head & 0x0F);
        let sector = u64::from(self.sector_number);
        let slot = self.selected();
        let cyl = (u64::from(self.cyl_high[slot]) << 8) | u64::from(self.cyl_low[slot]);
        let drive = self.drive()?;
        if lba_mode {
            Some((head << 24) | (cyl << 8) | sector)
        } else {
            if sector == 0 {
                return None;
            }
            let heads = u64::from(drive.heads);
            let spt = u64::from(drive.spt);
            Some((cyl * heads + head) * spt + (sector - 1))
        }
    }

    /// Advance the task-file position by one sector, as real drives do, so
    /// software can resume after a partial transfer.
    fn advance_lba(&mut self) {
        // The device advancing its position writes only its own register
        // file, so the cylinder updates below stay in the selected slot.
        let slot = self.selected();
        if self.drive_head & DH_LBA != 0 {
            let lba = ((u32::from(self.drive_head & 0x0F) << 24)
                | (u32::from(self.cyl_high[slot]) << 16)
                | (u32::from(self.cyl_low[slot]) << 8)
                | u32::from(self.sector_number))
            .wrapping_add(1);
            self.sector_number = (lba & 0xFF) as u8;
            self.cyl_low[slot] = ((lba >> 8) & 0xFF) as u8;
            self.cyl_high[slot] = ((lba >> 16) & 0xFF) as u8;
            self.drive_head = (self.drive_head & 0xF0) | ((lba >> 24) & 0x0F) as u8;
            return;
        }
        let (heads, spt) = match self.drive() {
            Some(d) => (d.heads, d.spt),
            None => return,
        };
        if self.sector_number < spt {
            self.sector_number += 1;
            return;
        }
        self.sector_number = 1;
        let head = self.drive_head & 0x0F;
        if head + 1 < heads {
            self.drive_head = (self.drive_head & 0xF0) | (head + 1);
            return;
        }
        self.drive_head &= 0xF0;
        let cyl =
            ((u16::from(self.cyl_high[slot]) << 8) | u16::from(self.cyl_low[slot])).wrapping_add(1);
        self.cyl_low[slot] = (cyl & 0xFF) as u8;
        self.cyl_high[slot] = (cyl >> 8) as u8;
    }

    fn fill_read_buffer(&mut self, sectors: u32) -> Result<(), ()> {
        self.buf.clear();
        self.buf_pos = 0;
        for _ in 0..sectors {
            let Some(lba) = self.current_lba() else {
                self.command_error(ERR_IDNF);
                return Err(());
            };
            let total = self.drive().map(|d| d.disk.total_sectors()).unwrap_or(0);
            if lba >= total {
                self.command_error(ERR_IDNF);
                return Err(());
            }
            let mut sector = [0u8; SECTOR_SIZE];
            let res = self
                .drive()
                .map(|d| d.disk.read_sector(lba, &mut sector))
                .unwrap_or_else(|| Err(std::io::ErrorKind::NotFound.into()));
            if let Err(e) = res {
                log::warn!("IDE read lba {lba}: {e}");
                self.command_error(ata_error_bits(&e));
                return Err(());
            }
            self.buf.extend_from_slice(&sector);
            self.advance_lba();
        }
        Ok(())
    }

    fn commit_write_buffer(&mut self) -> Result<(), ()> {
        let sectors = self.buf.len() / SECTOR_SIZE;
        // `current_lba`/`advance_lba` always move in a contiguous run of
        // exactly `sectors` logical sectors starting here, in both LBA
        // and CHS mode (CHS mode's own cylinder/head/sector rollover
        // matches `current_lba`'s linearization exactly) -- so the whole
        // WRITE MULTIPLE/WRITE SECTOR(S) request is committed as one
        // `write_sectors` call instead of one `write_sector` per sector,
        // letting `disk.fault.set`'s `tear {at: "sector"}` actually
        // truncate at the Nth sector of a multi-sector request rather
        // than only ever seeing a single sector at a time. Checked
        // up front (not per sector, as the loop this replaces did):
        // `write_sectors` commits the whole request as one operation, so
        // it cannot partially commit a request that runs out of range
        // partway through the way the old per-sector loop could.
        let Some(base_lba) = self.current_lba() else {
            self.command_error(ERR_IDNF);
            return Err(());
        };
        let total = self.drive().map(|d| d.disk.total_sectors()).unwrap_or(0);
        if base_lba
            .checked_add(sectors as u64)
            .is_none_or(|end| end > total)
        {
            self.command_error(ERR_IDNF);
            return Err(());
        }
        // Copied out first: `self.drive()`'s `&mut self` borrow would
        // otherwise conflict with reading `self.buf` from inside the
        // closure below.
        let payload = self.buf[..sectors * SECTOR_SIZE].to_vec();
        let res = self
            .drive()
            .map(|d| d.disk.write_sectors(base_lba, &payload))
            .unwrap_or_else(|| Err(std::io::ErrorKind::NotFound.into()));
        if let Err(e) = res {
            log::warn!("IDE write lba {base_lba}: {e}");
            self.command_error(ata_error_bits(&e));
            return Err(());
        }
        for _ in 0..sectors {
            self.advance_lba();
        }
        Ok(())
    }

    /// SEEK, IDLE / STANDBY (immediate or with a timer) and CHECK POWER MODE
    /// on a timed drive.
    fn power_or_seek_command(&mut self, cmd: u8) {
        // The standby timer in the sector count: 1-240 in 5 s units,
        // 241-251 in 30 min units, 0 disables it.
        let timer_ms = match self.sector_count {
            0 => None,
            n @ 1..=240 => Some(u64::from(n) * 5000),
            n @ 241..=251 => Some(u64::from(n - 240) * 30 * 60_000),
            252 => Some(21 * 60_000),
            255 => Some(21 * 60_000 + 15_000),
            _ => Some(8 * 3_600_000),
        };
        let lba = self.current_lba();
        let mechanics = self.mechanics().expect("timed drive");
        let due = match cmd {
            0x70 => match lba {
                Some(lba) => mechanics.seek_to(lba),
                None => {
                    self.command_error(ERR_IDNF);
                    return;
                }
            },
            // STANDBY IMMEDIATE / STANDBY: the spindle stops now.
            0xE0 | 0x94 | 0xE2 | 0x96 => {
                if matches!(cmd, 0xE2 | 0x96) {
                    mechanics.set_standby_timer(timer_ms);
                }
                let due = mechanics.overhead();
                mechanics.enter_standby();
                due
            }
            // IDLE IMMEDIATE / IDLE: spin up if stopped.
            0xE1 | 0x95 | 0xE3 | 0x97 => {
                if matches!(cmd, 0xE3 | 0x97) {
                    mechanics.set_standby_timer(timer_ms);
                }
                mechanics.leave_standby().max(mechanics.overhead())
            }
            // CHECK POWER MODE: 0x00 in the sector count while stopped,
            // 0xFF while spinning (active or idle).
            _ => {
                let stopped = mechanics.spun_down();
                let due = mechanics.now();
                self.sector_count = if stopped { 0x00 } else { 0xFF };
                due
            }
        };
        self.schedule(due, PendingStep::Complete);
    }

    /// Finish a command that needs neither spindle nor heads: after the
    /// controller's overhead on a timed drive (a stopped drive is not
    /// started for it), at once on an untimed one.
    fn complete_after_overhead(&mut self) {
        match self.mechanics().map(|m| m.controller_overhead()) {
            Some(due) => self.schedule(due, PendingStep::Complete),
            None => {
                self.status = ST_DRDY | ST_DSC;
                self.raise_irq();
            }
        }
    }

    fn command_error(&mut self, error_bits: u8) {
        self.error = error_bits;
        self.status = ST_DRDY | ST_DSC | ST_ERR;
        self.transfer = Transfer::None;
        self.buf.clear();
        self.buf_pos = 0;
        self.raise_irq();
    }

    // ----- command dispatch --------------------------------------------------

    fn command(&mut self, cmd: u8) {
        if crate::envcfg::flag("COPPERLINE_DIAG_GAYLE") {
            let lba = self.drive_head & DH_LBA != 0;
            log::info!(
                "ide cmd {cmd:#04X} drv={} lba={} chs/lba=({:02X} {:02X} {:02X} {:02X}) n={}",
                self.selected(),
                lba,
                self.drive_head & 0x0F,
                self.cyl_high[self.selected()],
                self.cyl_low[self.selected()],
                self.sector_number,
                self.sector_count
            );
        }
        if self.pending.is_some() || self.mechanics().is_some_and(|m| m.spinning_up()) {
            // A drive ignores the command register while BSY is set.
            log::debug!("ide: command {cmd:#04X} written while BSY; ignored");
            return;
        }
        self.clear_irq();
        if cmd == 0x90 && self.drives.iter().any(Option::is_some) {
            // EXECUTE DEVICE DIAGNOSTIC goes to every device on the cable,
            // whichever is selected. They are left as after a reset, with
            // their signatures and device 0 selected; code 0x01 in the error
            // register says that they passed. Without a device 0 the host
            // reads an empty slot until it selects device 1.
            self.soft_reset();
            self.sector_count = 0x01;
            self.sector_number = 0x01;
            self.drive_head = 0;
            self.raise_irq();
            return;
        }
        if self.drives[self.selected()].is_none() {
            // Every command addressed to an absent device fails with
            // command-aborted and raises the completion interrupt, so the
            // host's probe finishes promptly (matches WinUAE; the ROM's
            // INITIALIZE DEVICE PARAMETERS arrives with the DEV bit set
            // and must complete one way or the other).
            self.command_error(ERR_ABRT);
            return;
        }
        self.error = 0;
        self.status = ST_DRDY | ST_DSC;
        self.activity = true;
        let count = if self.sector_count == 0 {
            256u32
        } else {
            u32::from(self.sector_count)
        };
        match cmd {
            // IDENTIFY DEVICE: plain-ATA only. A real ATAPI drive aborts
            // this (it answers 0xA1 instead), which is how a host driver
            // tells "no drive" from "wrong IDENTIFY for a PACKET device".
            0xEC => {
                if self.selected_is_atapi() {
                    self.atapi_type_mismatch_abort();
                    return;
                }
                self.buf = self.drive().map(|d| d.identify_block()).unwrap_or_default();
                self.buf_pos = 0;
                self.transfer = Transfer::PioIn {
                    remaining: 0,
                    block: 1,
                };
                match self.mechanics().map(|m| m.controller_overhead()) {
                    Some(due) => self.schedule(due, PendingStep::DataReady),
                    None => {
                        self.status = ST_DRDY | ST_DSC | ST_DRQ;
                        self.raise_irq();
                    }
                }
            }
            // IDENTIFY PACKET DEVICE: the ATAPI counterpart of 0xEC, and
            // likewise aborts against the wrong device type.
            0xA1 => {
                if !self.selected_is_atapi() {
                    self.command_error(ERR_ABRT);
                    return;
                }
                self.buf = AtapiDrive::identify_packet_block();
                self.buf_pos = 0;
                self.transfer = Transfer::PioIn {
                    remaining: 0,
                    block: 1,
                };
                self.status = ST_DRDY | ST_DSC | ST_DRQ;
                self.raise_irq();
            }
            // PACKET: hand a 12-byte SCSI command packet to the ATAPI
            // drive's command engine. cyl_low/cyl_high (an ordinary
            // register outside PACKET protocol) is repurposed by the host
            // to set the byte-count-limit for the data phase that follows.
            0xA0 => {
                if !self.selected_is_atapi() {
                    self.command_error(ERR_ABRT);
                    return;
                }
                let slot = self.selected();
                let raw_limit =
                    u16::from(self.cyl_low[slot]) | (u16::from(self.cyl_high[slot]) << 8);
                // 0 conventionally means "no limit"; rather than model an
                // unbounded transfer, clamp to a large default.
                self.packet_byte_limit = if raw_limit == 0 { 0xFFFE } else { raw_limit };
                self.buf = vec![0u8; 12];
                self.buf_pos = 0;
                self.transfer = Transfer::PacketCmd;
                self.status = ST_DRDY | ST_DSC | ST_DRQ;
                // Command-phase DRQ does not interrupt: the host polls
                // status for it, the same convention as WRITE SECTORS'
                // first block.
                self.set_interrupt_reason(true, false); // C/D=1, I/O=0
            }
            // DEVICE RESET: ATAPI-only per ATA-4 (a plain-ATA slot has no
            // such command and aborts it, like every other type-specific
            // command above). Narrower than a full soft reset -- it only
            // resets the selected drive's register file and re-asserts its
            // signature. Because this arm now only runs when the *selected*
            // drive is ATAPI, and only one drive can be mid-PACKET-transfer
            // at a time, buf/transfer here always belongs to the drive being
            // reset -- so this is also the driver's real recovery path out
            // of a wedged PACKET data phase (see the zero-length DataIn/
            // DataOut handling above for the case that no longer wedges).
            0x08 => {
                if !self.selected_is_atapi() {
                    // Not a mismatch in the "ATA command against ATAPI"
                    // sense (there's no ATAPI drive to post sense on) --
                    // just DEVICE RESET being invalid against a disk slot.
                    self.command_error(ERR_ABRT);
                    return;
                }
                self.error = 0x01;
                self.sector_count = 0x01;
                self.sector_number = 0x01;
                // DEVICE RESET addresses one device; only its slot's
                // signature is re-stamped.
                let slot = self.selected();
                self.stamp_signature(slot);
                self.transfer = Transfer::None;
                self.buf.clear();
                self.buf_pos = 0;
                self.status = ST_DRDY | ST_DSC;
                // Real DEVICE RESET does not raise a completion interrupt.
            }
            // READ SECTORS (with/without retry) and READ MULTIPLE.
            0x20 | 0x21 | 0xC4 => {
                if self.selected_is_atapi() {
                    self.atapi_type_mismatch_abort();
                    return;
                }
                let block = if cmd == 0xC4 {
                    let m = self.drive().map(|d| d.multiple).unwrap_or(0);
                    if m == 0 {
                        self.command_error(ERR_ABRT);
                        return;
                    }
                    u32::from(m)
                } else {
                    1
                };
                let chunk = count.min(block);
                self.transfer = Transfer::PioIn {
                    remaining: count - chunk,
                    block,
                };
                // A timed drive plans the whole command now: every sector's
                // ready time, from which each DRQ block is offered. Sectors
                // past the end of the disk are not planned; reaching them
                // fails the command as on an untimed drive.
                self.read_ready.clear();
                self.read_next = 0;
                let start = self.current_lba();
                let total = self.drive().map(|d| d.disk.total_sectors()).unwrap_or(0);
                if let (Some(lba), true) = (start, self.mechanics().is_some()) {
                    if lba < total {
                        let planned = u64::from(count).min(total - lba) as u32;
                        self.read_ready = self.mechanics().expect("timed drive").read(lba, planned);
                    }
                }
                self.offer_read_block(chunk);
            }
            // WRITE SECTORS (with/without retry) and WRITE MULTIPLE.
            0x30 | 0x31 | 0xC5 => {
                if self.selected_is_atapi() {
                    self.atapi_type_mismatch_abort();
                    return;
                }
                let block = if cmd == 0xC5 {
                    let m = self.drive().map(|d| d.multiple).unwrap_or(0);
                    if m == 0 {
                        self.command_error(ERR_ABRT);
                        return;
                    }
                    u32::from(m)
                } else {
                    1
                };
                let chunk = count.min(block);
                self.buf.clear();
                self.buf_pos = 0;
                self.transfer = Transfer::PioOut {
                    remaining: count - chunk,
                    block,
                };
                // A timed drive offers the first block once its buffer has
                // room -- a write cache still flushing an earlier command can
                // be holding it.
                let lba = self.current_lba();
                let room = self.mechanics().map(|mechanics| {
                    if let Some(lba) = lba {
                        mechanics.begin_write(lba);
                    }
                    mechanics.write_room_at(chunk)
                });
                if let Some(room) = room {
                    self.schedule(room, PendingStep::FirstWriteBlock { chunk });
                    return;
                }
                // First DRQ block is ready without an interrupt (ATA PIO out).
                self.buf.resize(chunk as usize * SECTOR_SIZE, 0);
                self.status = ST_DRDY | ST_DSC | ST_DRQ;
            }
            // SET MULTIPLE MODE
            0xC6 => {
                if self.selected_is_atapi() {
                    self.atapi_type_mismatch_abort();
                    return;
                }
                let requested = self.sector_count;
                let ok =
                    requested <= MAX_MULTIPLE && (requested == 0 || requested.is_power_of_two());
                if let (true, Some(drive)) = (ok, self.drive()) {
                    drive.multiple = requested;
                    self.complete_after_overhead();
                } else {
                    self.command_error(ERR_ABRT);
                }
            }
            // INITIALIZE DEVICE PARAMETERS: set current CHS translation.
            // A zero sector count is invalid and aborts, as on real drives.
            0x91 => {
                let heads = (self.drive_head & 0x0F) + 1;
                let spt = self.sector_count;
                if self.selected_is_atapi() {
                    self.atapi_type_mismatch_abort();
                    return;
                }
                if spt == 0 {
                    self.command_error(ERR_ABRT);
                    return;
                }
                if let Some(drive) = self.drive() {
                    drive.heads = heads;
                    drive.spt = spt;
                    let total = drive.disk.total_sectors();
                    drive.cylinders =
                        (total / (u64::from(heads) * u64::from(spt)).max(1)).clamp(1, 65535) as u16;
                }
                self.complete_after_overhead();
            }
            // RECALIBRATE: a timed drive seeks back to cylinder 0.
            0x10..=0x1F => {
                if self.selected_is_atapi() {
                    self.atapi_type_mismatch_abort();
                    return;
                }
                match self.mechanics().map(|m| m.seek_to(0)) {
                    Some(due) => self.schedule(due, PendingStep::Complete),
                    None => {
                        self.status = ST_DRDY | ST_DSC;
                        self.raise_irq();
                    }
                }
            }
            // SEEK and the power-management commands, on a timed drive (an
            // instant drive has no spindle or actuator to manage and keeps
            // aborting them). The ATA-1 opcodes 0x94-0x98 are the older
            // spellings of 0xE0-0xE5.
            0x70 | 0xE0..=0xE3 | 0xE5 | 0x94..=0x98
                if self.mechanics().is_some() && !self.selected_is_atapi() =>
            {
                self.power_or_seek_command(cmd);
            }
            // NOP: per ATA-2 always aborts.
            0x00 => self.command_error(ERR_ABRT),
            _ => {
                log::warn!("IDE: unimplemented command {cmd:#04X}");
                self.command_error(ERR_ABRT);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scsi::GOOD;
    use std::path::PathBuf;

    fn rand_suffix() -> u64 {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        NEXT.fetch_add(1, Ordering::Relaxed)
    }

    /// A bare-ISO fixture of `sectors` 2048-byte data sectors, sector `n`
    /// filled with byte value `n` (truncated to u8) -- enough to tell
    /// sectors apart in a READ(10) test without needing a real filesystem.
    fn temp_cd_image(sectors: u32) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "copperline-ata-test-{}-{}.iso",
            std::process::id(),
            rand_suffix()
        ));
        let mut data = vec![0u8; sectors as usize * 2048];
        for s in 0..sectors {
            data[(s as usize) * 2048..(s as usize + 1) * 2048].fill(s as u8);
        }
        std::fs::write(&path, &data).unwrap();
        path
    }

    fn temp_disk_image(sectors: u64) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "copperline-ata-test-{}-{}.hdf",
            std::process::id(),
            rand_suffix()
        ));
        std::fs::write(&path, vec![0u8; (sectors * SECTOR_SIZE as u64) as usize]).unwrap();
        path
    }

    fn atapi_bus(sectors: u32) -> (AtaBus, PathBuf) {
        let path = temp_cd_image(sectors);
        let mut bus = AtaBus::new();
        bus.attach_drive(0, AtapiDrive::open(&path).unwrap());
        (bus, path)
    }

    /// Issue PACKET (0xA0) with `byte_limit` and clock `cdb` in through the
    /// data port, exactly as a real driver would.
    fn issue_packet(bus: &mut AtaBus, cdb: &[u8; 12], byte_limit: u16) {
        bus.write_reg(Some(IdeReg::CylLow), 2, u32::from(byte_limit & 0xFF));
        bus.write_reg(Some(IdeReg::CylHigh), 2, u32::from(byte_limit >> 8));
        bus.command(0xA0);
        assert_eq!(bus.status & ST_ERR, 0, "PACKET issue aborted");
        assert_ne!(bus.status & ST_DRQ, 0, "PACKET issue did not assert DRQ");
        for word in cdb.chunks(2) {
            let w = (u16::from(word[0]) << 8) | u16::from(word[1]);
            bus.data_write_word(w);
        }
    }

    /// Drain a PACKET data-in phase to the end (the final status phase),
    /// reassembling the real (unpadded) bytes from each DRQ block.
    fn packet_read_data(bus: &mut AtaBus) -> Vec<u8> {
        let mut out = Vec::new();
        while matches!(bus.transfer, Transfer::PacketDataIn { .. }) {
            let count = (bus.read_reg(Some(IdeReg::CylLow), 1)
                | (bus.read_reg(Some(IdeReg::CylHigh), 1) << 8)) as usize;
            let words = count.div_ceil(2);
            let mut block = Vec::with_capacity(words * 2);
            for _ in 0..words {
                let w = bus.data_read_word();
                block.push((w >> 8) as u8);
                block.push((w & 0xFF) as u8);
            }
            block.truncate(count);
            out.extend_from_slice(&block);
        }
        out
    }

    fn inquiry_cdb() -> [u8; 12] {
        let mut cdb = [0u8; 12];
        cdb[0] = 0x12; // INQUIRY
        cdb[4] = 36; // allocation length
        cdb
    }

    fn read10_cdb(lba: u32, count: u16) -> [u8; 12] {
        let mut cdb = [0u8; 12];
        cdb[0] = 0x28; // READ(10)
        cdb[2..6].copy_from_slice(&lba.to_be_bytes());
        cdb[7..9].copy_from_slice(&count.to_be_bytes());
        cdb
    }

    fn request_sense_cdb() -> [u8; 12] {
        let mut cdb = [0u8; 12];
        cdb[0] = 0x03; // REQUEST SENSE
        cdb[4] = 18; // allocation length
        cdb
    }

    #[test]
    fn identify_packet_device_answers_only_the_atapi_slot() {
        let (mut bus, _path) = atapi_bus(2);
        bus.command(0xA1);
        assert_eq!(bus.status & ST_ERR, 0);
        assert_ne!(bus.status & ST_DRQ, 0);
        // The data port returns each ATA word byte-swapped (the Amiga IDE
        // port's wiring, see `IdeDrive::identify_block`'s doc comment); undo
        // it to check the ATA-defined value.
        let word0 = bus.data_read_word().swap_bytes();
        assert_eq!(word0 & 0x8000, 0x8000, "bit 15 (ATAPI) must be set");
        assert_eq!(word0, 0x85C0);

        // The same command against a plain disk slot aborts.
        let disk_path = temp_disk_image(64);
        let mut disk_bus = AtaBus::new();
        disk_bus.attach_drive(
            0,
            IdeDrive::open(&disk_path, 0, None, 0, crate::diskimage::FileSystem::FFS).unwrap(),
        );
        disk_bus.command(0xA1);
        assert_ne!(disk_bus.status & ST_ERR, 0);
        assert_eq!(disk_bus.error, ERR_ABRT);
    }

    #[test]
    fn identify_device_aborts_against_an_atapi_slot() {
        let (mut bus, _path) = atapi_bus(2);
        bus.command(0xEC);
        assert_ne!(bus.status & ST_ERR, 0);
        assert_eq!(bus.error, ERR_ABRT);
    }

    #[test]
    fn atapi_signature_appears_only_on_the_atapi_slot() {
        let (mut bus, _path) = atapi_bus(2);
        bus.reset();
        assert_eq!(bus.sector_count, 0x01);
        assert_eq!(bus.sector_number, 0x01);
        assert_eq!(bus.read_reg(Some(IdeReg::CylLow), 1), 0x14);
        assert_eq!(bus.read_reg(Some(IdeReg::CylHigh), 1), 0xEB);

        let disk_path = temp_disk_image(64);
        let mut disk_bus = AtaBus::new();
        disk_bus.attach_drive(
            0,
            IdeDrive::open(&disk_path, 0, None, 0, crate::diskimage::FileSystem::FFS).unwrap(),
        );
        disk_bus.reset();
        assert_eq!(disk_bus.read_reg(Some(IdeReg::CylLow), 1), 0);
        assert_eq!(disk_bus.read_reg(Some(IdeReg::CylHigh), 1), 0);
    }

    /// A mixed bus reselected from the disk slot to the ATAPI slot (no reset
    /// in between) must show the ATAPI signature -- each device keeps its
    /// own post-reset registers, and device-select picks which pair the
    /// host reads back.
    #[test]
    fn each_slot_keeps_its_own_signature_across_reselection() {
        let disk_path = temp_disk_image(64);
        let cd_path = temp_cd_image(2);
        let mut bus = AtaBus::new();
        bus.attach_drive(
            0,
            IdeDrive::open(&disk_path, 0, None, 0, crate::diskimage::FileSystem::FFS).unwrap(),
        );
        bus.attach_drive(1, AtapiDrive::open(&cd_path).unwrap());
        bus.reset();

        // Select the disk slot: plain-ATA signature.
        bus.write_reg(Some(IdeReg::DriveHead), 1, 0);
        assert_eq!(bus.read_reg(Some(IdeReg::CylLow), 1), 0);
        assert_eq!(bus.read_reg(Some(IdeReg::CylHigh), 1), 0);

        // Select the ATAPI slot, with no intervening reset: its slot still
        // holds the signature stamped at reset.
        bus.write_reg(Some(IdeReg::DriveHead), 1, u32::from(DH_DRV));
        assert_eq!(bus.read_reg(Some(IdeReg::CylLow), 1), 0x14);
        assert_eq!(bus.read_reg(Some(IdeReg::CylHigh), 1), 0xEB);

        // And back to the disk slot: still zeros, not the ATAPI pair.
        bus.write_reg(Some(IdeReg::DriveHead), 1, 0);
        assert_eq!(bus.read_reg(Some(IdeReg::CylLow), 1), 0);
        assert_eq!(bus.read_reg(Some(IdeReg::CylHigh), 1), 0);
    }

    /// EXECUTE DEVICE DIAGNOSTIC is for the whole cable: devices in either
    /// slot pass and leave their signatures whichever slot is selected, even
    /// an empty one, and it aborts only when there is nothing on the cable.
    /// It leaves device 0 selected, so a cable with device 1 alone reads as
    /// an empty slot does until the host selects device 1.
    #[test]
    fn a_diagnostic_passes_on_a_cable_with_any_device() {
        let cd_path = temp_cd_image(2);
        for (slot, selected) in [(0, 0), (0, DH_DRV), (1, 0), (1, DH_DRV)] {
            let mut bus = AtaBus::new();
            bus.attach_drive(slot, AtapiDrive::open(&cd_path).unwrap());
            bus.write_reg(Some(IdeReg::CylLow), 1, 0x55);
            bus.write_reg(Some(IdeReg::DriveHead), 1, u32::from(selected));
            bus.write_reg(Some(IdeReg::StatusCommand), 1, 0x90);
            assert!(bus.irq_level());
            assert_eq!(bus.selected(), 0);
            if slot == 1 {
                assert_eq!(bus.read_reg(Some(IdeReg::ErrorFeature), 1), 0);
                assert_eq!(bus.read_reg(Some(IdeReg::CylLow), 1), 0);
                assert_eq!(bus.read_reg(Some(IdeReg::CylHigh), 1), 0);
                assert_eq!(bus.read_reg(Some(IdeReg::StatusCommand), 1), 0x01);
                bus.write_reg(Some(IdeReg::DriveHead), 1, u32::from(DH_DRV));
            }
            assert_eq!(bus.read_reg(Some(IdeReg::ErrorFeature), 1), 0x01);
            assert_eq!(bus.read_reg(Some(IdeReg::CylLow), 1), 0x14);
            assert_eq!(bus.read_reg(Some(IdeReg::CylHigh), 1), 0xEB);
            let status = bus.read_reg(Some(IdeReg::StatusCommand), 1) as u8;
            assert_eq!(status, ST_DRDY | ST_DSC);
        }
        let mut empty = AtaBus::new();
        empty.write_reg(Some(IdeReg::StatusCommand), 1, 0x90);
        assert_ne!(empty.status & ST_ERR, 0);
        std::fs::remove_file(&cd_path).ok();
    }

    /// Host-written cylinder registers survive a drive-select write:
    /// task-file writes broadcast to both devices, and the signature is
    /// placed only by a reset, never by device-select. KS3.1's scsi.device
    /// programs the cylinder address before drive/head, so a select that
    /// rewrote the registers sent every disk read to cylinder 0 -- the
    /// synthesized RDB cylinder -- and the mounted partition came up
    /// "Not a DOS disk".
    #[test]
    fn host_written_cylinder_registers_survive_drive_select() {
        let disk_path = temp_disk_image(64);
        let cd_path = temp_cd_image(2);
        let mut bus = AtaBus::new();
        bus.attach_drive(
            0,
            IdeDrive::open(&disk_path, 0, None, 0, crate::diskimage::FileSystem::FFS).unwrap(),
        );
        bus.attach_drive(1, AtapiDrive::open(&cd_path).unwrap());
        bus.reset();

        bus.write_reg(Some(IdeReg::CylLow), 1, 0x34);
        bus.write_reg(Some(IdeReg::CylHigh), 1, 0x12);
        bus.write_reg(Some(IdeReg::DriveHead), 1, u32::from(DH_LBA));
        assert_eq!(bus.read_reg(Some(IdeReg::CylLow), 1), 0x34);
        assert_eq!(bus.read_reg(Some(IdeReg::CylHigh), 1), 0x12);

        // The write reached the other device too (broadcast), so selecting
        // it shows the same value -- the signature returns only at reset.
        bus.write_reg(Some(IdeReg::DriveHead), 1, u32::from(DH_DRV));
        assert_eq!(bus.read_reg(Some(IdeReg::CylLow), 1), 0x34);
        assert_eq!(bus.read_reg(Some(IdeReg::CylHigh), 1), 0x12);
        bus.reset();
        bus.write_reg(Some(IdeReg::DriveHead), 1, u32::from(DH_DRV));
        assert_eq!(bus.read_reg(Some(IdeReg::CylLow), 1), 0x14);
        assert_eq!(bus.read_reg(Some(IdeReg::CylHigh), 1), 0xEB);
    }

    #[test]
    fn packet_inquiry_matches_a_direct_scsi_call() {
        let (mut bus, path) = atapi_bus(2);
        let cdb = inquiry_cdb();
        issue_packet(&mut bus, &cdb, 0xFFFE);
        let got = packet_read_data(&mut bus);
        assert_eq!(bus.status & ST_DRQ, 0);
        assert_eq!(bus.status & ST_ERR, 0);

        let mut direct = crate::scsi::ScsiCdRom::open(&path).unwrap();
        let (exec, status) = direct.execute(&cdb, 0);
        assert_eq!(status, GOOD);
        let crate::scsi::ScsiExec::DataIn(expected) = exec else {
            panic!("INQUIRY did not return DataIn");
        };
        assert_eq!(got, expected);
    }

    #[test]
    fn packet_read10_chunks_across_byte_count_limit() {
        let (mut bus, path) = atapi_bus(8);
        let cdb = read10_cdb(0, 4);
        // A byte-count-limit smaller than the read forces several DRQ
        // blocks: 4 sectors * 2048 bytes = 8192, limited to 512-byte chunks.
        issue_packet(&mut bus, &cdb, 512);
        let got = packet_read_data(&mut bus);

        let mut direct = crate::scsi::ScsiCdRom::open(&path).unwrap();
        let (exec, status) = direct.execute(&cdb, 0);
        assert_eq!(status, GOOD);
        let crate::scsi::ScsiExec::DataIn(expected) = exec else {
            panic!("READ(10) did not return DataIn");
        };
        assert_eq!(got.len(), 4 * 2048);
        assert_eq!(got, expected);
    }

    #[test]
    fn packet_error_path_reports_sense_key_and_request_sense_agrees() {
        let (mut bus, _path) = atapi_bus(2);
        // An unsupported opcode: CHECK CONDITION / ILLEGAL REQUEST.
        let mut bad_cdb = [0u8; 12];
        bad_cdb[0] = 0xFF;
        issue_packet(&mut bus, &bad_cdb, 0xFFFE);
        assert_ne!(bus.status & ST_ERR, 0);
        assert_eq!(bus.status & ST_DRQ, 0);
        let sense_key = bus.error >> 4;
        assert_eq!(sense_key, crate::scsi::SK_ILLEGAL_REQUEST);

        // REQUEST SENSE afterwards reports (and matches) the same key.
        let sense_cdb = request_sense_cdb();
        issue_packet(&mut bus, &sense_cdb, 0xFFFE);
        let sense = packet_read_data(&mut bus);
        assert_eq!(sense[2] & 0x0F, sense_key);
    }

    /// Swap the ATAPI drive's disc for itself and run the tray, leaving a
    /// medium-change unit attention pending.
    fn change_medium(bus: &mut AtaBus, path: &Path) {
        let image = crate::cdrom::CdImage::load(path).unwrap();
        let cd = bus.first_atapi_mut().unwrap();
        cd.swap_disc(image, path);
        cd.tick(
            crate::chipset::paula::PAULA_CLOCK_HZ + 1,
            &mut crate::chipset::paula::CdAudioRing::default(),
        );
    }

    fn request_sense(bus: &mut AtaBus) -> (u8, u8) {
        issue_packet(bus, &request_sense_cdb(), 0xFFFE);
        let sense = packet_read_data(bus);
        (sense[2] & 0x0F, sense[12])
    }

    /// SFF-8020 9.6: only REQUEST SENSE clears a unit attention.
    #[test]
    fn unit_attention_persists_until_request_sense() {
        use crate::scsi::{ASC_MEDIUM_MAY_HAVE_CHANGED, SK_UNIT_ATTENTION};
        let (mut bus, path) = atapi_bus(2);
        change_medium(&mut bus, &path);
        let mut inquiry = [0u8; 12];
        inquiry[0] = 0x12;
        inquiry[4] = 36;

        for cdb in [[0u8; 12], [0u8; 12], read10_cdb(0, 1)] {
            issue_packet(&mut bus, &cdb, 0xFFFE);
            assert_ne!(bus.status & ST_ERR, 0, "op {:#04X}", cdb[0]);
            assert_eq!(bus.error >> 4, SK_UNIT_ATTENTION);
            // INQUIRY executes, and does not clear the condition either.
            issue_packet(&mut bus, &inquiry, 0xFFFE);
            assert_eq!(packet_read_data(&mut bus).len(), 36);
            assert_eq!(bus.status & ST_ERR, 0);
        }

        assert_eq!(
            request_sense(&mut bus),
            (SK_UNIT_ATTENTION, ASC_MEDIUM_MAY_HAVE_CHANGED)
        );
        assert_eq!(request_sense(&mut bus), (0, 0));
        issue_packet(&mut bus, &[0u8; 12], 0xFFFE);
        assert_eq!(bus.status & ST_ERR, 0);
    }

    #[test]
    fn request_sense_collects_an_unreported_unit_attention() {
        use crate::scsi::{ASC_MEDIUM_MAY_HAVE_CHANGED, SK_UNIT_ATTENTION};
        let (mut bus, path) = atapi_bus(2);
        change_medium(&mut bus, &path);
        assert_eq!(
            request_sense(&mut bus),
            (SK_UNIT_ATTENTION, ASC_MEDIUM_MAY_HAVE_CHANGED)
        );
        issue_packet(&mut bus, &[0u8; 12], 0xFFFE);
        assert_eq!(bus.status & ST_ERR, 0);
    }

    #[test]
    fn earlier_sense_data_is_collected_before_a_unit_attention() {
        use crate::scsi::{SK_ILLEGAL_REQUEST, SK_UNIT_ATTENTION};
        let (mut bus, path) = atapi_bus(2);
        let mut bad_cdb = [0u8; 12];
        bad_cdb[0] = 0xFF;
        issue_packet(&mut bus, &bad_cdb, 0xFFFE);
        change_medium(&mut bus, &path);
        assert_eq!(request_sense(&mut bus).0, SK_ILLEGAL_REQUEST);
        assert_eq!(request_sense(&mut bus).0, SK_UNIT_ATTENTION);
    }

    #[test]
    fn mixed_bus_routes_commands_to_the_selected_slot_only() {
        let disk_path = temp_disk_image(64);
        let cd_path = temp_cd_image(2);
        let mut bus = AtaBus::new();
        bus.attach_drive(
            0,
            IdeDrive::open(&disk_path, 0, None, 0, crate::diskimage::FileSystem::FFS).unwrap(),
        );
        bus.attach_drive(1, AtapiDrive::open(&cd_path).unwrap());

        // Master (disk) selected: IDENTIFY DEVICE succeeds.
        bus.drive_head = 0;
        bus.command(0xEC);
        assert_eq!(bus.status & ST_ERR, 0);

        // Slave (ATAPI) selected: READ SECTORS aborts without touching the
        // disk slot, and the disk still answers correctly afterwards.
        bus.drive_head = DH_DRV;
        bus.sector_count = 1;
        bus.command(0x20);
        assert_ne!(bus.status & ST_ERR, 0);
        assert_eq!(bus.error, ERR_ABRT);

        bus.drive_head = 0;
        bus.command(0xEC);
        assert_eq!(bus.status & ST_ERR, 0, "disk slot must be unaffected");
    }

    /// A PACKET command with a legitimately empty response (INQUIRY with
    /// allocation length 0, a normal ATAPI idiom) must complete straight
    /// away rather than entering a DRQ data-in phase with an empty buffer --
    /// `data_read_word` can never clock an empty buffer to completion, so
    /// that path hangs the bus forever with DRQ asserted and no interrupt.
    #[test]
    fn packet_zero_length_data_in_completes_without_hanging() {
        let (mut bus, _path) = atapi_bus(2);
        let mut cdb = inquiry_cdb();
        cdb[4] = 0; // allocation length 0: a legitimate zero-byte response
        issue_packet(&mut bus, &cdb, 0xFFFE);
        assert_eq!(
            bus.transfer,
            Transfer::None,
            "must not enter a DRQ data-in phase with nothing to transfer"
        );
        assert_eq!(bus.status & ST_DRQ, 0, "DRQ must not stay asserted");
        assert_eq!(bus.status & ST_ERR, 0);
        assert!(bus.take_irq_edge(), "the completion interrupt must fire");
    }

    /// The data-out counterpart: MODE SELECT with a zero-length parameter
    /// list must likewise skip straight to the status phase instead of
    /// wedging on an empty `Transfer::PacketDataOut`.
    #[test]
    fn packet_zero_length_data_out_completes_without_hanging() {
        let (mut bus, _path) = atapi_bus(2);
        let mut cdb = [0u8; 12];
        cdb[0] = 0x15; // MODE SELECT(6)
        cdb[4] = 0; // parameter list length 0
        issue_packet(&mut bus, &cdb, 0xFFFE);
        assert_eq!(
            bus.transfer,
            Transfer::None,
            "must not enter a DRQ data-out phase with nothing to transfer"
        );
        assert_eq!(bus.status & ST_DRQ, 0, "DRQ must not stay asserted");
        assert_eq!(bus.status & ST_ERR, 0);
        assert!(bus.take_irq_edge(), "the completion interrupt must fire");
    }

    /// DEVICE RESET (0x08) is ATAPI-only per ATA-4: issuing it against a
    /// plain-ATA slot must abort, matching every other type-specific command.
    #[test]
    fn device_reset_aborts_against_a_plain_ata_slot() {
        let disk_path = temp_disk_image(64);
        let mut bus = AtaBus::new();
        bus.attach_drive(
            0,
            IdeDrive::open(&disk_path, 0, None, 0, crate::diskimage::FileSystem::FFS).unwrap(),
        );
        bus.command(0x08);
        assert_ne!(bus.status & ST_ERR, 0);
        assert_eq!(bus.error, ERR_ABRT);
    }

    /// DEVICE RESET against the ATAPI slot must cancel a hung PACKET
    /// transfer left mid-data-phase (DRQ asserted): this is the driver's
    /// real recovery path, complementary to the zero-length-phase fix above
    /// which stops the hang from happening in the first place for a
    /// well-behaved driver.
    #[test]
    fn device_reset_cancels_a_stuck_packet_transfer() {
        let (mut bus, _path) = atapi_bus(8);
        let cdb = read10_cdb(0, 4);
        issue_packet(&mut bus, &cdb, 512);
        assert!(matches!(bus.transfer, Transfer::PacketDataIn { .. }));
        assert_ne!(bus.status & ST_DRQ, 0, "mid-transfer DRQ must be asserted");

        bus.command(0x08);
        assert_eq!(bus.status & ST_ERR, 0, "DEVICE RESET itself must not abort");
        assert_eq!(bus.transfer, Transfer::None);
        assert_eq!(bus.status & ST_DRQ, 0);

        // A subsequent data-port access must do nothing, not replay stale
        // bytes from the cancelled transfer.
        assert_eq!(bus.data_read_word(), 0);
    }

    /// An ATA-only command aborted against the ATAPI slot must leave the
    /// ATAPI drive's sense data agreeing with the error register: ERR set
    /// with sense key 5 (ILLEGAL REQUEST), not "no sense" (key 0).
    #[test]
    fn ata_command_against_atapi_slot_leaves_matching_sense_data() {
        let (mut bus, _path) = atapi_bus(2);
        bus.sector_count = 1;
        bus.command(0x20); // READ SECTORS: ATA-only
        assert_ne!(bus.status & ST_ERR, 0);
        assert_eq!(bus.error, ERR_ABRT);

        let sense_cdb = request_sense_cdb();
        issue_packet(&mut bus, &sense_cdb, 0xFFFE);
        let sense = packet_read_data(&mut bus);
        assert_eq!(
            sense[2] & 0x0F,
            crate::scsi::SK_ILLEGAL_REQUEST,
            "REQUEST SENSE must agree with the ERR the driver just saw"
        );
    }

    /// Two lide drives on different channels must get distinct DHn names
    /// when both are bare-partition (non-RDB) hardfiles: the DOS device name
    /// a synthesized RDB advertises has to be unique across the whole board,
    /// not just within one channel, or a driver enumerating channel 1 finds
    /// the same DH0/DH1 names channel 0 already claimed.
    #[test]
    fn lide_drives_on_different_channels_get_unique_dh_names() {
        use crate::harddrive::SECTOR_SIZE as HD_SECTOR_SIZE;

        fn bare_partition_image(name: &str) -> PathBuf {
            const CYL_BYTES: usize = 16 * 32 * 512; // RDB_HEADS * RDB_SPT * SECTOR_SIZE
            let mut data = vec![0u8; CYL_BYTES];
            data[..4].copy_from_slice(b"DOS\x01"); // FFS boot block signature
            let path = std::env::temp_dir().join(format!(
                "copperline-ata-test-{}-{}-{name}",
                std::process::id(),
                rand_suffix()
            ));
            std::fs::write(&path, &data).unwrap();
            path
        }

        fn dh_name(drive: &mut IdeDrive) -> String {
            let mut sector = [0u8; HD_SECTOR_SIZE];
            drive.disk.read_sector(1, &mut sector).unwrap();
            assert_eq!(&sector[..4], b"PART");
            let len = sector[36] as usize;
            String::from_utf8(sector[37..37 + len].to_vec()).unwrap()
        }

        // Mirrors emulator.rs's lide drive-attach loop: `idx` (the flat
        // 0..4 slot index) names the drive, `idx % 2` (channel-relative)
        // addresses master/slave -- channel 0's master is idx 0, channel 1's
        // master is idx 2.
        let path0 = bare_partition_image("ch0.hdf");
        let path2 = bare_partition_image("ch1.hdf");
        let mut drive0 =
            IdeDrive::open(&path0, 0, None, 0, crate::diskimage::FileSystem::FFS).unwrap();
        let mut drive2 =
            IdeDrive::open(&path2, 2, None, 0, crate::diskimage::FileSystem::FFS).unwrap();
        let name0 = dh_name(&mut drive0);
        let name2 = dh_name(&mut drive2);
        assert_eq!(name0, "DH0");
        assert_eq!(name2, "DH2");
        assert_ne!(name0, name2, "channel 0 and channel 1 must not collide");

        let _ = std::fs::remove_file(&path0);
        let _ = std::fs::remove_file(&path2);
    }

    /// A disk image of `sectors` sectors with an RDSK block at sector
    /// `rdsk_lba` recording `cylinders` x `heads` x `spt`.
    fn rdb_image(
        name: &str,
        sectors: usize,
        rdsk_lba: usize,
        (cylinders, heads, spt): (u32, u32, u32),
        valid_checksum: bool,
    ) -> PathBuf {
        let mut data = vec![0u8; sectors * SECTOR_SIZE];
        for (lba, sector) in data.chunks_mut(SECTOR_SIZE).enumerate() {
            sector[SECTOR_SIZE - 4..].copy_from_slice(&(lba as u32).to_be_bytes());
        }
        let block = &mut data[rdsk_lba * SECTOR_SIZE..(rdsk_lba + 1) * SECTOR_SIZE];
        block.fill(0);
        block[..4].copy_from_slice(b"RDSK");
        let mut put = |offset: usize, value: u32| {
            block[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
        };
        put(4, 64);
        put(16, SECTOR_SIZE as u32);
        put(28, !0); // no partition list
        put(64, cylinders);
        put(68, spt);
        put(72, heads);
        let sum = (0..64).fold(0u32, |sum, i| {
            sum.wrapping_add(u32::from_be_bytes(
                block[i * 4..i * 4 + 4].try_into().unwrap(),
            ))
        });
        let checksum = 0u32.wrapping_sub(sum);
        block[8..12].copy_from_slice(
            &(if valid_checksum {
                checksum
            } else {
                checksum.wrapping_add(1)
            })
            .to_be_bytes(),
        );
        let path = std::env::temp_dir().join(format!(
            "copperline-ata-geometry-{}-{}-{name}",
            std::process::id(),
            rand_suffix()
        ));
        std::fs::write(&path, &data).unwrap();
        path
    }

    fn identify_word(drive: &IdeDrive, index: usize) -> u16 {
        let block = drive.identify_block();
        u16::from(block[index * 2]) | (u16::from(block[index * 2 + 1]) << 8)
    }

    #[test]
    fn drive_reports_the_geometry_its_rigid_disk_block_records() {
        // 16 cylinders of 16 heads x 63 sectors: 16128 sectors, which is not
        // a whole number of 16 x 32 cylinders (31.5).
        let path = rdb_image("16x63.hdf", 16 * 16 * 63, 0, (16, 16, 63), true);
        let drive = IdeDrive::open(&path, 0, None, 0, crate::diskimage::FileSystem::FFS).unwrap();
        assert_eq!((drive.heads, drive.spt, drive.cylinders), (16, 63, 16));
        assert_eq!(identify_word(&drive, 1), 16, "default cylinders");
        assert_eq!(identify_word(&drive, 3), 16, "default heads");
        assert_eq!(identify_word(&drive, 6), 63, "default sectors per track");
        assert_eq!(identify_word(&drive, 54), 16, "current cylinders");
        assert_eq!(identify_word(&drive, 56), 63, "current sectors per track");
        let chs_capacity =
            u32::from(identify_word(&drive, 57)) | (u32::from(identify_word(&drive, 58)) << 16);
        assert_eq!(chs_capacity, 16128, "every sector is reachable by CHS");

        // The last sector of the disk by CHS: cylinder 15, head 15, sector 63.
        let mut bus = AtaBus::new();
        bus.attach_drive(0, drive);
        bus.cyl_low[0] = 15;
        bus.cyl_high[0] = 0;
        bus.drive_head = 0x0F;
        bus.sector_number = 63;
        bus.sector_count = 1;
        bus.command(0x20); // READ SECTORS
        assert_eq!(bus.status & ST_ERR, 0, "the last CHS sector is in range");
        let mut sector = Vec::new();
        for _ in 0..SECTOR_SIZE / 2 {
            let word = bus.data_read_word();
            sector.push((word >> 8) as u8);
            sector.push(word as u8);
        }
        assert_eq!(&sector[SECTOR_SIZE - 4..], &16127u32.to_be_bytes());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn drive_finds_an_rdsk_block_past_sector_zero() {
        let path = rdb_image("4x17.hdf", 8 * 4 * 17, 3, (8, 4, 17), true);
        let drive = IdeDrive::open(&path, 0, None, 0, crate::diskimage::FileSystem::FFS).unwrap();
        assert_eq!((drive.heads, drive.spt, drive.cylinders), (4, 17, 8));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn drive_keeps_the_default_geometry_without_a_usable_rdsk_geometry() {
        // (name, recorded geometry, checksum valid)
        for (name, geometry, valid) in [
            ("badsum.hdf", (16, 16, 63), false), // corrupt block
            ("heads.hdf", (4, 64, 63), true),    // more heads than a task file addresses
            ("zero.hdf", (16, 16, 0), true),     // no sectors per track
            ("large.hdf", (64, 16, 63), true),   // describes more than the disk holds
        ] {
            let path = rdb_image(name, 16 * 16 * 63, 0, geometry, valid);
            let drive =
                IdeDrive::open(&path, 0, None, 0, crate::diskimage::FileSystem::FFS).unwrap();
            assert_eq!(
                (drive.heads, drive.spt, drive.cylinders),
                (16, 32, 31),
                "{name}"
            );
            let _ = std::fs::remove_file(&path);
        }
    }

    // ----- timed drives (period mechanics) --------------------------------

    const PAL_CCK_HZ: u32 = 3_546_895;

    /// A bus with one hard disk of `sectors` timed as `profile` on the
    /// master slot.
    fn timed_bus(sectors: u64, profile: &str) -> (AtaBus, PathBuf) {
        timed_bus_spin(sectors, profile, false)
    }

    fn timed_bus_spin(sectors: u64, profile: &str, spin_up: bool) -> (AtaBus, PathBuf) {
        let profile = crate::harddrive::profiles::builtin_profile(profile).unwrap();
        timed_bus_with(sectors, profile, spin_up)
    }

    fn timed_bus_with(
        sectors: u64,
        profile: crate::harddrive::mechanics::DriveProfile,
        spin_up: bool,
    ) -> (AtaBus, PathBuf) {
        let path = temp_disk_image(sectors);
        let drive = AtaDevice::from(
            IdeDrive::open(&path, 0, None, 0, crate::diskimage::FileSystem::FFS).unwrap(),
        )
        .with_mechanics(|total| {
            Some(crate::harddrive::mechanics::DriveMechanics::new(
                &profile, total, PAL_CCK_HZ, spin_up,
            ))
        });
        let mut bus = AtaBus::new();
        bus.attach_drive(0, drive);
        bus.reset();
        (bus, path)
    }

    fn issue(bus: &mut AtaBus, cmd: u8, lba: u32, count: u8) {
        bus.write_reg(Some(IdeReg::SectorCount), 1, u32::from(count));
        bus.write_reg(Some(IdeReg::SectorNumber), 1, lba & 0xFF);
        bus.write_reg(Some(IdeReg::CylLow), 1, (lba >> 8) & 0xFF);
        bus.write_reg(Some(IdeReg::CylHigh), 1, (lba >> 16) & 0xFF);
        bus.write_reg(
            Some(IdeReg::DriveHead),
            1,
            u32::from(DH_LBA) | ((lba >> 24) & 0x0F),
        );
        bus.write_reg(Some(IdeReg::StatusCommand), 1, u32::from(cmd));
    }

    /// Words strictly inside a DRQ block can be moved without the register
    /// path: same bytes, same buffer position. The word that ends the block
    /// is refused, as is any access the drive would not answer with data.
    #[test]
    fn words_inside_a_drq_block_match_the_data_register() {
        let path = temp_disk_image(3);
        let image: Vec<u8> = (0..3 * SECTOR_SIZE).map(|i| (i * 13 + 5) as u8).collect();
        std::fs::write(&path, &image).unwrap();
        let open = || {
            let mut bus = AtaBus::new();
            bus.attach_drive(
                0,
                IdeDrive::open(&path, 0, None, 0, crate::diskimage::FileSystem::FFS).unwrap(),
            );
            bus.reset();
            bus
        };
        let (mut plain, mut direct) = (open(), open());

        // No command: DRQ is clear.
        assert!(!direct.inside_data_block());
        assert_eq!(direct.read_within_block(2), None);
        assert!(!direct.write_within_block(2, 0));

        issue(&mut plain, 0x20, 0, 2);
        issue(&mut direct, 0x20, 0, 2);
        for sector in 0..2 {
            assert!(direct.inside_data_block());
            assert!(!direct.write_within_block(2, 0), "wrong direction");
            let mut pos = 0;
            for size in [2, 4, 4, 2].into_iter().cycle() {
                if pos + size >= SECTOR_SIZE {
                    break;
                }
                let expected = if size == 4 {
                    plain.read_reg(Some(IdeReg::Data), 2) << 16
                        | plain.read_reg(Some(IdeReg::Data), 2)
                } else {
                    plain.read_reg(Some(IdeReg::Data), 2)
                };
                assert_eq!(direct.read_within_block(size), Some(expected));
                pos += size;
                assert_eq!(direct.buf_pos, plain.buf_pos);
            }
            // What is left ends the block, whichever way it is split.
            while pos < SECTOR_SIZE - 2 {
                assert_eq!(
                    direct.read_within_block(2),
                    Some(plain.read_reg(Some(IdeReg::Data), 2))
                );
                pos += 2;
            }
            assert!(!direct.inside_data_block());
            assert_eq!(direct.read_within_block(2), None);
            assert_eq!(direct.read_within_block(4), None);
            assert_eq!(
                direct.read_reg(Some(IdeReg::Data), 2),
                plain.read_reg(Some(IdeReg::Data), 2)
            );
            assert_eq!(direct.status & ST_DRQ != 0, sector == 0);
        }

        issue(&mut direct, 0x30, 1, 1);
        assert_eq!(direct.read_within_block(2), None, "wrong direction");
        for i in 0..SECTOR_SIZE as u32 / 4 - 1 {
            assert!(direct.write_within_block(4, i * 0x0101_0203));
        }
        assert!(!direct.write_within_block(4, 0), "would end the block");
        assert!(direct.write_within_block(2, 0xCAFE));
        assert!(!direct.write_within_block(2, 0));
        assert_eq!(std::fs::read(&path).unwrap(), image, "nothing written yet");
        direct.write_reg(Some(IdeReg::Data), 2, 0xF00D);
        assert_eq!(direct.status & (ST_DRQ | ST_ERR), 0);
        drop((plain, direct));
        let written = std::fs::read(&path).unwrap();
        for i in 0..SECTOR_SIZE / 4 - 1 {
            let at = SECTOR_SIZE + i * 4;
            assert_eq!(written[at..at + 4], (i as u32 * 0x0101_0203).to_be_bytes());
        }
        assert_eq!(
            written[2 * SECTOR_SIZE - 4..][..4],
            [0xCA, 0xFE, 0xF0, 0x0D]
        );
        std::fs::remove_file(&path).ok();
    }

    /// The master holds its block open while the slave is addressed, but
    /// the data register then answers for the slave.
    #[test]
    fn an_absent_selected_drive_has_no_data_block() {
        let path = temp_disk_image(1);
        let mut bus = AtaBus::new();
        bus.attach_drive(
            0,
            IdeDrive::open(&path, 0, None, 0, crate::diskimage::FileSystem::FFS).unwrap(),
        );
        bus.reset();
        issue(&mut bus, 0x20, 0, 1);
        assert!(bus.inside_data_block());
        bus.write_reg(Some(IdeReg::DriveHead), 1, u32::from(DH_LBA | 0x10));
        assert!(!bus.inside_data_block());
        assert_eq!(bus.read_within_block(2), None);
        std::fs::remove_file(&path).ok();
    }

    /// Tick until BSY drops; returns the colour clocks it took.
    fn run_until_ready(bus: &mut AtaBus) -> u64 {
        let mut ring = crate::chipset::paula::CdAudioRing::default();
        let mut waited = 0u64;
        while bus.read_reg(Some(IdeReg::AltStatusDevCtl), 1) as u8 & ST_BSY != 0 {
            bus.tick(100, &mut ring);
            waited += 100;
            assert!(
                waited < 30 * u64::from(PAL_CCK_HZ),
                "drive never became ready"
            );
        }
        waited
    }

    fn drain_block(bus: &mut AtaBus) {
        for _ in 0..SECTOR_SIZE / 2 {
            bus.read_reg(Some(IdeReg::Data), 2);
        }
    }

    #[test]
    fn timed_read_holds_bsy_through_the_seek_then_raises_drq_and_intrq() {
        let (mut bus, path) = timed_bus(125_096, "conner-cp2064");
        issue(&mut bus, 0x20, 100_000, 1);
        let status = bus.read_reg(Some(IdeReg::AltStatusDevCtl), 1) as u8;
        assert_eq!(
            status & (ST_BSY | ST_DRQ),
            ST_BSY,
            "BSY without DRQ while seeking"
        );
        assert!(!bus.irq_level());
        assert!(bus.next_event_cck().is_some());
        let waited = run_until_ready(&mut bus);
        // Overhead + a long seek + latency: several milliseconds at least.
        assert!(waited > u64::from(PAL_CCK_HZ) / 200, "only {waited} cck");
        let status = bus.read_reg(Some(IdeReg::AltStatusDevCtl), 1) as u8;
        assert_eq!(status & (ST_BSY | ST_DRQ), ST_DRQ);
        assert!(bus.take_irq_edge());
        drain_block(&mut bus);
        assert_eq!(bus.status & (ST_BSY | ST_DRQ), 0);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn timed_read_offers_later_sectors_at_media_rate() {
        let (mut bus, path) = timed_bus(125_096, "conner-cp2064");
        issue(&mut bus, 0x20, 0, 40);
        run_until_ready(&mut bus);
        drain_block(&mut bus);
        // Draining sector 1 at once finds sector 2 still on its way under
        // the head: a sector of a 38-sector track at 3486 rpm is ~1600 cck.
        let mut ticks = Vec::new();
        for _ in 0..30 {
            ticks.push(run_until_ready(&mut bus));
            drain_block(&mut bus);
        }
        let total: u64 = ticks.iter().sum();
        let per_sector = total as f64 / ticks.len() as f64;
        assert!(
            (1200.0..2200.0).contains(&per_sector),
            "{per_sector} cck per sector"
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn timed_write_completes_when_the_media_has_it() {
        let (mut bus, path) = timed_bus(125_096, "conner-cp2064");
        issue(&mut bus, 0x30, 50_000, 1);
        // The first block is taken into the buffer at once.
        assert_eq!(bus.status & (ST_BSY | ST_DRQ), ST_DRQ);
        for _ in 0..SECTOR_SIZE / 2 {
            bus.write_reg(Some(IdeReg::Data), 2, 0xA55A);
        }
        assert_eq!(bus.status & ST_BSY, ST_BSY, "writing to the media");
        assert!(!bus.irq_level());
        let waited = run_until_ready(&mut bus);
        assert!(waited > 0);
        assert!(bus.take_irq_edge());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_write_waits_for_room_a_cached_write_still_holds() {
        let mut profile = crate::harddrive::profiles::builtin_profile("seagate-st9655ag").unwrap();
        assert!(profile.write_cache);
        profile.buffer_kib = 1; // two sectors
        let (mut bus, path) = timed_bus_with(125_096, profile, false);
        issue(&mut bus, 0x30, 50_000, 2);
        for _ in 0..2 {
            run_until_ready(&mut bus);
            assert_eq!(bus.status & ST_DRQ, ST_DRQ);
            for _ in 0..SECTOR_SIZE / 2 {
                bus.write_reg(Some(IdeReg::Data), 2, 0xA55A);
            }
        }
        // Write cache: done once both sectors are in the buffer.
        run_until_ready(&mut bus);
        assert!(bus.take_irq_edge());
        bus.read_reg(Some(IdeReg::StatusCommand), 1);
        bus.tick(1000, &mut crate::chipset::paula::CdAudioRing::default());
        issue(&mut bus, 0x30, 50_002, 1);
        assert_eq!(
            bus.status & (ST_BSY | ST_DRQ),
            ST_BSY,
            "the buffer is still full of the last command's sectors"
        );
        let waited = run_until_ready(&mut bus);
        assert!(waited > 1000, "DRQ after {waited} cck");
        assert_eq!(bus.status & ST_DRQ, ST_DRQ);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_command_written_while_bsy_is_ignored() {
        let (mut bus, path) = timed_bus(125_096, "conner-cp2064");
        issue(&mut bus, 0x20, 90_000, 1);
        let before = bus.pending;
        issue(&mut bus, 0xEC, 0, 1);
        assert_eq!(bus.pending, before);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn soft_reset_cancels_a_pending_step() {
        let (mut bus, path) = timed_bus(125_096, "conner-cp2064");
        issue(&mut bus, 0x20, 90_000, 1);
        assert!(bus.pending.is_some());
        bus.write_reg(Some(IdeReg::AltStatusDevCtl), 1, u32::from(CTL_SRST));
        bus.write_reg(Some(IdeReg::AltStatusDevCtl), 1, 0);
        assert!(bus.pending.is_none());
        assert_eq!(bus.status & ST_BSY, 0);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn untimed_drive_still_completes_within_the_access() {
        let path = temp_disk_image(64);
        let mut bus = AtaBus::new();
        bus.attach_drive(
            0,
            IdeDrive::open(&path, 0, None, 0, crate::diskimage::FileSystem::FFS).unwrap(),
        );
        bus.reset();
        issue(&mut bus, 0x20, 10, 1);
        assert_eq!(bus.status & (ST_BSY | ST_DRQ), ST_DRQ);
        assert!(bus.next_event_cck().is_none());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn timed_state_survives_a_save_state_round_trip() {
        let (mut bus, path) = timed_bus(125_096, "conner-cp2064");
        issue(&mut bus, 0x20, 70_000, 4);
        let saved = bincode::serialize(&bus).unwrap();
        let mut restored: AtaBus = bincode::deserialize(&saved).unwrap();
        assert_eq!(restored.pending, bus.pending);
        assert_eq!(run_until_ready(&mut restored), run_until_ready(&mut bus));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_spinning_up_drive_holds_bsy_and_ignores_commands() {
        let (mut bus, path) = timed_bus_spin(125_096, "conner-cp2064", true);
        assert_eq!(bus.read_reg(Some(IdeReg::StatusCommand), 1) as u8, ST_BSY);
        issue(&mut bus, 0xEC, 0, 1);
        assert!(bus.pending.is_none(), "IDENTIFY ignored while spinning up");
        let waited = run_until_ready(&mut bus);
        // The CP2064 takes 10 s to come up to speed.
        assert!(
            waited >= 10 * u64::from(PAL_CCK_HZ) - 100,
            "ready after {waited} cck"
        );
        issue(&mut bus, 0xEC, 0, 1);
        run_until_ready(&mut bus);
        assert_eq!(bus.status & ST_DRQ, ST_DRQ);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn standby_check_power_mode_and_spin_up_on_access() {
        let (mut bus, path) = timed_bus(125_096, "seagate-st9080a");
        issue(&mut bus, 0xE5, 0, 0); // CHECK POWER MODE
        run_until_ready(&mut bus);
        assert_eq!(bus.read_reg(Some(IdeReg::SectorCount), 1), 0xFF, "spinning");
        issue(&mut bus, 0xE0, 0, 0); // STANDBY IMMEDIATE
        run_until_ready(&mut bus);
        issue(&mut bus, 0xE5, 0, 0);
        run_until_ready(&mut bus);
        assert_eq!(bus.read_reg(Some(IdeReg::SectorCount), 1), 0x00, "stopped");
        issue(&mut bus, 0x20, 1000, 1);
        let waited = run_until_ready(&mut bus);
        // The ST9080A's 2 s from standby to ready.
        assert!(
            waited >= 2 * u64::from(PAL_CCK_HZ),
            "read after {waited} cck"
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn seek_completes_after_the_actuator_settles() {
        let (mut bus, path) = timed_bus(125_096, "conner-cp2064");
        issue(&mut bus, 0x70, 120_000, 0);
        assert_eq!(bus.status & ST_BSY, ST_BSY);
        let waited = run_until_ready(&mut bus);
        // A near full-stroke seek on a 40 ms drive.
        assert!(
            waited > u64::from(PAL_CCK_HZ) / 50,
            "seek took {waited} cck"
        );
        assert!(bus.take_irq_edge());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn untimed_drives_still_abort_power_commands() {
        let path = temp_disk_image(64);
        let mut bus = AtaBus::new();
        bus.attach_drive(
            0,
            IdeDrive::open(&path, 0, None, 0, crate::diskimage::FileSystem::FFS).unwrap(),
        );
        bus.reset();
        issue(&mut bus, 0xE0, 0, 0);
        assert_eq!(bus.status & ST_ERR, ST_ERR);
        assert_eq!(bus.error, ERR_ABRT);
        let _ = std::fs::remove_file(path);
    }
}
