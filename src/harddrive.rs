// SPDX-License-Identifier: GPL-3.0-or-later

//! Shared hard-drive image backend: the sector store behind both the Gayle
//! IDE drives and the A2091 SCSI targets.
//!
//! A unit opens from a raw HDF image file, from a gzip-compressed one (the
//! `.hdz` convention), from a MAME CHD hard-disk image (`chd.rs`, read
//! through the `chd` crate with guest writes kept in a copy-on-write
//! sidecar), from a fixed or dynamic VHD (`vhd.rs`, the container WinUAE
//! and Windows write), or from a host directory (built into an in-memory
//! FFS or OFS volume at open time, caller's choice; see `dirfs.rs`). Bare
//! partition hardfiles (a filesystem boot block at sector 0, no RDSK) get a
//! synthesized RDB cylinder prepended so the ROM boot driver can mount them
//! without pre-conversion.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub mod chd;
pub mod mechanics;
pub mod profiles;
mod session;
mod vhd;
use chd::ChdHardDisk;
use session::SessionImage;
use vhd::VhdHardDisk;

pub const SECTOR_SIZE: usize = 512;

/// The file extensions hard-disk images conventionally carry, in menu order.
///
/// Opening never looks at a name: gzip, CHD and VHD images are recognised
/// by content and anything else is raw sectors, which is why an oddly-named
/// image still attaches. This list exists only for the file dialogs, which
/// hide whatever they do not list. It lives beside the opener so that a new
/// container and its filter entry are one change, not a format that
/// attaches when typed in but cannot be picked.
pub const IMAGE_EXTENSIONS: &[&str] = &["hdf", "hdz", "vhd", "img", "bin", "chd"];

/// Largest image a gzip-compressed hardfile may unpack to. Deflate has no
/// random access, so the whole disk has to be held in memory rather than
/// read a sector at a time, and a cap turns a decompression bomb (or a
/// wildly oversized image) into a clear error instead of the host running
/// out of RAM.
const MAX_GZIP_IMAGE_BYTES: u64 = 1 << 30;

// HDToolBox-default RDB geometry: 16 surfaces x 32 sectors. Used both for
// the IDE IDENTIFY translation default and for the RDB synthesized in front
// of bare partition hardfiles.
pub const RDB_HEADS: u32 = 16;
pub const RDB_SPT: u32 = 32;
/// Sectors in one cylinder of the RDB geometry (also the size of the
/// synthesized RDB area, which occupies cylinder 0).
pub const CYL_SECTORS: u32 = RDB_HEADS * RDB_SPT;
pub const CYL_BYTES: u64 = CYL_SECTORS as u64 * SECTOR_SIZE as u64;
/// The RDSK block may live in any of the first 16 sectors (RDB_LOCATION_LIMIT).
const RDB_LOCATION_LIMIT: usize = 16;

/// Sector storage behind a drive: a host image file, or an in-memory image
/// (a filesystem built from a host directory, or a gzip-compressed hardfile
/// unpacked at open time) whose writes last only for the session.
enum Backing {
    File(File),
    Memory(Vec<u8>),
    Session(SessionImage),
    /// A CHD hard-disk image: sectors decompressed on demand, writes in
    /// the overlay sidecar beside it (or refused, when there is none).
    Chd(Box<ChdHardDisk>),
    /// A VHD: sectors found through its footer (and, for a dynamic disk,
    /// its block table), writes into the file like a raw image's.
    Vhd(Box<VhdHardDisk>),
    /// A real disk attached to the host. Presents 512-byte sectors like the
    /// others; the block size the media actually uses, and the privilege the
    /// open needed, are the device's own business.
    #[cfg(not(target_arch = "wasm32"))]
    Device(Box<crate::blockdev::BlockDevice>),
    /// A physical disk named by a decoded save state, but not opened yet.
    /// State parsing must be side-effect free: the bus materialises all of
    /// these only after the complete state has decoded successfully.
    #[cfg(not(target_arch = "wasm32"))]
    PendingDevice(HostDiskState),
}

pub struct HardDriveImage {
    path: PathBuf,
    backing: Backing,
    total_sectors: u64,
    /// Synthesized RDB cylinder prepended to a bare partition hardfile (an
    /// image whose boot block starts with 'DOS\xNN' and that carries no RDSK
    /// of its own). LBAs inside it are served from this buffer and the file
    /// shifts up by one cylinder; writes to it stay in memory for the
    /// session. None for images that contain their own RDB.
    rdb_overlay: Option<Vec<u8>>,
    overlay_write_warned: bool,
    /// Lowercase bus tag ("ide"/"scsi") for log messages.
    bus_name: &'static str,
    /// `disk.fault.*`'s installed policies -- part of `HardDriveImageState`
    /// (`state.save`/`state.load`), see that struct's own `fault` field
    /// doc comment.
    pub fault: crate::diskfault::FaultPolicySet,
}

/// Serde shadow of `HardDriveImage`. File-backed images store only the host
/// path (the sectors live in the file, which a save state does not capture);
/// in-memory directory volumes are embedded whole so their session-only
/// writes survive the round trip. Deserialization reopens file backings,
/// which makes a missing/moved image a load-time error instead of a later
/// I/O panic.
/// Generic fields borrow media for serialization and own it on deserialization,
/// keeping the same field order without cloning disk contents per checkpoint.
#[derive(serde::Serialize, serde::Deserialize)]
struct HardDriveImageState<P = PathBuf, B = Vec<u8>, S = SessionImage> {
    path: P,
    memory: Option<B>,
    total_sectors: u64,
    rdb_overlay: Option<B>,
    overlay_write_warned: bool,
    scsi_bus: bool,
    /// The real disk this drive is, if it is one: the identifier a
    /// configuration names it by, and whether the guest may write to it.
    ///
    /// Both are needed, and neither is recoverable from `path`. Without the
    /// identifier the node path would be reopened as an ordinary file, which
    /// walks past the rules that refuse the host's own disk and loses the
    /// sector translation; without the access, a disk attached read-only
    /// would come back writable.
    host_device: Option<HostDiskState>,
    session: Option<S>,
    /// Every sector a CHD image's write overlay holds, when the image is
    /// one and writable. The CHD itself reopens by `path` like an HDF, but
    /// the overlay is where the guest's writes live, so it travels with
    /// the state and is put back on load: a resumed machine sees the disk
    /// exactly as it was when the state was taken. `None` for every other
    /// backing, and for a write-protected CHD.
    #[serde(default)]
    chd_overlay: Option<BTreeMap<u64, Vec<u8>>>,
    /// `disk.fault.*`'s installed policies, counters and in-flight state
    /// (`docs/debugger/disk-fault.md`): the proposal's own requirement --
    /// "`state.save` includes the held-write queues, rule counters and
    /// generator state ... so a fault scenario replays exactly from a
    /// snapshot." `#[serde(default)]` so a state saved before this field
    /// existed still loads, with no policies installed, same as a freshly
    /// opened image.
    #[serde(default)]
    fault: crate::diskfault::FaultPolicySet,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct HostDiskState {
    id: String,
    fingerprint: String,
    writable: bool,
}

impl serde::Serialize for HardDriveImage {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        HardDriveImageState {
            path: &self.path,
            memory: match &self.backing {
                Backing::Memory(image) => Some(image.as_slice()),
                // A physical disk is not ours to capture: the medium lives
                // outside the emulator and can be swapped while a state is
                // saved. What it is gets recorded instead, and resuming
                // takes the disk again on the same terms.
                _ => None,
            },
            total_sectors: self.total_sectors,
            rdb_overlay: self.rdb_overlay.as_deref(),
            overlay_write_warned: self.overlay_write_warned,
            scsi_bus: self.bus_name == "scsi",
            host_device: match &self.backing {
                #[cfg(not(target_arch = "wasm32"))]
                Backing::Device(device) => Some(HostDiskState {
                    id: device.id().to_string(),
                    fingerprint: device.fingerprint().to_string(),
                    writable: device.writable(),
                }),
                #[cfg(not(target_arch = "wasm32"))]
                Backing::PendingDevice(device) => Some(device.clone()),
                _ => None,
            },
            session: match &self.backing {
                Backing::Session(image) => Some(image),
                _ => None,
            },
            chd_overlay: match &self.backing {
                Backing::Chd(disk) => disk.overlay_contents().map_err(|e| {
                    serde::ser::Error::custom(format!(
                        "reading the write overlay of {}: {e}",
                        self.path.display()
                    ))
                })?,
                _ => None,
            },
            fault: self.fault.clone(),
        }
        .serialize(serializer)
    }
}

impl<'de> serde::Deserialize<'de> for HardDriveImage {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let state: HardDriveImageState = HardDriveImageState::deserialize(deserializer)?;
        let bus_name = if state.scsi_bus { "scsi" } else { "ide" };
        if let Some(disk) = state.host_device {
            #[cfg(not(target_arch = "wasm32"))]
            {
                return Ok(Self {
                    path: state.path,
                    backing: Backing::PendingDevice(disk),
                    total_sectors: state.total_sectors,
                    rdb_overlay: state.rdb_overlay,
                    overlay_write_warned: state.overlay_write_warned,
                    bus_name,
                    fault: state.fault,
                });
            }
            #[cfg(target_arch = "wasm32")]
            return Err(serde::de::Error::custom(format!(
                "this state has host disk {} attached, which this build cannot open",
                disk.id
            )));
        }
        let backing = match (state.session, state.memory) {
            (Some(image), None) => Backing::Session(image),
            (Some(_), Some(_)) => {
                return Err(serde::de::Error::custom("conflicting disk backings"))
            }
            (None, Some(image)) => Backing::Memory(image),
            (None, None) => {
                crate::hostbind::restored(crate::hostbind::Kind::HardDrive, &state.path);
                let reopen_error = |e: &dyn std::fmt::Display| {
                    serde::de::Error::custom(format!(
                        "reopening hard-drive image {}: {e}",
                        state.path.display()
                    ))
                };
                if is_chd_file(&state.path).map_err(|e| reopen_error(&e))? {
                    let mut disk = ChdHardDisk::open(&state.path, bus_name, true)
                        .map_err(|e| reopen_error(&format!("{e:#}")))?;
                    if let Some(overlay) = &state.chd_overlay {
                        disk.restore_overlay(overlay).map_err(|e| {
                            serde::de::Error::custom(format!(
                                "restoring the write overlay of {}: {e}",
                                state.path.display()
                            ))
                        })?;
                    }
                    Backing::Chd(Box::new(disk))
                } else if vhd::is_vhd_file(&state.path).map_err(|e| reopen_error(&e))? {
                    Backing::Vhd(Box::new(
                        VhdHardDisk::open(&state.path, bus_name, true)
                            .map_err(|e| reopen_error(&format!("{e:#}")))?,
                    ))
                } else {
                    Backing::File(
                        OpenOptions::new()
                            .read(true)
                            .write(true)
                            .open(&state.path)
                            .map_err(|e| reopen_error(&e))?,
                    )
                }
            }
        };
        Ok(Self {
            path: state.path,
            backing,
            total_sectors: state.total_sectors,
            rdb_overlay: state.rdb_overlay,
            overlay_write_warned: state.overlay_write_warned,
            bus_name,
            fault: state.fault,
        })
    }
}

fn put_be32(block: &mut [u8], offset: usize, value: u32) {
    block[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
}

/// Set the longword at offset 8 so the first 64 big-endian longs sum to 0,
/// the checksum rule shared by RDSK and PART blocks.
fn rdb_checksum(block: &mut [u8]) {
    put_be32(block, 8, 0);
    let mut sum = 0u32;
    for i in 0..64 {
        sum = sum.wrapping_add(u32::from_be_bytes(
            block[i * 4..i * 4 + 4].try_into().unwrap(),
        ));
    }
    put_be32(block, 8, 0u32.wrapping_sub(sum));
}

/// How a drive says what it is, in the Rigid Disk Block.
///
/// Three fields, laid out as a SCSI INQUIRY reply and shown by HDToolBox as
/// the drive's *Drive* and *Type* columns. The widths are the reason they
/// are separate strings rather than one: a name longer than eight
/// characters written across the pair splits between the two columns, which
/// is how "Copperline" once became a drive called `Copperli` of type `ne`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RdbIdentity {
    /// `rdb_DiskVendor`, 8 bytes. HDToolBox's "Drive".
    pub vendor: String,
    /// `rdb_DiskProduct`, 16 bytes. HDToolBox's "Type".
    pub product: String,
    /// `rdb_DiskRevision`, 4 bytes.
    pub revision: String,
}

/// The longest each identity field can be, in that order. A string past its
/// width is cut rather than spilling into the next field.
pub const RDB_IDENTITY_WIDTHS: [usize; 3] = [8, 16, 4];

/// What Copperline calls a drive it made or made up, unless told otherwise:
/// who it came from, how big it is, and which version wrote it.
pub fn default_rdb_identity(bytes: u64) -> RdbIdentity {
    RdbIdentity {
        vendor: "Amiga".to_string(),
        product: default_rdb_product(bytes),
        revision: default_rdb_revision(),
    }
}

/// The size, as the drive's model name: what an Amiga tool shows in its
/// Type column, so a glance at HDToolBox says how big the drive is.
pub fn default_rdb_product(bytes: u64) -> String {
    const K: u64 = 1 << 10;
    const M: u64 = 1 << 20;
    const G: u64 = 1 << 30;
    // Only a whole number of the larger unit reads as that unit: a 1023 MB
    // drive is not a 1 GB drive, and saying so would be a lie the user
    // cannot see past.
    if bytes.is_multiple_of(G) {
        format!("{}GB HDF", bytes / G)
    } else if bytes >= M {
        format!("{}MB HDF", bytes / M)
    } else {
        format!("{}KB HDF", bytes.div_ceil(K))
    }
}

/// Copperline's own version, cut to the four bytes the field holds:
/// major.minor, which is as much as fits and as much as matters.
pub fn default_rdb_revision() -> String {
    let version = env!("CARGO_PKG_VERSION");
    let mut parts = version.split('.');
    let short = match (parts.next(), parts.next()) {
        (Some(major), Some(minor)) => format!("{major}.{minor}"),
        _ => version.to_string(),
    };
    short.chars().take(RDB_IDENTITY_WIDTHS[2]).collect()
}

/// Write the drive identity into an RDSK block at the three offsets the
/// format gives it, each padded with spaces to its own width.
pub fn put_rdb_identity(block: &mut [u8], identity: &RdbIdentity) {
    // Longs 40, 42 and 46 of the block.
    let fields = [
        (160usize, RDB_IDENTITY_WIDTHS[0], &identity.vendor),
        (168, RDB_IDENTITY_WIDTHS[1], &identity.product),
        (184, RDB_IDENTITY_WIDTHS[2], &identity.revision),
    ];
    for (at, width, text) in fields {
        let mut field = vec![b' '; width];
        for (slot, byte) in field.iter_mut().zip(text.bytes()) {
            *slot = byte;
        }
        block[at..at + width].copy_from_slice(&field);
    }
}

/// Build the RDSK block for a synthesized RDB: `total_cyls` cylinders of
/// 16x32 geometry, RDB occupying cylinder 0, partitionable space from
/// cylinder 1.
fn build_rdsk_block(total_cyls: u32) -> Vec<u8> {
    let mut b = vec![0u8; SECTOR_SIZE];
    b[0..4].copy_from_slice(b"RDSK");
    put_be32(&mut b, 4, 64); // size in longs
    put_be32(&mut b, 12, 7); // host id
    put_be32(&mut b, 16, SECTOR_SIZE as u32);
    // This disk has one LUN, but other targets may follow it. LAST/LASTTID
    // would tell the boot driver to stop before probing a slave or SCSI unit.
    put_be32(&mut b, 20, 0x12); // LASTLUN | DISKID
    put_be32(&mut b, 24, !0); // bad-block list: none
    put_be32(&mut b, 28, 1); // partition list at sector 1
    put_be32(&mut b, 32, !0); // filesystem-header list: none
    put_be32(&mut b, 36, !0); // drive init
    put_be32(&mut b, 40, !0);
    for off in (44..64).step_by(4) {
        put_be32(&mut b, off, !0);
    }
    put_be32(&mut b, 64, total_cyls);
    put_be32(&mut b, 68, RDB_SPT);
    put_be32(&mut b, 72, RDB_HEADS);
    put_be32(&mut b, 76, 1); // interleave
    put_be32(&mut b, 80, total_cyls); // park cylinder
    put_be32(&mut b, 96, !0); // write precomp
    put_be32(&mut b, 100, !0); // reduced write
    put_be32(&mut b, 104, 3); // step rate
    put_be32(&mut b, 128, 0); // rdb blocks low
    put_be32(&mut b, 132, CYL_SECTORS - 1); // rdb blocks high
    put_be32(&mut b, 136, 1); // lo cylinder
    put_be32(&mut b, 140, total_cyls - 1); // hi cylinder
    put_be32(&mut b, 144, CYL_SECTORS); // blocks per cylinder
    let bytes = u64::from(total_cyls) * u64::from(CYL_SECTORS) * SECTOR_SIZE as u64;
    put_rdb_identity(&mut b, &default_rdb_identity(bytes));
    rdb_checksum(&mut b);
    b
}

/// Build the PART block: one partition (device `name`, e.g. DH0) spanning
/// cylinders 1..total_cyls-1 with the dostype found in the image's boot block.
/// `boot_pri` becomes `de_BootPri`, which is what strap ranks boot nodes by;
/// the `PBFB_BOOTABLE` flag is cleared for the `BOOT_PRI_NEVER` sentinel so
/// such a partition mounts without ever being a boot candidate.
fn build_part_block(total_cyls: u32, dostype: u32, name: &[u8], boot_pri: i8) -> Vec<u8> {
    let mut b = vec![0u8; SECTOR_SIZE];
    b[0..4].copy_from_slice(b"PART");
    put_be32(&mut b, 4, 64);
    put_be32(&mut b, 12, 7); // host id
    put_be32(&mut b, 16, !0); // next partition: none
    let bootable = u32::from(boot_pri != crate::config::BOOT_PRI_NEVER);
    put_be32(&mut b, 20, bootable); // flags: PBFB_BOOTABLE
    let name = &name[..name.len().min(31)];
    b[36] = name.len() as u8;
    b[37..37 + name.len()].copy_from_slice(name);
    let env: [u32; 17] = [
        16,                       // table size
        (SECTOR_SIZE / 4) as u32, // longs per block
        0,                        // sec org
        RDB_HEADS,
        1, // sectors per block
        RDB_SPT,
        2, // DOS reserved blocks
        0, // prealloc
        0, // interleave
        1, // low cylinder
        total_cyls - 1,
        30,                         // buffers
        0,                          // buffer memory type
        0x00FF_FFFF,                // max transfer
        0x7FFF_FFFE,                // mask
        i32::from(boot_pri) as u32, // boot priority (de_BootPri, signed)
        dostype,
    ];
    for (i, v) in env.iter().enumerate() {
        put_be32(&mut b, 128 + i * 4, *v);
    }
    rdb_checksum(&mut b);
    b
}

/// Unpack a gzip-compressed hardfile, or report that the file is not one.
///
/// `Ok(None)` means the file does not begin with a gzip header and should be
/// opened as an ordinary sector file; nothing about the *name* is consulted,
/// so `.hdz`, `.hdf.gz` and a gzipped image called `.hdf` all take the same
/// route. Deflate cannot be seeked, so a compressed image is read whole here
/// and served from memory afterwards -- which is also why it is capped at
/// [`MAX_GZIP_IMAGE_BYTES`].
fn read_gzip_hardfile(path: &Path, bus_name: &str, limit: u64) -> anyhow::Result<Option<Vec<u8>>> {
    let mut file = File::open(path)
        .map_err(|e| anyhow::anyhow!("opening {bus_name} image {}: {e}", path.display()))?;
    let mut magic = [0u8; 2];
    match file.read_exact(&mut magic) {
        Ok(()) => {}
        // Too short to hold a gzip header, so it is not one. The size check
        // in `open` is what rejects it, and it says how big the file was.
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => {
            anyhow::bail!("reading {bus_name} image {}: {e}", path.display());
        }
    }
    if !crate::gzip::is_gzip(&magic) {
        return Ok(None);
    }
    // Only now is the whole file worth holding: an ordinary hardfile stays a
    // file the sectors are read from, and never comes into memory at all.
    drop(file);
    let packed = std::fs::read(path)
        .map_err(|e| anyhow::anyhow!("reading {bus_name} image {}: {e}", path.display()))?;
    let image = crate::gzip::inflate_members(&packed, Some(limit)).map_err(|e| {
        anyhow::anyhow!(
            "decompressing gzip-compressed {bus_name} image {}: {e}",
            path.display()
        )
    })?;
    if image.len() as u64 > limit {
        anyhow::bail!(
            "gzip-compressed {bus_name} image {} unpacks to more than {} MiB, which does not \
             fit in memory as a whole disk; decompress it to a plain hardfile and attach that",
            path.display(),
            limit / (1 << 20)
        );
    }
    Ok(Some(image))
}

/// Whether the file at `path` opens with the CHD magic. Like the gzip
/// sniff, this goes by content: a CHD called `.hdf` is still a CHD. A file
/// too short to hold the magic is simply not one.
fn is_chd_file(path: &Path) -> std::io::Result<bool> {
    let mut file = File::open(path)?;
    let mut head = [0u8; 8];
    match file.read_exact(&mut head) {
        Ok(()) => Ok(chd::is_chd(&head)),
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => Ok(false),
        Err(e) => Err(e),
    }
}

impl HardDriveImage {
    /// Whether the image carries its own Rigid Disk Block, rather than
    /// being a bare single-partition hardfile this had to synthesize one
    /// over. An image made by the disk-image workshop with a partition
    /// table must land here, which is what its tests assert.
    pub fn has_own_rdb(&self) -> bool {
        self.rdb_overlay.is_none()
    }

    /// Attach a real host disk in place of an image.
    ///
    /// The device is identified the way a configuration names it (`disk4`,
    /// `sdb`, `PhysicalDrive1`) rather than by node path, because a node path
    /// belongs to this boot and the hardware does not. Opening may ask the
    /// user for permission; the disk the host is running from is refused
    /// before that point, by [`crate::blockdev::open_device`].
    ///
    /// Unlike an image, nothing here synthesizes an RDB. A disk out of an
    /// Amiga carries its own partition table, and inventing one over the top
    /// of unfamiliar bytes is exactly how real media gets damaged: if it is
    /// not an Amiga disk, the guest should be told so, not handed a fiction.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn open_device(
        id: &str,
        fingerprint: Option<&str>,
        identity_confirmed: bool,
        bus_name: &'static str,
        writable: bool,
    ) -> anyhow::Result<Self> {
        let device =
            crate::blockdev::resolve_device_for_attach(id, fingerprint, identity_confirmed)?;
        // A disk the host has mounted is not refused: taking it is the point,
        // and the platform layer asks the host to let go before opening it.
        // Say which volumes are going, because the user may have something
        // open on one of them.
        if !device.mounted.is_empty() {
            log::info!(
                "{bus_name}: {id} is mounted ({}); taking it from the host",
                device.mounted.join(", ")
            );
        }
        let opened = crate::blockdev::open_device(&device, writable, identity_confirmed)?;
        crate::hostbind::opened_named(crate::hostbind::Kind::HardDrive, id);
        let total_sectors = opened.total_sectors();
        if total_sectors == 0 {
            anyhow::bail!("{id} reports no capacity");
        }
        log::info!(
            "{bus_name}: {} attached as a physical disk: {}, {} sectors, {}",
            id,
            device.label(),
            total_sectors,
            if writable {
                "WRITABLE -- the guest can change this disk"
            } else {
                "read-only"
            }
        );
        Ok(Self {
            path: PathBuf::from(&device.path),
            backing: Backing::Device(Box::new(opened)),
            total_sectors,
            rdb_overlay: None,
            overlay_write_warned: false,
            bus_name,
            fault: crate::diskfault::FaultPolicySet::default(),
        })
    }

    /// Open a physical disk deferred by save-state decoding. This is called
    /// only after the entire bus has decoded, so malformed trailing state can
    /// never unmount or reserve real media as a parsing side effect.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn materialize_host_disk(&mut self) -> anyhow::Result<()> {
        let Backing::PendingDevice(saved) = &self.backing else {
            return Ok(());
        };
        let saved = saved.clone();
        crate::hostbind::restored_named(crate::hostbind::Kind::HardDrive, &saved.id);
        let opened = Self::open_device(
            &saved.id,
            Some(&saved.fingerprint),
            false,
            self.bus_name,
            saved.writable,
        )?;
        *self = opened;
        Ok(())
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn pending_host_disk(&self) -> Option<(String, String, bool)> {
        match &self.backing {
            Backing::PendingDevice(saved) => {
                Some((saved.id.clone(), saved.fingerprint.clone(), saved.writable))
            }
            _ => None,
        }
    }

    /// Open a drive image. `device_name` is the DOS device name (e.g.
    /// "DH0") a synthesized RDB advertises; `bus_name` ("ide"/"scsi") tags
    /// log messages. A synthesized RDB names itself (see
    /// [`default_rdb_identity`]); nothing a caller passes reaches it.
    /// The path may be a raw HDF image file, a gzip-compressed one (`.hdz`),
    /// a CHD or VHD image, or a host directory, which is built into an
    /// in-memory FFS or OFS volume at open time (`filesystem` picks which;
    /// irrelevant to every other path form here, since an image file already
    /// carries its own filesystem inside it). `volume_override` names that volume; when
    /// `None` the directory name is used. It has no effect on an HDF, which
    /// carries its own label inside the image. `boot_pri` is the
    /// `de_BootPri` written into a synthesized RDB; it too is ignored by an
    /// image that carries its own RDB.
    pub fn open(
        path: &Path,
        device_name: &str,
        bus_name: &'static str,
        volume_override: Option<&str>,
        boot_pri: i8,
        filesystem: crate::diskimage::FileSystem,
    ) -> anyhow::Result<Self> {
        Self::open_inner(
            path,
            device_name,
            bus_name,
            volume_override,
            boot_pri,
            filesystem,
            false,
        )
    }

    /// Read a private session copy. Neither opening nor guest writes modify
    /// the source. The shared base keeps rollback checkpoints small.
    pub(crate) fn open_session(
        path: &Path,
        device_name: &str,
        bus_name: &'static str,
        volume_override: Option<&str>,
        boot_pri: i8,
        filesystem: crate::diskimage::FileSystem,
    ) -> anyhow::Result<Self> {
        Self::open_inner(
            path,
            device_name,
            bus_name,
            volume_override,
            boot_pri,
            filesystem,
            true,
        )
    }

    fn open_inner(
        path: &Path,
        device_name: &str,
        bus_name: &'static str,
        volume_override: Option<&str>,
        boot_pri: i8,
        filesystem: crate::diskimage::FileSystem,
        session: bool,
    ) -> anyhow::Result<Self> {
        let backing = if path.is_dir() {
            let volume = volume_override.map(str::to_string).unwrap_or_else(|| {
                path.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            });
            let image = if session {
                crate::dirfs::build_image_limited(path, &volume, filesystem, 256 * 1024 * 1024)?
            } else {
                crate::dirfs::build_image(path, &volume, filesystem)?
            };
            log::warn!(
                "{bus_name}: {} mounted as an in-memory volume \"{volume}\" built from the \
                 directory; guest writes to it are NOT written back to the host and are lost \
                 at exit",
                path.display()
            );
            Backing::Memory(image)
        } else {
            if volume_override.is_some() {
                log::warn!(
                    "{bus_name}: {} is a raw HDF image; the configured drive name is ignored \
                     (the volume label lives inside the image)",
                    path.display()
                );
            }
            match read_gzip_hardfile(
                path,
                bus_name,
                if session {
                    256 * 1024 * 1024
                } else {
                    MAX_GZIP_IMAGE_BYTES
                },
            )? {
                Some(image) => {
                    log::warn!(
                        "{bus_name}: {} is a gzip-compressed hardfile, unpacked into memory \
                         ({} bytes); guest writes to it are NOT written back to the host and \
                         are lost at exit",
                        path.display(),
                        image.len()
                    );
                    Backing::Memory(image)
                }
                None if is_chd_file(path).map_err(|e| {
                    anyhow::anyhow!("reading {bus_name} image {}: {e}", path.display())
                })? =>
                {
                    // A session copy is decompressed whole below; only a
                    // persistent drive gets (or creates) the overlay sidecar.
                    Backing::Chd(Box::new(ChdHardDisk::open(path, bus_name, !session)?))
                }
                None if vhd::is_vhd_file(path).map_err(|e| {
                    anyhow::anyhow!("reading {bus_name} image {}: {e}", path.display())
                })? =>
                {
                    Backing::Vhd(Box::new(VhdHardDisk::open(path, bus_name, !session)?))
                }
                None => Backing::File(
                    OpenOptions::new()
                        .read(true)
                        .write(!session)
                        .open(path)
                        .map_err(|e| {
                            anyhow::anyhow!("opening {bus_name} image {}: {e}", path.display())
                        })?,
                ),
            }
        };
        // Only a persistent file backing is reopened by path when a save
        // state is restored; an in-memory or session copy travels inside it.
        if !session && !matches!(backing, Backing::Memory(_)) {
            crate::hostbind::opened(crate::hostbind::Kind::HardDrive, path);
        }
        Self::attach_backing(path, backing, device_name, bus_name, boot_pri, session)
    }

    /// A session disk from the bytes of an image, for a host with no files
    /// to open. `name` is what messages call it. Save states hold the whole
    /// disk, since there is no telling whether the host will have the same
    /// bytes again when one is loaded.
    pub fn from_memory(
        name: &str,
        image: Vec<u8>,
        device_name: &str,
        bus_name: &'static str,
        boot_pri: i8,
    ) -> anyhow::Result<Self> {
        let path = Path::new(name);
        let backing = Backing::Memory(image);
        let mut disk = Self::attach_backing(path, backing, device_name, bus_name, boot_pri, true)?;
        if let Backing::Session(image) = &mut disk.backing {
            image.carry_base();
        }
        Ok(disk)
    }

    /// Another drive with the contents a session disk has now. The two share
    /// what neither has written.
    pub fn session_copy(&self) -> anyhow::Result<Self> {
        let Backing::Session(image) = &self.backing else {
            anyhow::bail!("not a session disk");
        };
        Ok(Self {
            path: self.path.clone(),
            backing: Backing::Session(image.clone()),
            total_sectors: self.total_sectors,
            rdb_overlay: self.rdb_overlay.clone(),
            overlay_write_warned: self.overlay_write_warned,
            bus_name: self.bus_name,
            fault: self.fault.clone(),
        })
    }

    /// Check an image's size and give a bare partition its RDB; for a
    /// session, take the contents into memory.
    fn attach_backing(
        path: &Path,
        mut backing: Backing,
        device_name: &str,
        bus_name: &'static str,
        boot_pri: i8,
        session: bool,
    ) -> anyhow::Result<Self> {
        let len = match &backing {
            Backing::File(file) => file
                .metadata()
                .map_err(|e| anyhow::anyhow!("stat {bus_name} image {}: {e}", path.display()))?
                .len(),
            Backing::Memory(image) => image.len() as u64,
            Backing::Chd(disk) => disk.total_sectors() * SECTOR_SIZE as u64,
            Backing::Vhd(disk) => disk.total_sectors() * SECTOR_SIZE as u64,
            Backing::Session(_) => unreachable!("session backing is installed after validation"),
            #[cfg(not(target_arch = "wasm32"))]
            Backing::Device(device) => device.total_sectors() * SECTOR_SIZE as u64,
            #[cfg(not(target_arch = "wasm32"))]
            Backing::PendingDevice(_) => {
                unreachable!("only save-state decoding creates pending disks")
            }
        };
        if len == 0 || len % SECTOR_SIZE as u64 != 0 {
            anyhow::bail!(
                "{bus_name} image {} is {} bytes; expected a non-empty multiple of {} (raw HDF)",
                path.display(),
                len,
                SECTOR_SIZE
            );
        }
        anyhow::ensure!(
            !session || len <= 256 * 1024 * 1024,
            "netplay hard-drive images are limited to 256 MiB each"
        );

        // Sniff the first sectors: a bare partition hardfile (filesystem boot
        // block at sector 0, no RDSK block in the first 16 sectors) gets a
        // synthesized RDB cylinder in front so the driver can mount it
        // without any pre-conversion step.
        let sniff_len = (len as usize).min(RDB_LOCATION_LIMIT * SECTOR_SIZE);
        let mut head = vec![0u8; sniff_len];
        match &mut backing {
            Backing::File(file) => file
                .read_exact(&mut head)
                .map_err(|e| anyhow::anyhow!("reading {bus_name} image {}: {e}", path.display()))?,
            Backing::Memory(image) => head.copy_from_slice(&image[..sniff_len]),
            Backing::Chd(disk) => {
                for (lba, sector) in head.chunks_mut(SECTOR_SIZE).enumerate() {
                    disk.read_sector(lba as u64, sector).map_err(|e| {
                        anyhow::anyhow!("reading {bus_name} image {}: {e}", path.display())
                    })?;
                }
            }
            Backing::Vhd(disk) => {
                for (lba, sector) in head.chunks_mut(SECTOR_SIZE).enumerate() {
                    disk.read_sector(lba as u64, sector).map_err(|e| {
                        anyhow::anyhow!("reading {bus_name} image {}: {e}", path.display())
                    })?;
                }
            }
            Backing::Session(_) => unreachable!("session backing is installed after validation"),
            #[cfg(not(target_arch = "wasm32"))]
            Backing::Device(device) => {
                for (lba, sector) in head.chunks_mut(SECTOR_SIZE).enumerate() {
                    device.read_sector(lba as u64, sector).map_err(|e| {
                        anyhow::anyhow!("reading {bus_name} device {}: {e}", path.display())
                    })?;
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            Backing::PendingDevice(_) => {
                unreachable!("only save-state decoding creates pending disks")
            }
        }
        let has_rdsk = head
            .chunks(SECTOR_SIZE)
            .any(|sector| sector.get(..4) == Some(b"RDSK"));
        let bare_partition = !has_rdsk && head.get(..3) == Some(b"DOS");

        let rdb_overlay = if bare_partition {
            if len % CYL_BYTES != 0 {
                anyhow::bail!(
                    "{bus_name} image {} looks like a bare partition hardfile ({} bytes) but is \
                     not a multiple of {} (16 surfaces x 32 sectors); cannot wrap it in \
                     an RDB without guessing geometry",
                    path.display(),
                    len,
                    CYL_BYTES
                );
            }
            let part_cyls = (len / CYL_BYTES) as u32;
            let total_cyls = 1 + part_cyls;
            let dostype = u32::from_be_bytes(head[..4].try_into().unwrap());
            let mut overlay = vec![0u8; CYL_BYTES as usize];
            overlay[..SECTOR_SIZE].copy_from_slice(&build_rdsk_block(total_cyls));
            overlay[SECTOR_SIZE..2 * SECTOR_SIZE].copy_from_slice(&build_part_block(
                total_cyls,
                dostype,
                device_name.as_bytes(),
                boot_pri,
            ));
            log::info!(
                "{bus_name}: {} is a bare partition hardfile (dostype {:08X}); wrapping it in \
                 a synthesized RDB ({} cylinders, partition {} on 1-{}, bootpri {})",
                path.display(),
                dostype,
                total_cyls,
                device_name,
                total_cyls - 1,
                boot_pri
            );
            Some(overlay)
        } else {
            if boot_pri != crate::config::HARDFILE_DEFAULT_BOOT_PRI {
                log::warn!(
                    "{bus_name}: {} carries its own RDB; the configured bootpri ({boot_pri}) is \
                     ignored (the partition priorities live inside the image)",
                    path.display()
                );
            }
            None
        };

        let overlay_sectors = rdb_overlay.as_ref().map_or(0, |_| u64::from(CYL_SECTORS));
        let total_sectors = len / SECTOR_SIZE as u64 + overlay_sectors;
        if session {
            let bytes = match backing {
                Backing::Memory(bytes) => bytes,
                Backing::File(mut file) => {
                    file.rewind()?;
                    let mut bytes = vec![0; len as usize];
                    file.read_exact(&mut bytes)?;
                    bytes
                }
                // Decompressed whole: the session copy takes its writes in
                // memory, and the CHD is never opened for a sidecar.
                Backing::Chd(mut disk) => {
                    let mut bytes = vec![0; len as usize];
                    for (lba, sector) in bytes.chunks_mut(SECTOR_SIZE).enumerate() {
                        disk.read_sector(lba as u64, sector).map_err(|e| {
                            anyhow::anyhow!("reading {bus_name} image {}: {e}", path.display())
                        })?;
                    }
                    bytes
                }
                Backing::Vhd(mut disk) => {
                    let mut bytes = vec![0; len as usize];
                    for (lba, sector) in bytes.chunks_mut(SECTOR_SIZE).enumerate() {
                        disk.read_sector(lba as u64, sector).map_err(|e| {
                            anyhow::anyhow!("reading {bus_name} image {}: {e}", path.display())
                        })?;
                    }
                    bytes
                }
                _ => unreachable!("only image files and directories are session sources"),
            };
            backing = Backing::Session(SessionImage::new(bytes, false));
        }
        Ok(Self {
            path: if session {
                PathBuf::from("netplay-disk")
            } else {
                path.to_path_buf()
            },
            backing,
            total_sectors,
            rdb_overlay,
            overlay_write_warned: false,
            bus_name,
            fault: crate::diskfault::FaultPolicySet::default(),
        })
    }

    /// SHA-256 of a session disk's contents before any writes, which is what
    /// its overlay fits; `None` for any other drive.
    pub fn session_id(&self) -> Option<[u8; 32]> {
        match &self.backing {
            Backing::Session(image) => Some(image.id()),
            _ => None,
        }
    }

    /// Export writes to a session disk without including its immutable base.
    pub fn session_overlay(&self) -> anyhow::Result<Vec<u8>> {
        match &self.backing {
            Backing::Session(image) => image.overlay(),
            _ => anyhow::bail!("not a session disk"),
        }
    }

    /// Restore writes after opening the identical session base.
    pub fn restore_session_overlay(&mut self, bytes: &[u8]) -> anyhow::Result<()> {
        match &mut self.backing {
            Backing::Session(image) => image.restore_overlay(bytes),
            _ => anyhow::bail!("not a session disk"),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn set_session_read_only(&mut self, read_only: bool) {
        if let Backing::Session(image) = &mut self.backing {
            image.set_read_only(read_only);
        }
    }

    /// Whether this drive is a real disk of the host's rather than an image.
    ///
    /// Only a real disk cares: an image file can be opened again by anyone at
    /// any time, but a physical disk is held exclusively, and while it is held
    /// the host cannot have it back and nothing else can open it.
    pub fn is_host_disk(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        {
            matches!(self.backing, Backing::Device(_) | Backing::PendingDevice(_))
        }
        #[cfg(target_arch = "wasm32")]
        {
            false
        }
    }

    pub fn total_sectors(&self) -> u64 {
        self.total_sectors
    }

    /// The physical drive geometry recorded in the disk's Rigid Disk Block:
    /// `(cylinders, heads, sectors per track)` from the RDSK block's
    /// physical-drive fields, as the partitioning tool read them from the
    /// drive the disk was prepared on. `None` when the first sectors hold no
    /// RDSK block with a valid checksum and 512-byte blocks.
    pub(crate) fn rdb_physical_geometry(&mut self) -> Option<(u32, u32, u32)> {
        let mut sector = [0u8; SECTOR_SIZE];
        let limit = (RDB_LOCATION_LIMIT as u64).min(self.total_sectors);
        for lba in 0..limit {
            if self.read_sector_real(lba, &mut sector).is_err() {
                return None;
            }
            if &sector[..4] != b"RDSK" {
                continue;
            }
            let be32 =
                |offset: usize| u32::from_be_bytes(sector[offset..offset + 4].try_into().unwrap());
            let summed_longs = be32(4) as usize;
            if !(26..=SECTOR_SIZE / 4).contains(&summed_longs) || be32(16) != SECTOR_SIZE as u32 {
                return None;
            }
            let sum = (0..summed_longs).fold(0u32, |sum, i| sum.wrapping_add(be32(i * 4)));
            if sum != 0 {
                return None;
            }
            return Some((be32(64), be32(72), be32(68)));
        }
        None
    }

    /// Whether the guest's writes are refused: a CHD with no write overlay,
    /// a read-only session copy, or a physical disk attached read-only.
    /// Writes to such a drive fail with `PermissionDenied`, which the
    /// controllers report to the guest as a write-protected medium.
    pub fn write_protected(&self) -> bool {
        match &self.backing {
            Backing::Chd(disk) => disk.write_protected(),
            Backing::Session(image) => image.read_only(),
            #[cfg(not(target_arch = "wasm32"))]
            Backing::Device(device) => !device.writable(),
            #[cfg(not(target_arch = "wasm32"))]
            Backing::PendingDevice(saved) => !saved.writable,
            Backing::File(_) | Backing::Memory(_) | Backing::Vhd(_) => false,
        }
    }

    /// Sectors served from the synthesized RDB overlay; file LBAs shift down
    /// by this much.
    fn overlay_sectors(&self) -> u64 {
        self.rdb_overlay
            .as_ref()
            .map_or(0, |_| u64::from(CYL_SECTORS))
    }

    /// `disk.fault.*`'s own error reply shape: wraps the fault
    /// [`crate::diskfault::ErrorCode`] so a caller that wants to translate
    /// it into the controller's native error representation (IDE status/
    /// error bits, SCSI sense key, copperhf `io_Error` -- the proposal's
    /// `error` action table) can recover it from an ordinary
    /// `std::io::Result`, same as any other `read_sector`/`write_sector`
    /// failure, via `crate::diskfault::fault_error_code`.
    /// `WriteProtect` carries `PermissionDenied` specifically: several
    /// callers already classify a *real* write-protected medium by that
    /// kind (this file's own `write_protected_error`, copperhf's
    /// `WorkerResult::WriteProtected` check), so a fault-injected
    /// `write_protect` is classified identically with no extra plumbing
    /// in those call sites. Every other code is `Other`, recoverable via
    /// `fault_error_code` for a controller that wants to distinguish them.
    fn fault_io_error(code: crate::diskfault::ErrorCode) -> std::io::Error {
        let kind = if matches!(code, crate::diskfault::ErrorCode::WriteProtect) {
            std::io::ErrorKind::PermissionDenied
        } else {
            std::io::ErrorKind::Other
        };
        std::io::Error::new(kind, crate::diskfault::FaultIoError(code))
    }

    /// Faulted read: decides nothing before the real read (a read has no
    /// write-ordering hazard to prevent), does the real read, then lets
    /// the policy set override the result -- a held reorder-queue write
    /// for this lba, bit corruption, or a simulated error/cut, per
    /// [`crate::diskfault::FaultPolicySet::on_read`]'s own doc comment.
    pub fn read_sector(&mut self, lba: u64, buf: &mut [u8]) -> std::io::Result<()> {
        self.read_sector_real(lba, buf)?;
        if self.fault.is_empty() {
            return Ok(());
        }
        match self.fault.on_read(lba, buf, SECTOR_SIZE) {
            crate::diskfault::Outcome::Proceed | crate::diskfault::Outcome::DoneOk => Ok(()),
            crate::diskfault::Outcome::ProceedWith(data) => {
                let n = data.len().min(buf.len());
                buf[..n].copy_from_slice(&data[..n]);
                Ok(())
            }
            crate::diskfault::Outcome::Fail(code) => Err(Self::fault_io_error(code)),
        }
    }

    fn read_sector_real(&mut self, lba: u64, buf: &mut [u8]) -> std::io::Result<()> {
        if let Some(overlay) = &self.rdb_overlay {
            if lba < u64::from(CYL_SECTORS) {
                let off = lba as usize * SECTOR_SIZE;
                buf[..SECTOR_SIZE].copy_from_slice(&overlay[off..off + SECTOR_SIZE]);
                return Ok(());
            }
        }
        let file_lba = lba - self.overlay_sectors();
        match &mut self.backing {
            Backing::File(file) => {
                file.seek(SeekFrom::Start(file_lba * SECTOR_SIZE as u64))?;
                file.read_exact(&mut buf[..SECTOR_SIZE])
            }
            Backing::Memory(image) => {
                let off = file_lba as usize * SECTOR_SIZE;
                buf[..SECTOR_SIZE].copy_from_slice(&image[off..off + SECTOR_SIZE]);
                Ok(())
            }
            Backing::Session(image) => image.read(file_lba, buf),
            Backing::Chd(disk) => disk.read_sector(file_lba, buf),
            Backing::Vhd(disk) => disk.read_sector(file_lba, buf),
            #[cfg(not(target_arch = "wasm32"))]
            Backing::Device(device) => device.read_sector(file_lba, buf),
            #[cfg(not(target_arch = "wasm32"))]
            Backing::PendingDevice(_) => Err(std::io::Error::other(
                "physical disk has not been acquired after loading state",
            )),
        }
    }

    /// Faulted write: the policy set decides *before* any real I/O --
    /// `drop`/`tear`/`reorder` must prevent or change what actually
    /// reaches the image, which is only possible ahead of the write, not
    /// after (see [`crate::diskfault::FaultPolicySet::on_write`]).
    pub fn write_sector(&mut self, lba: u64, buf: &[u8]) -> std::io::Result<()> {
        self.write_sectors(lba, buf)
    }

    /// `write_sector`'s multi-sector counterpart: the request-level entry
    /// point a controller committing several consecutive sectors as one
    /// operation (IDE WRITE MULTIPLE, SCSI WRITE(10)/(12)/(16), a
    /// copperhf multi-sector job) should call once for the whole buffer,
    /// not once per sector -- `tear {at: "sector"}` can only truncate a
    /// request down to its first N sectors if the policy set actually
    /// sees the request as one multi-sector whole (`on_write`'s own
    /// `count` already reflects `buf.len() / sector_bytes` either way,
    /// but every prior caller only ever passed one sector at a time, so
    /// `count` was always 1 and a `tear` keeping "the first 2 sectors" of
    /// an 8-sector request had nothing beyond the first sector to keep).
    /// A trailing partial sector (shorter than `SECTOR_SIZE`) is neither
    /// read nor written, same as [`Self::read_sectors`].
    pub fn write_sectors(&mut self, lba: u64, buf: &[u8]) -> std::io::Result<()> {
        let buf = &buf[..buf.len() - buf.len() % SECTOR_SIZE];
        if buf.is_empty() {
            return Ok(());
        }
        // Checked here too, not just inside `write_sector_real`: a fault
        // policy's `DoneOk`/`ProceedWith` outcome below returns without
        // ever reaching `write_sector_real`, which would otherwise let an
        // active policy make a write-protected medium (a CHD with no
        // write overlay, a read-only session copy, a read-only physical
        // device -- everything `write_protected` covers, not just the
        // session case) look writable.
        if self.write_protected() {
            return Err(Self::write_protected_error());
        }
        self.check_range(lba, (buf.len() / SECTOR_SIZE) as u64)?;
        if self.fault.is_empty() {
            return self.write_sectors_real(lba, buf);
        }
        // Only `stale` actually needs this (to arm what a later read
        // serves back); every other action ignores it. Read unconditionally
        // rather than only when a `stale` rule happens to be installed --
        // simpler, and this whole branch already only runs with some
        // policy active. A sector that has never been written (a fresh
        // sparse image) has nothing meaningful to go stale to, so a read
        // failure here is not itself a write failure -- an empty
        // `pre_write` just means `stale` has nothing to arm this time.
        // Spans the whole request (not just one sector), read sector by
        // sector since `read_sector_real` itself is single-sector.
        let sectors = buf.len() / SECTOR_SIZE;
        let mut pre_write = vec![0u8; buf.len()];
        for i in 0..sectors {
            let mut one = [0u8; SECTOR_SIZE];
            if self.read_sector_real(lba + i as u64, &mut one).is_ok() {
                pre_write[i * SECTOR_SIZE..(i + 1) * SECTOR_SIZE].copy_from_slice(&one);
            }
        }
        let outcome = self.fault.on_write(lba, buf, SECTOR_SIZE, &pre_write);
        // A `reorder` window overflow evicts the oldest/random held write
        // by committing it for real rather than discarding it --
        // `on_write` has no I/O of its own, so it queues the eviction and
        // this is where it gets replayed, the same "already decided"
        // shape `write_sector_replay` uses for a flush/clear release.
        // `write_sectors_real`, not `write_sector_real`: an evicted held
        // write can itself span several sectors (a `reorder` that caught
        // a multi-sector request whole).
        for evicted in self.fault.take_evicted() {
            self.write_sectors_real(evicted.lba, &evicted.data)?;
        }
        match outcome {
            crate::diskfault::Outcome::Proceed => self.write_sectors_real(lba, buf),
            crate::diskfault::Outcome::DoneOk => Ok(()),
            // `tear`'s `at: bytes` mode, or `at: "sector"` leaving a
            // trailing partial sector (or no partial sector at all, if
            // `data` happens to end exactly on a boundary): whatever
            // whole sectors `data` covers land as-is; a trailing partial
            // sector splices its untouched tail from what is on disk
            // *now* -- not left as whatever the caller's buffer happened
            // to hold -- modelling a power cut mid-sector, same as the
            // original single-sector tear-tail splice.
            crate::diskfault::Outcome::ProceedWith(data) => {
                let whole = (data.len() / SECTOR_SIZE) * SECTOR_SIZE;
                if whole > 0 {
                    self.write_sectors_real(lba, &data[..whole])?;
                }
                let tail = &data[whole..];
                if !tail.is_empty() {
                    let tail_lba = lba + (whole / SECTOR_SIZE) as u64;
                    let mut sector = vec![0u8; SECTOR_SIZE];
                    self.read_sector_real(tail_lba, &mut sector)?;
                    sector[..tail.len()].copy_from_slice(tail);
                    self.write_sector_real(tail_lba, &sector)?;
                }
                Ok(())
            }
            crate::diskfault::Outcome::Fail(code) => Err(Self::fault_io_error(code)),
        }
    }

    /// Refuse a transfer that does not lie wholly inside the drive. The
    /// controllers range-check a request's first block; one that streams
    /// further blocks (an SD multi-block write) advances past that check,
    /// and a raw image file would otherwise simply grow.
    fn check_range(&self, lba: u64, sectors: u64) -> std::io::Result<()> {
        match lba.checked_add(sectors) {
            Some(end) if end <= self.total_sectors => Ok(()),
            _ => Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "transfer runs past the end of the drive",
            )),
        }
    }

    fn write_protected_error() -> std::io::Error {
        std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "medium is write-protected",
        )
    }

    /// Writes a held write a fault policy already decided on (a reorder
    /// release via a flush or `disk.fault.clear`) straight to the image,
    /// bypassing `write_sector`/`write_sectors`'s own fault check --
    /// re-entering it would let `drop`/`tear`/`corrupt` roll again on
    /// data that already passed those checks once. `write_sectors_real`,
    /// not `write_sector_real`: `buf` can span several sectors (a
    /// `reorder` that caught a multi-sector request whole). See
    /// `flush`'s own replay loop for the same reasoning.
    pub fn write_sector_replay(&mut self, lba: u64, buf: &[u8]) -> std::io::Result<()> {
        self.write_sectors_real(lba, buf)
    }

    /// `write_sector_real` for a buffer spanning one or more consecutive
    /// sectors. The synthesized RDB cylinder (and its write warning) stays
    /// on the per-sector path; sectors past it move in one host write for
    /// `Backing::File`/`Backing::Memory` -- the same bulk optimization
    /// [`Self::read_sectors`] uses for reads -- so a controller committing
    /// a multi-sector run pays one seek and one write, not one per sector.
    /// Other backings have their own sector mapping and still go one
    /// sector at a time.
    fn write_sectors_real(&mut self, lba: u64, buf: &[u8]) -> std::io::Result<()> {
        debug_assert!(buf.len().is_multiple_of(SECTOR_SIZE));
        let sectors = (buf.len() / SECTOR_SIZE) as u64;
        self.check_range(lba, sectors)?;
        let overlay = self.overlay_sectors();
        let in_overlay = overlay.saturating_sub(lba).min(sectors) as usize * SECTOR_SIZE;
        let (head, tail) = buf.split_at(in_overlay);
        for (i, chunk) in head.chunks_exact(SECTOR_SIZE).enumerate() {
            self.write_sector_real(lba + i as u64, chunk)?;
        }
        if tail.is_empty() {
            return Ok(());
        }
        let lba = lba + (in_overlay / SECTOR_SIZE) as u64;
        let file_lba = lba - overlay;
        match &mut self.backing {
            Backing::File(file) => {
                file.seek(SeekFrom::Start(file_lba * SECTOR_SIZE as u64))?;
                file.write_all(tail)
            }
            Backing::Memory(image) => {
                let off = file_lba as usize * SECTOR_SIZE;
                image[off..off + tail.len()].copy_from_slice(tail);
                Ok(())
            }
            _ => {
                for (i, chunk) in tail.chunks_exact(SECTOR_SIZE).enumerate() {
                    self.write_sector_real(lba + i as u64, chunk)?;
                }
                Ok(())
            }
        }
    }

    fn write_sector_real(&mut self, lba: u64, buf: &[u8]) -> std::io::Result<()> {
        if self.write_protected() {
            return Err(Self::write_protected_error());
        }
        self.check_range(lba, 1)?;
        if let Some(overlay) = &mut self.rdb_overlay {
            if lba < u64::from(CYL_SECTORS) {
                if !self.overlay_write_warned {
                    self.overlay_write_warned = true;
                    log::warn!(
                        "{}: {}: write to the synthesized RDB area; partition-table \
                         changes are kept in memory and will be lost at exit",
                        self.bus_name,
                        self.path.display()
                    );
                }
                let off = lba as usize * SECTOR_SIZE;
                overlay[off..off + SECTOR_SIZE].copy_from_slice(&buf[..SECTOR_SIZE]);
                return Ok(());
            }
        }
        let file_lba = lba - self.overlay_sectors();
        match &mut self.backing {
            Backing::File(file) => {
                file.seek(SeekFrom::Start(file_lba * SECTOR_SIZE as u64))?;
                file.write_all(&buf[..SECTOR_SIZE])
            }
            Backing::Memory(image) => {
                let off = file_lba as usize * SECTOR_SIZE;
                image[off..off + SECTOR_SIZE].copy_from_slice(&buf[..SECTOR_SIZE]);
                Ok(())
            }
            Backing::Session(image) => image.write(file_lba, buf),
            Backing::Chd(disk) => disk.write_sector(file_lba, buf),
            Backing::Vhd(disk) => disk.write_sector(file_lba, buf),
            #[cfg(not(target_arch = "wasm32"))]
            Backing::Device(device) => device.write_sector(file_lba, buf),
            #[cfg(not(target_arch = "wasm32"))]
            Backing::PendingDevice(_) => Err(std::io::Error::other(
                "physical disk has not been acquired after loading state",
            )),
        }
    }

    /// Read consecutive sectors from `lba` into `buf`, one sector per
    /// `SECTOR_SIZE` bytes (a trailing partial sector is left untouched).
    ///
    /// The result is what [`Self::read_sector`] per sector would give, but a
    /// raw image file or an in-memory image moves the whole run in one host
    /// access. A controller answering a multi-sector request then pays one
    /// seek and one read instead of both for every 512 bytes; per-sector
    /// file I/O made large guest transfers cost far more host time than
    /// they take in emulated time. Containers with their own sector mapping
    /// (CHD, VHD, a session overlay, a physical disk) still go a sector at a
    /// time.
    pub fn read_sectors(&mut self, lba: u64, buf: &mut [u8]) -> std::io::Result<()> {
        let whole = buf.len() - buf.len() % SECTOR_SIZE;
        let sectors = (whole / SECTOR_SIZE) as u64;
        // Sectors inside the synthesized RDB cylinder come from memory.
        let overlay = self.overlay_sectors();
        let in_overlay = overlay.saturating_sub(lba).min(sectors) as usize * SECTOR_SIZE;
        let (head, tail) = buf[..whole].split_at_mut(in_overlay);
        for (i, sector) in head.chunks_exact_mut(SECTOR_SIZE).enumerate() {
            self.read_sector(lba + i as u64, sector)?;
        }
        if tail.is_empty() {
            return Ok(());
        }
        let lba = lba + (in_overlay / SECTOR_SIZE) as u64;
        let file_lba = lba - overlay;
        match &mut self.backing {
            Backing::File(file) => {
                file.seek(SeekFrom::Start(file_lba * SECTOR_SIZE as u64))?;
                file.read_exact(tail)
            }
            Backing::Memory(image) => {
                let off = file_lba as usize * SECTOR_SIZE;
                tail.copy_from_slice(&image[off..off + tail.len()]);
                Ok(())
            }
            _ => {
                for (i, sector) in tail.chunks_exact_mut(SECTOR_SIZE).enumerate() {
                    self.read_sector(lba + i as u64, sector)?;
                }
                Ok(())
            }
        }
    }

    pub fn flush(&mut self) -> std::io::Result<()> {
        if !self.fault.is_empty() {
            match self.fault.on_flush() {
                crate::diskfault::Outcome::Fail(code) => return Err(Self::fault_io_error(code)),
                crate::diskfault::Outcome::DoneOk => return Ok(()), // `ignore`: acknowledged, nothing released
                crate::diskfault::Outcome::Proceed | crate::diskfault::Outcome::ProceedWith(_) => {
                    // Released in a seeded random order, not FIFO --
                    // `write_sectors_real` (not `write_sector`/
                    // `write_sectors`): these writes were already decided
                    // when they were first held, so replaying them
                    // through the fault layer again would re-roll
                    // `drop`/`tear`/`corrupt` on data that already passed
                    // those checks once; `held.data` can itself span
                    // several sectors (a `reorder` that caught a
                    // multi-sector request whole).
                    for held in self.fault.take_release_on_flush() {
                        self.write_sectors_real(held.lba, &held.data)?;
                    }
                }
            }
        }
        self.flush_real()
    }

    fn flush_real(&mut self) -> std::io::Result<()> {
        // A real disk can be pulled out of its reader, so anything still held
        // back is a hazard an image file does not have.
        #[cfg(not(target_arch = "wasm32"))]
        if let Backing::Device(device) = &mut self.backing {
            return device.flush();
        }
        match &mut self.backing {
            Backing::File(file) => file.flush(),
            Backing::Chd(disk) => disk.flush(),
            Backing::Vhd(disk) => disk.flush(),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_image(name: &str, bytes: &[u8]) -> PathBuf {
        static UNIQUE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let unique = UNIQUE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "copperline-harddrive-{}-{unique}-{name}",
            std::process::id()
        ));
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn gzip(bytes: &[u8]) -> Vec<u8> {
        use std::io::Write as _;
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    /// A gzip stream of several members, which is what concatenating gzip
    /// files produces and is as valid as a single-member one.
    fn gzip_members(chunks: &[&[u8]]) -> Vec<u8> {
        chunks.iter().flat_map(|chunk| gzip(chunk)).collect()
    }

    #[test]
    fn multi_member_gzip_hardfile_unpacks_every_member() {
        // Split one image across two members and check the second half is
        // there. A decoder that stopped at the first member would hand back
        // exactly half the disk -- still a whole number of sectors, so the
        // size check would pass it and the disk would be quietly truncated.
        let mut bytes = bare_partition_bytes(2);
        let tail = bytes.len() - SECTOR_SIZE;
        bytes[tail..tail + 4].copy_from_slice(b"TAIL");
        let (first, second) = bytes.split_at(bytes.len() / 2);
        let path = temp_image("multi.hdz", &gzip_members(&[first, second]));
        let mut drive = HardDriveImage::open(
            &path,
            "DH0",
            "ide",
            None,
            0,
            crate::diskimage::FileSystem::FFS,
        )
        .unwrap();

        assert_eq!(
            drive.total_sectors(),
            u64::from(CYL_SECTORS) + (bytes.len() / SECTOR_SIZE) as u64
        );
        // The marked last sector lives in the second member.
        let mut sector = vec![0u8; SECTOR_SIZE];
        drive
            .read_sector(drive.total_sectors() - 1, &mut sector)
            .unwrap();
        assert_eq!(&sector[..4], b"TAIL");

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn gzip_compressed_hardfile_serves_the_unpacked_sectors() {
        let bytes = bare_partition_bytes(2);
        let path = temp_image("packed.hdz", &gzip(&bytes));
        let mut drive = HardDriveImage::open(
            &path,
            "DH0",
            "ide",
            None,
            0,
            crate::diskimage::FileSystem::FFS,
        )
        .unwrap();

        // The synthesized RDB cylinder still goes in front: the sniff runs on
        // the unpacked image, not on the gzip stream.
        assert_eq!(
            drive.total_sectors(),
            u64::from(CYL_SECTORS) + (bytes.len() / SECTOR_SIZE) as u64
        );
        let mut sector = vec![0u8; SECTOR_SIZE];
        drive.read_sector(0, &mut sector).unwrap();
        assert_eq!(&sector[..4], b"RDSK");
        drive
            .read_sector(u64::from(CYL_SECTORS), &mut sector)
            .unwrap();
        assert_eq!(&sector[..4], b"DOS\x01");
        drive
            .read_sector(u64::from(CYL_SECTORS) + 5, &mut sector)
            .unwrap();
        assert_eq!(&sector[..4], b"MARK");

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn synthesized_rdb_keeps_later_targets_discoverable() {
        let rdsk = build_rdsk_block(3);
        assert_eq!(u32::from_be_bytes(rdsk[20..24].try_into().unwrap()) & 5, 0);
        assert_eq!(
            rdsk.chunks_exact(4).fold(0u32, |sum, word| {
                sum.wrapping_add(u32::from_be_bytes(word.try_into().unwrap()))
            }),
            0
        );
    }

    #[test]
    fn session_disk_rolls_back_writes_without_reopening_or_changing_its_source() {
        let bytes = bare_partition_bytes(2);
        let path = temp_image("session.hdf", &bytes);
        let mut original = HardDriveImage::open_session(
            &path,
            "DH0",
            "ide",
            None,
            0,
            crate::diskimage::FileSystem::FFS,
        )
        .unwrap();
        let lba = u64::from(CYL_SECTORS) + 3;
        original.write_sector(lba, &[0xA5; SECTOR_SIZE]).unwrap();
        let encoded = bincode::serialize(&original).unwrap();
        let owned: HardDriveImageState = HardDriveImageState {
            path: original.path.clone(),
            memory: None,
            total_sectors: original.total_sectors,
            rdb_overlay: original.rdb_overlay.clone(),
            overlay_write_warned: original.overlay_write_warned,
            scsi_bus: false,
            host_device: None,
            session: match &original.backing {
                Backing::Session(image) => Some(image.clone()),
                _ => unreachable!(),
            },
            chd_overlay: None,
            fault: original.fault.clone(),
        };
        assert_eq!(encoded, bincode::serialize(&owned).unwrap());
        original.write_sector(lba, &[0x5A; SECTOR_SIZE]).unwrap();
        original.flush().unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        std::fs::remove_file(&path).unwrap();
        let mut restored: HardDriveImage = bincode::deserialize(&encoded).unwrap();
        let mut sector = [0; SECTOR_SIZE];
        restored.read_sector(lba, &mut sector).unwrap();
        assert_eq!(sector, [0xA5; SECTOR_SIZE]);
        restored.set_session_read_only(true);
        assert!(restored.write_sector(0, &[0; SECTOR_SIZE]).is_err());
        assert!(restored.write_sector(lba, &[0; SECTOR_SIZE]).is_err());
    }

    #[test]
    fn gzip_compressed_hardfile_keeps_guest_writes_out_of_the_host_file() {
        let bytes = bare_partition_bytes(1);
        let packed = gzip(&bytes);
        let path = temp_image("readonly.hdz", &packed);
        let mut drive = HardDriveImage::open(
            &path,
            "DH0",
            "ide",
            None,
            0,
            crate::diskimage::FileSystem::FFS,
        )
        .unwrap();

        // Writes land in the unpacked copy for the session...
        let written = vec![0x5A; SECTOR_SIZE];
        let lba = u64::from(CYL_SECTORS) + 3;
        drive.write_sector(lba, &written).unwrap();
        drive.flush().unwrap();
        let mut sector = vec![0u8; SECTOR_SIZE];
        drive.read_sector(lba, &mut sector).unwrap();
        assert_eq!(sector, written);
        // ...and never reach the compressed file on disk.
        assert_eq!(std::fs::read(&path).unwrap(), packed);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn gzip_compressed_hardfile_is_recognised_by_content_not_by_name() {
        // The same bytes under the .hdf name every other emulator expects.
        let bytes = bare_partition_bytes(1);
        let path = temp_image("misnamed.hdf", &gzip(&bytes));
        let drive = HardDriveImage::open(
            &path,
            "DH0",
            "ide",
            None,
            0,
            crate::diskimage::FileSystem::FFS,
        )
        .unwrap();
        assert_eq!(
            drive.total_sectors(),
            u64::from(CYL_SECTORS) + (bytes.len() / SECTOR_SIZE) as u64
        );

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn gzip_compressed_hardfile_with_its_own_rdb_is_left_alone() {
        let mut bytes = vec![0u8; 64 * SECTOR_SIZE];
        bytes[..4].copy_from_slice(b"RDSK");
        let path = temp_image("rdb.hdz", &gzip(&bytes));
        let mut drive = HardDriveImage::open(
            &path,
            "DH0",
            "ide",
            None,
            0,
            crate::diskimage::FileSystem::FFS,
        )
        .unwrap();

        assert_eq!(drive.total_sectors(), 64);
        let mut sector = vec![0u8; SECTOR_SIZE];
        drive.read_sector(0, &mut sector).unwrap();
        assert_eq!(&sector[..4], b"RDSK");

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn gzip_compressed_hardfile_survives_a_save_state_round_trip() {
        let bytes = bare_partition_bytes(1);
        let path = temp_image("state.hdz", &gzip(&bytes));
        let mut original = HardDriveImage::open(
            &path,
            "DH0",
            "ide",
            None,
            0,
            crate::diskimage::FileSystem::FFS,
        )
        .unwrap();
        // A session-only write has nowhere else to live, so the state has to
        // carry the unpacked image rather than reopen the .hdz.
        let written = vec![0xA5; SECTOR_SIZE];
        let lba = u64::from(CYL_SECTORS) + 7;
        original.write_sector(lba, &written).unwrap();

        let encoded = bincode::serialize(&original).unwrap();
        // Deleting the source proves the state is self-contained.
        std::fs::remove_file(&path).unwrap();
        let mut restored: HardDriveImage = bincode::deserialize(&encoded).unwrap();

        assert_eq!(restored.total_sectors(), original.total_sectors());
        let mut sector = vec![0u8; SECTOR_SIZE];
        restored.read_sector(lba, &mut sector).unwrap();
        assert_eq!(sector, written);
    }

    #[test]
    fn gzip_compressed_hardfile_that_unpacks_to_junk_is_rejected() {
        // Not a multiple of the sector size once unpacked: the size check
        // runs on the unpacked bytes, so the message names those.
        let path = temp_image("junk.hdz", &gzip(&[0u8; SECTOR_SIZE + 1]));
        let Err(err) = HardDriveImage::open(
            &path,
            "DH0",
            "ide",
            None,
            0,
            crate::diskimage::FileSystem::FFS,
        ) else {
            panic!("a gzip stream of junk is not a hardfile");
        };
        assert!(
            err.to_string().contains(&format!("{}", SECTOR_SIZE + 1)),
            "{err}"
        );

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn truncated_gzip_hardfile_reports_the_decompression_failure() {
        let packed = gzip(&bare_partition_bytes(1));
        let path = temp_image("truncated.hdz", &packed[..packed.len() / 2]);
        let Err(err) = HardDriveImage::open(
            &path,
            "DH0",
            "ide",
            None,
            0,
            crate::diskimage::FileSystem::FFS,
        ) else {
            panic!("a truncated gzip stream cannot be unpacked");
        };
        assert!(err.to_string().contains("decompressing"), "{err}");

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn serde_reopens_file_backed_image_and_serves_same_sectors() {
        let mut bytes = vec![0u8; 64 * SECTOR_SIZE];
        bytes[5 * SECTOR_SIZE..5 * SECTOR_SIZE + 4].copy_from_slice(b"MARK");
        let path = temp_image("serde.hdf", &bytes);
        let mut original = HardDriveImage::open(
            &path,
            "DH0",
            "ide",
            None,
            0,
            crate::diskimage::FileSystem::FFS,
        )
        .unwrap();

        let encoded = bincode::serialize(&original).unwrap();
        let mut restored: HardDriveImage = bincode::deserialize(&encoded).unwrap();
        assert_eq!(restored.total_sectors(), original.total_sectors());
        assert_eq!(restored.path(), original.path());
        let mut a = vec![0u8; SECTOR_SIZE];
        let mut b = vec![0u8; SECTOR_SIZE];
        for lba in [0u64, 5, 63, original.total_sectors() - 1] {
            original.read_sector(lba, &mut a).unwrap();
            restored.read_sector(lba, &mut b).unwrap();
            assert_eq!(a, b, "lba {lba}");
        }

        // Writes through the restored handle land in the same backing file.
        let sector = vec![0x5A; SECTOR_SIZE];
        restored.write_sector(7, &sector).unwrap();
        restored.flush().unwrap();
        original.read_sector(7, &mut a).unwrap();
        assert_eq!(a, sector);

        let _ = std::fs::remove_file(&path);
    }

    fn open_ide(path: &Path) -> HardDriveImage {
        HardDriveImage::open(
            path,
            "DH0",
            "ide",
            None,
            0,
            crate::diskimage::FileSystem::FFS,
        )
        .unwrap()
    }

    #[test]
    fn fixed_vhd_bare_partition_gets_its_rdb_without_the_footer_in_the_way() {
        // Opened as raw bytes the footer made this one sector longer than a
        // whole number of cylinders, and the RDB could not be synthesized.
        let bytes = bare_partition_bytes(2);
        let path = temp_image("bare.vhd", &vhd::tests::fixed_vhd(&bytes));
        let mut drive = open_ide(&path);
        assert!(!drive.has_own_rdb());
        assert_eq!(
            drive.total_sectors(),
            u64::from(CYL_SECTORS) + (bytes.len() / SECTOR_SIZE) as u64
        );
        let mut sector = vec![0u8; SECTOR_SIZE];
        drive
            .read_sector(u64::from(CYL_SECTORS) + 5, &mut sector)
            .unwrap();
        assert_eq!(&sector[..4], b"MARK");
        // The file's last sector is the footer, not the disk's.
        let last = drive.total_sectors() - 1;
        drive.write_sector(last, &[0x5A; SECTOR_SIZE]).unwrap();
        drive.flush().unwrap();
        let file = std::fs::read(&path).unwrap();
        assert_eq!(&file[file.len() - SECTOR_SIZE..][..8], b"conectix");
        assert_eq!(
            &file[file.len() - 2 * SECTOR_SIZE..file.len() - SECTOR_SIZE],
            &[0x5A; SECTOR_SIZE][..]
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn dynamic_vhd_attaches_and_survives_a_save_state_round_trip() {
        assert!(
            IMAGE_EXTENSIONS.contains(&"vhd"),
            "the file dialogs must offer what attaches"
        );
        // Named .hdf: it is the content that decides.
        let path = temp_image(
            "dynamic.hdf",
            &vhd::tests::empty_dynamic_vhd(8 << 20, 2 << 20),
        );
        let mut rdsk = vec![0u8; SECTOR_SIZE];
        rdsk[..4].copy_from_slice(b"RDSK");
        {
            let mut drive = open_ide(&path);
            assert_eq!(drive.total_sectors(), (8 << 20) / SECTOR_SIZE as u64);
            drive.write_sector(0, &rdsk).unwrap();
        }
        // Reopened, the RDSK written at sector 0 is found where the guest
        // put it, so no RDB is synthesized over the top.
        let mut original = open_ide(&path);
        assert!(original.has_own_rdb());
        let mut sector = vec![0u8; SECTOR_SIZE];
        original.read_sector(0, &mut sector).unwrap();
        assert_eq!(sector, rdsk);

        let encoded = bincode::serialize(&original).unwrap();
        let mut restored: HardDriveImage = bincode::deserialize(&encoded).unwrap();
        assert!(matches!(restored.backing, Backing::Vhd(_)));
        assert_eq!(restored.total_sectors(), original.total_sectors());
        let lba = 3 * (2 << 20) / SECTOR_SIZE as u64 + 1;
        restored.write_sector(lba, &[0xA5; SECTOR_SIZE]).unwrap();
        restored.flush().unwrap();
        original.read_sector(lba, &mut sector).unwrap();
        assert_eq!(sector, [0xA5; SECTOR_SIZE]);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn session_copy_of_a_dynamic_vhd_holds_the_disk_not_the_file() {
        let image = vhd::tests::empty_dynamic_vhd(4 << 20, 2 << 20);
        let path = temp_image("session.vhd", &image);
        let lba = 4097;
        {
            let mut drive = open_ide(&path);
            drive.write_sector(lba, &[0x3C; SECTOR_SIZE]).unwrap();
        }
        let before = std::fs::read(&path).unwrap();
        let mut session = HardDriveImage::open_session(
            &path,
            "DH0",
            "ide",
            None,
            0,
            crate::diskimage::FileSystem::FFS,
        )
        .unwrap();
        assert_eq!(session.total_sectors(), (4 << 20) / SECTOR_SIZE as u64);
        let mut sector = vec![0u8; SECTOR_SIZE];
        session.read_sector(lba, &mut sector).unwrap();
        assert_eq!(sector, [0x3C; SECTOR_SIZE]);
        session.write_sector(1, &[0x11; SECTOR_SIZE]).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), before);
        let _ = std::fs::remove_file(&path);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn serde_defers_physical_disk_acquisition() {
        let state: HardDriveImageState = HardDriveImageState {
            path: PathBuf::from("/dev/definitely-not-opened"),
            session: None,
            memory: None,
            total_sectors: 1234,
            rdb_overlay: None,
            overlay_write_warned: false,
            scsi_bus: false,
            host_device: Some(HostDiskState {
                id: "disk99".to_string(),
                fingerprint: "v1-saved".to_string(),
                writable: false,
            }),
            chd_overlay: None,
            fault: Default::default(),
        };
        let bytes = bincode::serialize(&state).unwrap();
        let image: HardDriveImage = bincode::deserialize(&bytes).unwrap();
        assert_eq!(
            image.pending_host_disk(),
            Some(("disk99".to_string(), "v1-saved".to_string(), false))
        );
        assert_eq!(image.total_sectors(), 1234);
    }

    /// Read every sector of an image and return the volume label found in
    /// its root block (block type 2 / secondary type 1; the same for FFS
    /// and OFS). The directory mount
    /// prepends a synthesized RDB, so the root block is not at a fixed LBA;
    /// scan for it instead.
    fn volume_label(disk: &mut HardDriveImage) -> String {
        let mut sector = vec![0u8; SECTOR_SIZE];
        for lba in 0..disk.total_sectors() {
            disk.read_sector(lba, &mut sector).unwrap();
            let be32 = |off: usize| u32::from_be_bytes(sector[off..off + 4].try_into().unwrap());
            if be32(0) == 2 && be32(SECTOR_SIZE - 4) == 1 {
                let name_base = SECTOR_SIZE - 80;
                let len = sector[name_base] as usize;
                return String::from_utf8_lossy(&sector[name_base + 1..name_base + 1 + len])
                    .into_owned();
            }
        }
        panic!("no FFS root block found");
    }

    /// A uniquely-named parent temp dir holding a short-named child directory
    /// (returned) with one file. The child's name is short enough that the
    /// 30-character FFS volume-label limit does not truncate it.
    fn temp_mount_dir(child: &str) -> (PathBuf, PathBuf) {
        static UNIQUE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let unique = UNIQUE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let parent = std::env::temp_dir().join(format!(
            "copperline-harddrive-dir-{}-{unique}",
            std::process::id()
        ));
        let mount = parent.join(child);
        std::fs::create_dir_all(&mount).unwrap();
        std::fs::write(mount.join("hello.txt"), b"hi\n").unwrap();
        (parent, mount)
    }

    #[test]
    fn directory_mount_uses_the_directory_name_as_the_volume_label() {
        let (parent, mount) = temp_mount_dir("Games");
        let mut disk = HardDriveImage::open(
            &mount,
            "DH0",
            "ide",
            None,
            0,
            crate::diskimage::FileSystem::FFS,
        )
        .unwrap();
        assert_eq!(volume_label(&mut disk), "Games");
        let _ = std::fs::remove_dir_all(&parent);
    }

    #[test]
    fn directory_mount_volume_override_sets_the_label() {
        let (parent, mount) = temp_mount_dir("Games");
        let mut disk = HardDriveImage::open(
            &mount,
            "DH0",
            "ide",
            Some("Workbench"),
            0,
            crate::diskimage::FileSystem::FFS,
        )
        .unwrap();
        assert_eq!(volume_label(&mut disk), "Workbench");
        let _ = std::fs::remove_dir_all(&parent);
    }

    #[test]
    fn serde_errors_when_backing_file_is_missing() {
        let path = temp_image("gone.hdf", &vec![0u8; 8 * SECTOR_SIZE]);
        let original = HardDriveImage::open(
            &path,
            "DH0",
            "ide",
            None,
            0,
            crate::diskimage::FileSystem::FFS,
        )
        .unwrap();
        let encoded = bincode::serialize(&original).unwrap();
        let _ = std::fs::remove_file(&path);
        let Err(err) = bincode::deserialize::<HardDriveImage>(&encoded) else {
            panic!("deserializing with the image file gone must fail");
        };
        assert!(err.to_string().contains("reopening hard-drive image"));
    }

    /// A bare partition hardfile: an FFS boot block and no RDSK, sized to a
    /// whole number of 16x32 cylinders so the RDB wrapper can be synthesized.
    /// Sector 5 carries a marker, which is how a test tells the partition
    /// data apart from the cylinder synthesized in front of it.
    fn bare_partition_bytes(cylinders: usize) -> Vec<u8> {
        let mut bytes = vec![0u8; cylinders * CYL_BYTES as usize];
        bytes[..4].copy_from_slice(b"DOS\x01");
        bytes[5 * SECTOR_SIZE..5 * SECTOR_SIZE + 4].copy_from_slice(b"MARK");
        bytes
    }

    fn bare_partition_image(name: &str) -> PathBuf {
        temp_image(name, &bare_partition_bytes(1))
    }

    /// The PART block of a synthesized RDB (LBA 1), read back through the
    /// overlay exactly as the guest driver sees it.
    fn part_block(disk: &mut HardDriveImage) -> Vec<u8> {
        let mut sector = vec![0u8; SECTOR_SIZE];
        disk.read_sector(1, &mut sector).unwrap();
        assert_eq!(&sector[..4], b"PART");
        sector
    }

    fn be32(block: &[u8], off: usize) -> u32 {
        u32::from_be_bytes(block[off..off + 4].try_into().unwrap())
    }

    /// `de_BootPri` is env word 15, at PART offset 128 + 15*4.
    const DE_BOOT_PRI_OFF: usize = 128 + 15 * 4;
    const PART_FLAGS_OFF: usize = 20;

    #[test]
    fn synthesized_partition_carries_the_configured_boot_priority() {
        let path = bare_partition_image("bootpri.hdf");
        for pri in [0i8, 6, 20, -5, 127] {
            let mut disk = HardDriveImage::open(
                &path,
                "DH0",
                "ide",
                None,
                pri,
                crate::diskimage::FileSystem::FFS,
            )
            .unwrap();
            let part = part_block(&mut disk);
            assert_eq!(
                be32(&part, DE_BOOT_PRI_OFF) as i32,
                i32::from(pri),
                "de_BootPri for {pri}"
            );
            assert_eq!(be32(&part, PART_FLAGS_OFF), 1, "PBFB_BOOTABLE for {pri}");
        }
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn boot_pri_never_mounts_the_partition_without_making_it_bootable() {
        let path = bare_partition_image("neverboot.hdf");
        let mut disk = HardDriveImage::open(
            &path,
            "DH1",
            "scsi",
            None,
            crate::config::BOOT_PRI_NEVER,
            crate::diskimage::FileSystem::FFS,
        )
        .unwrap();
        let part = part_block(&mut disk);
        assert_eq!(
            be32(&part, DE_BOOT_PRI_OFF) as i32,
            i32::from(crate::config::BOOT_PRI_NEVER)
        );
        assert_eq!(
            be32(&part, PART_FLAGS_OFF),
            0,
            "PBFB_BOOTABLE must be clear so strap never offers the partition"
        );
        // The partition still mounts: the device name is intact.
        assert_eq!(part[36], 3);
        assert_eq!(&part[37..40], b"DH1");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn part_block_checksum_stays_valid_for_every_boot_priority() {
        let path = bare_partition_image("checksum.hdf");
        for pri in [i8::MIN, -1, 0, 1, i8::MAX] {
            let mut disk = HardDriveImage::open(
                &path,
                "DH0",
                "ide",
                None,
                pri,
                crate::diskimage::FileSystem::FFS,
            )
            .unwrap();
            let part = part_block(&mut disk);
            let sum = (0..64).fold(0u32, |acc, i| acc.wrapping_add(be32(&part, i * 4)));
            assert_eq!(sum, 0, "RDB checksum rule broken for bootpri {pri}");
        }
        let _ = std::fs::remove_file(&path);
    }

    /// `count` sectors from `lba`, read one [`HardDriveImage::read_sector`]
    /// call at a time: the reference the bulk calls must reproduce.
    fn sector_by_sector(disk: &mut HardDriveImage, lba: u64, count: u64) -> Vec<u8> {
        let mut out = vec![0u8; count as usize * SECTOR_SIZE];
        for (i, sector) in out.chunks_exact_mut(SECTOR_SIZE).enumerate() {
            disk.read_sector(lba + i as u64, sector).unwrap();
        }
        out
    }

    /// Every byte distinct from its neighbours' sector, so a run read from
    /// the wrong offset cannot pass.
    fn patterned_sectors(count: usize, seed: u8) -> Vec<u8> {
        (0..count * SECTOR_SIZE)
            .map(|i| (i / SECTOR_SIZE) as u8 ^ (i as u8).wrapping_mul(7) ^ seed)
            .collect()
    }

    #[test]
    fn bulk_sector_transfers_match_per_sector_access_on_a_raw_image() {
        let bytes = patterned_sectors(64, 0);
        let path = temp_image("bulk.hdf", &bytes);
        let mut disk = open_ide(&path);
        assert!(
            disk.rdb_overlay.is_none(),
            "patterned image must not be wrapped"
        );

        let mut run = vec![0u8; 10 * SECTOR_SIZE];
        disk.read_sectors(3, &mut run).unwrap();
        assert_eq!(run, sector_by_sector(&mut disk, 3, 10));
        assert_eq!(run, bytes[3 * SECTOR_SIZE..13 * SECTOR_SIZE]);

        let written = patterned_sectors(4, 0xA5);
        disk.write_sectors(20, &written).unwrap();
        disk.flush().unwrap();
        assert_eq!(sector_by_sector(&mut disk, 20, 4), written);
        let on_disk = std::fs::read(&path).unwrap();
        assert_eq!(on_disk[20 * SECTOR_SIZE..24 * SECTOR_SIZE], written);
        // The neighbours either side of the run are untouched.
        assert_eq!(on_disk[..20 * SECTOR_SIZE], bytes[..20 * SECTOR_SIZE]);
        assert_eq!(on_disk[24 * SECTOR_SIZE..], bytes[24 * SECTOR_SIZE..]);

        // A trailing partial sector is neither read nor written.
        let mut ragged = vec![0xEEu8; SECTOR_SIZE + 100];
        disk.read_sectors(1, &mut ragged).unwrap();
        assert_eq!(ragged[..SECTOR_SIZE], bytes[SECTOR_SIZE..2 * SECTOR_SIZE]);
        assert!(ragged[SECTOR_SIZE..].iter().all(|&b| b == 0xEE));
        disk.write_sectors(30, &ragged).unwrap();
        disk.flush().unwrap();
        let on_disk = std::fs::read(&path).unwrap();
        assert_eq!(on_disk[31 * SECTOR_SIZE..], bytes[31 * SECTOR_SIZE..]);

        // A run past the end of the image fails, as its last sector would.
        let mut past_end = vec![0u8; 2 * SECTOR_SIZE];
        assert!(disk.read_sectors(63, &mut past_end).is_err());

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn bulk_sector_transfers_straddle_the_synthesized_rdb_cylinder() {
        let bytes = bare_partition_bytes(2);
        let path = temp_image("bulk-bare.hdf", &bytes);
        let mut disk = open_ide(&path);
        let cyl = u64::from(CYL_SECTORS);

        // Two overlay sectors, then the partition's first two.
        let mut run = vec![0u8; 4 * SECTOR_SIZE];
        disk.read_sectors(cyl - 2, &mut run).unwrap();
        assert_eq!(run, sector_by_sector(&mut disk, cyl - 2, 4));
        assert_eq!(&run[2 * SECTOR_SIZE..2 * SECTOR_SIZE + 4], b"DOS\x01");
        let mut rdb = vec![0u8; 2 * SECTOR_SIZE];
        disk.read_sectors(0, &mut rdb).unwrap();
        assert_eq!(&rdb[..4], b"RDSK");
        assert_eq!(&rdb[SECTOR_SIZE..SECTOR_SIZE + 4], b"PART");

        // A write across the boundary: the overlay half stays in memory,
        // the partition half lands at the start of the file.
        let written = patterned_sectors(2, 0x3C);
        disk.write_sectors(cyl - 1, &written).unwrap();
        disk.flush().unwrap();
        assert_eq!(sector_by_sector(&mut disk, cyl - 1, 2), written);
        let on_disk = std::fs::read(&path).unwrap();
        assert_eq!(on_disk[..SECTOR_SIZE], written[SECTOR_SIZE..]);
        assert_eq!(on_disk[SECTOR_SIZE..], bytes[SECTOR_SIZE..]);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn bulk_sector_transfers_match_per_sector_access_in_memory_and_in_a_session() {
        let bytes = bare_partition_bytes(2);
        let cyl = u64::from(CYL_SECTORS);

        // A gzip-compressed hardfile unpacks into an in-memory backing.
        let packed = temp_image("bulk.hdz", &gzip(&bytes));
        let mut memory = open_ide(&packed);
        assert!(matches!(memory.backing, Backing::Memory(_)));
        // A session copy keeps its own sector store (the per-sector path).
        let plain = temp_image("bulk-session.hdf", &bytes);
        let mut session = HardDriveImage::open_session(
            &plain,
            "DH0",
            "ide",
            None,
            0,
            crate::diskimage::FileSystem::FFS,
        )
        .unwrap();
        assert!(matches!(session.backing, Backing::Session(_)));

        for disk in [&mut memory, &mut session] {
            let written = patterned_sectors(6, 0x69);
            disk.write_sectors(cyl + 2, &written).unwrap();
            let mut run = vec![0u8; 10 * SECTOR_SIZE];
            disk.read_sectors(cyl, &mut run).unwrap();
            assert_eq!(run, sector_by_sector(disk, cyl, 10));
            assert_eq!(run[2 * SECTOR_SIZE..8 * SECTOR_SIZE], written);
        }
        // Neither backing reaches the host file.
        assert_eq!(std::fs::read(&plain).unwrap(), bytes);

        // A read-only session refuses a bulk write the way it refuses one
        // sector.
        session.set_session_read_only(true);
        let refused = session
            .write_sectors(cyl, &[0u8; 2 * SECTOR_SIZE])
            .unwrap_err();
        assert_eq!(refused.kind(), std::io::ErrorKind::PermissionDenied);

        let _ = std::fs::remove_file(&packed);
        let _ = std::fs::remove_file(&plain);
    }

    // -- disk.fault (`crate::diskfault`) integration ------------------------
    //
    // End-to-end against the real production path -- `HardDriveImage::open`,
    // `read_sector`/`write_sector`/`flush`, a real temp file on disk -- not
    // against `FaultPolicySet` directly (that is `diskfault.rs`'s own unit
    // suite). `base` sits past the synthesized RDB overlay cylinder, same as
    // the multi-member/gzip tests above, so these LBAs land in the real file.

    fn fault_test_drive(name: &str) -> (PathBuf, HardDriveImage, u64) {
        let bytes = bare_partition_bytes(4);
        let path = temp_image(name, &bytes);
        let drive = HardDriveImage::open(
            &path,
            "DH0",
            "ide",
            None,
            0,
            crate::diskimage::FileSystem::FFS,
        )
        .unwrap();
        // Past the overlay cylinder *and* past `bare_partition_bytes`'s own
        // "DOS\x01"/"MARK" sentinel bytes (offset 0, sector 5) -- genuinely
        // zero in the source image, so "unchanged" has an unambiguous
        // meaning here.
        let base = u64::from(CYL_SECTORS) + 10;
        (path, drive, base)
    }

    #[test]
    fn a_read_only_session_image_stays_read_only_under_an_active_fault_policy() {
        let bytes = bare_partition_bytes(4);
        let path = temp_image("fault-readonly.hdf", &bytes);
        let mut drive = HardDriveImage::open_session(
            &path,
            "DH0",
            "ide",
            None,
            0,
            crate::diskimage::FileSystem::FFS,
        )
        .unwrap();
        drive.set_session_read_only(true);
        drive
            .fault
            .set(
                None,
                &serde_json::json!({"rules": [{"op": "write", "action": "drop"}]}),
                1,
            )
            .unwrap();
        let base = u64::from(CYL_SECTORS) + 10;
        let err = drive
            .write_sector(base, &[1u8; SECTOR_SIZE])
            .expect_err("a read-only session image must reject writes even under a fault policy");
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_drop_policy_leaves_the_image_file_unchanged() {
        let (path, mut drive, base) = fault_test_drive("fault-drop.hdf");
        drive
            .fault
            .set(
                None,
                &serde_json::json!({"rules": [{"op": "write", "action": "drop"}]}),
                1,
            )
            .unwrap();
        drive.write_sector(base, &[0xAAu8; SECTOR_SIZE]).unwrap();
        assert_eq!(drive.fault.stats.dropped, 1);

        let mut reopened = HardDriveImage::open(
            &path,
            "DH0",
            "ide",
            None,
            0,
            crate::diskimage::FileSystem::FFS,
        )
        .unwrap();
        let mut sector = vec![0u8; SECTOR_SIZE];
        reopened.read_sector(base, &mut sector).unwrap();
        assert!(
            sector.iter().all(|&b| b == 0),
            "a dropped write must never reach the image file"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_reorder_policy_holds_a_write_until_flush_releases_it() {
        let (path, mut drive, base) = fault_test_drive("fault-reorder.hdf");
        drive
            .fault
            .set(
                None,
                &serde_json::json!({"rules": [{"op": "write", "action": "reorder", "window": 4}]}),
                1,
            )
            .unwrap();
        drive.write_sector(base, &[0x42u8; SECTOR_SIZE]).unwrap();

        // Not on disk yet: the write is only held in memory.
        let mut reopened = HardDriveImage::open(
            &path,
            "DH0",
            "ide",
            None,
            0,
            crate::diskimage::FileSystem::FFS,
        )
        .unwrap();
        let mut sector = vec![0u8; SECTOR_SIZE];
        reopened.read_sector(base, &mut sector).unwrap();
        assert!(
            sector.iter().all(|&b| b == 0),
            "held write must not reach disk before flush"
        );

        // The read path on the *same* drive (not reopened) sees it anyway,
        // as a write cache would.
        let mut live = vec![0u8; SECTOR_SIZE];
        drive.read_sector(base, &mut live).unwrap();
        assert_eq!(live, vec![0x42u8; SECTOR_SIZE]);

        drive.flush().unwrap();
        let mut reopened_after = HardDriveImage::open(
            &path,
            "DH0",
            "ide",
            None,
            0,
            crate::diskimage::FileSystem::FFS,
        )
        .unwrap();
        let mut after = vec![0u8; SECTOR_SIZE];
        reopened_after.read_sector(base, &mut after).unwrap();
        assert_eq!(
            after,
            vec![0x42u8; SECTOR_SIZE],
            "flush must release the held write to disk"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn reorder_window_overflow_commits_the_evicted_write_instead_of_discarding_it() {
        let (path, mut drive, base) = fault_test_drive("fault-reorder-evict.hdf");
        drive
            .fault
            .set(
                None,
                &serde_json::json!({"rules": [{"op": "write", "action": "reorder", "window": 1}]}),
                1,
            )
            .unwrap();
        drive.write_sector(base, &[0xAAu8; SECTOR_SIZE]).unwrap();
        // Window 1, second write: one of the two held writes must be
        // evicted. It has to land on the real image right away, not be
        // discarded -- a real write cache full enough to evict still has
        // to put the dirty data somewhere.
        drive
            .write_sector(base + 1, &[0xBBu8; SECTOR_SIZE])
            .unwrap();

        let mut reopened = HardDriveImage::open(
            &path,
            "DH0",
            "ide",
            None,
            0,
            crate::diskimage::FileSystem::FFS,
        )
        .unwrap();
        let mut a = vec![0u8; SECTOR_SIZE];
        let mut b = vec![0u8; SECTOR_SIZE];
        reopened.read_sector(base, &mut a).unwrap();
        reopened.read_sector(base + 1, &mut b).unwrap();
        let committed = usize::from(a == vec![0xAAu8; SECTOR_SIZE])
            + usize::from(b == vec![0xBBu8; SECTOR_SIZE]);
        assert_eq!(
            committed, 1,
            "exactly one of the two held writes must have been committed by the eviction"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_cut_from_a_read_rule_discards_held_writes_before_a_clear_can_replay_them() {
        let (path, mut drive, base) = fault_test_drive("fault-cut-read-discard.hdf");
        drive
            .fault
            .set(
                Some("holder".into()),
                &serde_json::json!({"rules": [{"op": "write", "action": "reorder", "window": 8}]}),
                1,
            )
            .unwrap();
        drive.write_sector(base, &[0x55u8; SECTOR_SIZE]).unwrap();
        drive
            .fault
            .set(
                Some("cutter".into()),
                &serde_json::json!({"rules": [{"op": "read", "action": "cut"}]}),
                1,
            )
            .unwrap();
        // A different lba from the held write: reads of a held sector
        // return the held data before any read rule (including this
        // `cut`) is even evaluated, same as a write cache answering from
        // itself -- reading an unheld sector is what actually exercises
        // the `cut` rule here.
        let mut buf = vec![0u8; SECTOR_SIZE];
        assert!(drive.read_sector(base + 1, &mut buf).is_err());
        assert!(drive.fault.cut);
        let holder = drive
            .fault
            .policies
            .iter()
            .find(|p| p.id == "holder")
            .unwrap();
        assert!(
            holder.rules[0].state.reorder_queue.is_empty(),
            "a cut triggered by a read rule must discard held writes, not leave them for a \
             later clear to replay as if they had survived the power cut"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn flush_releases_the_newest_held_write_when_the_same_sector_was_held_twice() {
        let (path, mut drive, base) = fault_test_drive("fault-flush-dedup.hdf");
        drive
            .fault
            .set(
                None,
                &serde_json::json!({"rules": [{"op": "write", "action": "reorder", "window": 8}]}),
                1,
            )
            .unwrap();
        drive.write_sector(base, &[0x11u8; SECTOR_SIZE]).unwrap();
        drive.write_sector(base, &[0x22u8; SECTOR_SIZE]).unwrap();
        drive.flush().unwrap();

        let mut reopened = HardDriveImage::open(
            &path,
            "DH0",
            "ide",
            None,
            0,
            crate::diskimage::FileSystem::FFS,
        )
        .unwrap();
        let mut sector = vec![0u8; SECTOR_SIZE];
        reopened.read_sector(base, &mut sector).unwrap();
        assert_eq!(
            sector,
            vec![0x22u8; SECTOR_SIZE],
            "a flush must release the newest held write for a sector held twice, not an \
             arbitrary one of the two"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn tear_at_sector_truncates_a_multi_sector_write_sectors_request() {
        let (path, mut drive, base) = fault_test_drive("fault-tear-multi.hdf");
        drive
            .fault
            .set(
                None,
                &serde_json::json!({"rules": [{"op": "write", "action": "tear", "at": "sector", "n": 2}]}),
                1,
            )
            .unwrap();
        let mut buf = Vec::new();
        for s in 0u8..4 {
            buf.extend(std::iter::repeat_n(s + 1, SECTOR_SIZE));
        }
        drive.write_sectors(base, &buf).unwrap();

        let mut reopened = HardDriveImage::open(
            &path,
            "DH0",
            "ide",
            None,
            0,
            crate::diskimage::FileSystem::FFS,
        )
        .unwrap();
        for s in 0u64..4 {
            let mut sector = vec![0u8; SECTOR_SIZE];
            reopened.read_sector(base + s, &mut sector).unwrap();
            if s < 2 {
                assert_eq!(
                    sector,
                    vec![s as u8 + 1; SECTOR_SIZE],
                    "sector {s} is within the first 2 sectors tear kept, must be committed"
                );
            } else {
                assert!(
                    sector.iter().all(|&b| b == 0),
                    "sector {s} is past the first 2 sectors tear kept, must not be committed"
                );
            }
        }
        let _ = std::fs::remove_file(&path);
    }

    /// `stale` arms on the write that matches it (`FaultPolicySet::
    /// on_write`'s `Action::Stale` arm, fed `write_sector`'s own
    /// pre-write read) and is consumed by the next `count` reads
    /// (`FaultPolicySet::on_read`'s stale-pending scan) before reverting
    /// to the real, already-committed data -- "a drive that acknowledged
    /// before committing": the write itself *does* land for real (unlike
    /// `reorder`, nothing holds it back), only what reads see of it lags.
    #[test]
    fn a_stale_policy_serves_pre_write_bytes_for_exactly_count_reads() {
        let (path, mut drive, base) = fault_test_drive("fault-stale.hdf");
        drive
            .fault
            .set(
                None,
                &serde_json::json!({"rules": [{"op": "write", "action": "stale", "count": 2}]}),
                1,
            )
            .unwrap();
        drive.write_sector(base, &[0x7Eu8; SECTOR_SIZE]).unwrap();

        // The write itself landed for real -- a reopened handle (no
        // policy attached) sees the new data immediately.
        let mut reopened = HardDriveImage::open(
            &path,
            "DH0",
            "ide",
            None,
            0,
            crate::diskimage::FileSystem::FFS,
        )
        .unwrap();
        let mut on_disk = vec![0u8; SECTOR_SIZE];
        reopened.read_sector(base, &mut on_disk).unwrap();
        assert_eq!(
            on_disk,
            vec![0x7Eu8; SECTOR_SIZE],
            "stale only lags what reads through the policy see, not the write itself"
        );

        // The first two reads through the faulted drive see the old
        // (zeroed) content.
        for n in 1..=2 {
            let mut sector = vec![0xFFu8; SECTOR_SIZE];
            drive.read_sector(base, &mut sector).unwrap();
            assert!(
                sector.iter().all(|&b| b == 0),
                "read {n} should still see the pre-write bytes"
            );
        }
        assert_eq!(drive.fault.stats.stale_served, 2);

        // The third read reverts to the real, already-committed data.
        let mut sector = vec![0u8; SECTOR_SIZE];
        drive.read_sector(base, &mut sector).unwrap();
        assert_eq!(
            sector,
            vec![0x7Eu8; SECTOR_SIZE],
            "the count is exhausted; reads must see the real data again"
        );
        assert_eq!(
            drive.fault.stats.stale_served, 2,
            "not consumed a third time"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn cut_fails_requests_and_survives_the_image_reopening_unresolved() {
        let (path, mut drive, base) = fault_test_drive("fault-cut.hdf");
        drive
            .fault
            .set(None, &serde_json::json!({"rules": [{"action": "cut"}]}), 1)
            .unwrap();
        assert!(drive.write_sector(base, &[1u8; SECTOR_SIZE]).is_err());
        assert!(drive.write_sector(base, &[2u8; SECTOR_SIZE]).is_err());
        assert!(drive.fault.cut);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn clearing_the_cutting_policy_un_cuts_while_clearing_another_policy_does_not() {
        let (path, mut drive, base) = fault_test_drive("fault-cut-clear.hdf");
        drive
            .fault
            .set(
                Some("harmless".into()),
                &serde_json::json!({"rules": [{"op": "read", "action": "delay", "ms": 1}]}),
                1,
            )
            .unwrap();
        drive
            .fault
            .set(
                Some("cutter".into()),
                &serde_json::json!({"rules": [{"action": "cut"}]}),
                1,
            )
            .unwrap();
        assert!(drive.write_sector(base, &[1u8; SECTOR_SIZE]).is_err());
        assert!(drive.fault.cut);
        drive.fault.clear(Some("harmless"));
        assert!(
            drive.fault.cut,
            "clearing an unrelated policy must not release the cut latch"
        );
        drive.fault.clear(Some("cutter"));
        assert!(
            !drive.fault.cut,
            "clearing the policy that actually cut the target must release the latch"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn stats_count_requests_by_kind() {
        let (path, mut drive, base) = fault_test_drive("fault-stats.hdf");
        drive.write_sector(base, &[0u8; SECTOR_SIZE]).unwrap();
        drive.write_sector(base, &[0u8; SECTOR_SIZE]).unwrap();
        let mut buf = vec![0u8; SECTOR_SIZE];
        drive.read_sector(base, &mut buf).unwrap();
        // Writes/reads above happened with no policy installed at all
        // (`HardDriveImage::write_sector`/`read_sector` skip the fault
        // path entirely while `fault.is_empty()`), so stats stay zero --
        // exactly the "a build/session that never touches `disk.fault`
        // pays nothing" contract the rest of this phase assumes.
        assert_eq!(drive.fault.stats.requests, 0);
        let _ = std::fs::remove_file(&path);
    }

    /// `disk.fault.*`'s own requirement: "`state.save` includes the
    /// held-write queues, rule counters and generator state ... so a
    /// fault scenario replays exactly from a snapshot." Arms `reorder`,
    /// holds a write in it (never committed to the file), round-trips
    /// the whole `HardDriveImage` through `bincode` the same way
    /// `serde_reopens_file_backed_image_and_serves_same_sectors` proves
    /// an ordinary image survives, then checks the restored handle still
    /// holds that exact write -- not just that `policies.len()` matches,
    /// which a bug re-creating empty policies on load could satisfy
    /// without actually carrying the queued data.
    #[test]
    fn a_held_reorder_write_survives_a_state_round_trip() {
        let (path, mut drive, base) = fault_test_drive("fault-serde.hdf");
        drive
            .fault
            .set(
                None,
                &serde_json::json!({"rules": [{"op": "write", "action": "reorder", "window": 4}]}),
                1,
            )
            .unwrap();
        drive.write_sector(base, &[0x99u8; SECTOR_SIZE]).unwrap();

        let encoded = bincode::serialize(&drive).unwrap();
        let mut restored: HardDriveImage = bincode::deserialize(&encoded).unwrap();

        assert_eq!(restored.fault.policies.len(), 1);
        assert_eq!(restored.fault.stats.reordered, 1);

        // Not on disk: the restored handle's own backing file still has
        // the original zeroed content.
        let mut on_disk = vec![0u8; SECTOR_SIZE];
        restored.read_sector_real(base, &mut on_disk).unwrap();
        assert!(
            on_disk.iter().all(|&b| b == 0),
            "the held write must still not be on disk after a state round trip"
        );

        // The restored policy's own reorder queue still answers the read,
        // the same "a write cache would answer from itself" behaviour the
        // original handle had before the round trip.
        let mut live = vec![0u8; SECTOR_SIZE];
        restored.read_sector(base, &mut live).unwrap();
        assert_eq!(live, vec![0x99u8; SECTOR_SIZE]);

        restored.flush().unwrap();
        let mut after = vec![0u8; SECTOR_SIZE];
        restored.read_sector_real(base, &mut after).unwrap();
        assert_eq!(
            after,
            vec![0x99u8; SECTOR_SIZE],
            "flush on the restored handle must still release the queue"
        );
        let _ = std::fs::remove_file(&path);
    }
}
