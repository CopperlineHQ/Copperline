//! Host-filesystem service: mount host directories as AmigaDOS volumes
//! (`HOSTFS0:`, `HOSTFS1:`, ...).
//!
//! The guest side is a tiny handler (see `guest/services/`) mapped into the
//! Copperline services board together with a mount table and a hand-built
//! DiagArea. DiagPoint only patches a Romtag into the retained diag copy;
//! Kickstart's cold-start resident scan calls its rt_Init once DOS-list
//! surgery is actually safe, and rt_Init builds one DeviceNode per mount
//! table entry and `AddBootNode`s it (a hand-built BootNode `Enqueue()`d on
//! `eb_MountList` on Kickstart 1.3's V34 expansion.library, which has no
//! `AddBootNode`), so DOS mounts the devices at boot and starts the handler
//! process on first reference -- or, for the winning boot candidate, at
//! boot time itself, on Kickstart 1.3 same as 2.0+.
//! The handler forwards every DosPacket to [`FilesysBoard`] by writing its
//! address to the unit's doorbell register in the board window (the board is
//! a [`crate::zorro_device::ZorroDevice`], like the A4091); all ACTION_*
//! semantics are implemented here against the host filesystem, with results
//! written straight into guest memory. Each mount unit has its own register
//! bank, so the per-unit handler processes never synchronize with each other.
//!
//! Guest-visible objects the handler must hand out (FileLocks) are allocated
//! from a pool inside the board window, so the host never has to call
//! AllocMem in the guest.
//!
//! The same board carries the clipboard unit (`[clipboard] share`): a
//! mount-table entry of its own kind whose handler process runs the guest
//! clipboard bridge instead of a packet pump, against the register bank and
//! transfer windows in [`crate::clipboard`].

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Writes and closes the filesys units have completed, process-wide and never
/// reset (save-state loads included). Host code waiting for a file the guest
/// writes, such as the `--run` completion marker, re-reads it only after this
/// changes: a stale count can cost an extra read but never miss a write.
static HOST_WRITE_GENERATION: AtomicU64 = AtomicU64::new(0);

/// The current [`HOST_WRITE_GENERATION`].
pub fn host_write_generation() -> u64 {
    HOST_WRITE_GENERATION.load(Ordering::Relaxed)
}

/// Record a completed write or close (see [`HOST_WRITE_GENERATION`]).
pub(crate) fn note_host_write() {
    HOST_WRITE_GENERATION.fetch_add(1, Ordering::Relaxed);
}

use m68k::AddressBus;

use crate::amigaos::dos::*;
use crate::clipboard::{self, ClipboardService};
use crate::memory::Memory;
use crate::zorro_device::{DeviceHost, ZorroDevice};

/// The guest-side handler ROM (see `guest/services/README.md`).
pub const FILESYS_HANDLER: &[u8] = include_bytes!("../assets/services/services_rom.bin");

// Board-window layout. Keep in sync with `guest/services/copperline_board.h`; the unit
// tests lock it.
/// Handler code offset; the two longwords before it are a fake seglist header
/// (length, next = 0) so `dn_SegList = (base + 4) >> 2`.
pub const ROM_OFFSET: usize = 0x0008;
/// Mount table: u16 count, then fixed-size NUL-terminated device names,
/// each entry's last byte its kind (`clipboard::MOUNT_KIND_*`).
pub const MOUNTS_OFFSET: usize = 0x3800;
pub const MOUNT_ENTRY_SIZE: usize = 32;
const MOUNT_KIND_OFFSET: usize = MOUNT_ENTRY_SIZE - 1;
/// Maximum host mounts (units), and the divisor for each unit's fixed
/// board-window lock-pool slice.
pub const MOUNT_MAX_COUNT: usize = 8;

/// Most files one mount keeps open at once. Each is a host descriptor, and
/// those are a process-wide resource the emulator also needs for its own
/// images, save states and sockets; a guest that leaks handles must run out
/// of its own allowance first. Far above what AmigaDOS software holds open
/// (a handle costs the guest a FileHandle and a buffer of its own RAM).
const MAX_OPEN_FILES: usize = 96;

/// Most unfinished ExAll() scans one mount remembers. A scan the caller
/// abandons without ExAllEnd() (which only exists from V39) is never
/// finished, so the oldest is forgotten when a new one would exceed this.
const MAX_EXALL_SCANS: usize = 32;
/// Longest AmigaDOS volume label: a DosList BSTR holds 30 bytes.
pub const VOLUME_NAME_MAX: usize = 30;

/// Why `name` would not work as an AmigaDOS volume label, or `None` if it
/// would. Shared by the config validator and the launcher's name editor so
/// the GUI cannot save a name the config would reject.
pub fn volume_name_error(name: &str) -> Option<String> {
    if name.is_empty() {
        Some("volume name must not be empty".to_string())
    } else if name.len() > VOLUME_NAME_MAX {
        Some(format!(
            "volume name {name:?} is too long ({} bytes; max {VOLUME_NAME_MAX})",
            name.len()
        ))
    } else if name.contains([':', '/', '\0']) {
        Some(format!(
            "volume name {name:?} contains an invalid character (no ':' '/' or NUL)"
        ))
    } else {
        None
    }
}
/// The DiagArea (`BoardSpec::copperline_services` points er_InitDiagVec
/// here): embedded in the handler ROM at +0x40, like real autoboot boards
/// carry theirs in the device ROM (see `_diag_area` in entry.s).
pub const DIAG_OFFSET: u16 = ROM_OFFSET as u16 + 0x40;
/// Per-unit volume DosList nodes, built by the host at handler startup and
/// AddDosEntry'd by the guest handler (TRAP_RES_ADDVOLUME).
const VOLUMES_OFFSET: u32 = 0x7000;
const VOLUME_SLOT_SIZE: u32 = 128;
/// Per-unit FileSysStartupMsg (dn_Startup points here), written by the host
/// at expansion init so the Early Startup boot menu displays a device name,
/// unit, and dostype instead of dereferencing garbage. The shared display
/// device name (BSTR) and DosEnvec follow the 16 slots.
const FSSM_OFFSET: u32 = 0x7800;
const FSSM_SLOT_SIZE: u32 = 16;
const FSSM_DEVNAME_OFFSET: u32 = 0x7900;
/// Per-unit DosEnvec slots (each mount has its own de_BootPri).
const FSSM_ENVEC_OFFSET: u32 = 0x7940;
const ENVEC_SLOT_SIZE: u32 = 68; // sizeof(DosEnvec)
/// Host-managed pool for guest-visible objects (FileLocks), through the end
/// of the 64K window. The guest never touches it.
const POOL_OFFSET: u32 = 0x8000;
const POOL_END: u32 = 0x1_0000;
/// FileLock is 20 bytes; keep slots longword-aligned.
const LOCK_SLOT_SIZE: u32 = 24;

// REG_RESULT values; see guest/services/copperline_board.h.
const RES_REPLY: u32 = 0;
const RES_ADDVOLUME: u32 = 2;
const RES_DIE: u32 = 3;

// Host registers: one bank of longword registers per mount unit, so each
// handler process owns its bank and no locking is needed between them.
// Registers with a write side effect sit alone on a 16-byte boundary, so
// nothing else is disturbed even if a future CPU model bursts whole cache
// lines at the window (today a Device-backed window is cache-inhibited and
// never accessed wider than a longword).
const REGS_OFFSET: u32 = 0x7C00;
const REG_BANK_SIZE: u32 = 0x40;
/// Write: DosPacket APTR. The doorbell: the packet is handled synchronously
/// within the write, with dp_Res1/dp_Res2 filled and RESULT/ARG latched
/// before the next guest instruction runs.
const REG_DOSPKT: u32 = 0x00;
/// Write: the handler process MsgPort APTR, once at process startup; cleared
/// to 0 when the process exits. Nonzero means the unit is live.
const REG_MSGPORT: u32 = 0x10;
/// Read: what the handler must do with the packet just rung in (RES_*).
const REG_RESULT: u32 = 0x20;
/// Read: the volume DosList node APTR for RES_ADDVOLUME / RES_DIE.
const REG_ARG: u32 = 0x30;
/// Write: expansion-init strobe, value = the board base (DiagPoint's A0).
/// Global rather than per-unit: it runs before any handler process exists,
/// so it cannot race.
const DIAG_DOORBELL: u32 = 0x7E00;

/// The id_DiskType (and volume node dol_DiskType) a host directory reports:
/// 'DOS\1', a plain FFS hard disk, as the UAE filesys does. Software asks
/// for a DOS\x type before it will use a volume: the Video Toaster's file
/// browser (the project editor's Grazer, which is also its load and save
/// requester) drops every volume whose Info() type is not DOS\0-DOS\5,
/// FLY\0 or MSD\0, and its framestore free-space count gives up on any
/// other; C:Info calls anything else an unreadable disk. (An earlier
/// 'CLFS' type hid every host volume from the Toaster.)
const ID_HOSTFS_DISK: u32 = 0x444F_5301;

/// One `[[filesys]]` entry: a host directory exported as an AmigaDOS
/// device `HOSTFS<n>:` with the given volume name.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MountSpec {
    pub path: PathBuf,
    pub volume: String,
    /// AddBootNode priority: -128 = mounted but never a boot candidate
    /// (the default); higher beats other boot devices in strap's ranking.
    pub boot_pri: i8,
    /// Refuse every write, answering like a write-protected disk. Off by
    /// default: the mount is the host directory, and the guest can change it.
    pub readonly: bool,
}

impl MountSpec {
    fn host_binding(&self) -> crate::hostbind::Kind {
        if self.readonly {
            crate::hostbind::Kind::DirectoryReadOnly
        } else {
            crate::hostbind::Kind::DirectoryReadWrite
        }
    }
}

/// DOS device name of mount `unit` (`HOSTFS0`, `HOSTFS1`, ...).
pub fn device_name(unit: usize) -> String {
    format!("HOSTFS{unit}")
}

/// Build the 64K board window: fake seglist header, the handler ROM (which
/// embeds the DiagArea), and the mount table -- the HOSTFS mounts and, with
/// `clipboard`, the clipboard unit's HOSTCLIP entry after them.
pub fn board_image(mounts: &[MountSpec], clipboard: bool) -> Vec<u8> {
    assert!(ROM_OFFSET + FILESYS_HANDLER.len() <= MOUNTS_OFFSET);
    assert!(mounts.len() <= MOUNT_MAX_COUNT);
    let mut img = vec![0u8; 0x1_0000];

    // Fake seglist: length in longwords at +0 (unused by DOS for handlers,
    // but kept sane), next-segment BPTR = 0 at +4, code at +8.
    let seg_longs = ((ROM_OFFSET + FILESYS_HANDLER.len()) / 4) as u32;
    img[0..4].copy_from_slice(&seg_longs.to_be_bytes());
    img[ROM_OFFSET..ROM_OFFSET + FILESYS_HANDLER.len()].copy_from_slice(FILESYS_HANDLER);

    // Mount table: u16 count, then MOUNT_ENTRY_SIZE-byte NUL-terminated
    // device names with the kind byte last.
    let m = MOUNTS_OFFSET;
    let mut entries: Vec<(String, u8)> = (0..mounts.len())
        .map(|i| (device_name(i), clipboard::MOUNT_KIND_FILESYS))
        .collect();
    if clipboard {
        entries.push((
            clipboard::DEVICE_NAME.to_string(),
            clipboard::MOUNT_KIND_CLIPBOARD,
        ));
    }
    img[m..m + 2].copy_from_slice(&(entries.len() as u16).to_be_bytes());
    for (i, (name, kind)) in entries.iter().enumerate() {
        let at = m + 2 + i * MOUNT_ENTRY_SIZE;
        img[at..at + name.len()].copy_from_slice(name.as_bytes());
        img[at + MOUNT_KIND_OFFSET] = *kind;
    }

    img
}

/// Which register bank a window offset addresses.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Bank {
    /// A HOSTFS mount unit's bank.
    Unit(usize),
    /// The clipboard unit's bank (`clipboard::CLIP_REGS_OFFSET`).
    Clipboard,
}

/// DosList surgery the guest handler performs after replying a packet
/// (only guest code may take the DosList semaphore); maps to a TRAP_RES_*
/// code with the node address in A0.
enum GuestOp {
    /// AddDosEntry the volume node the host built.
    AddVolume(u32),
    /// ACTION_DIE: RemDosEntry the volume node, then exit the process.
    Die(u32),
}

/// A handed-out FileLock: the path relative to its unit's mount root (empty =
/// the root itself). Keyed by the guest address of the FileLock structure in
/// the board-window pool, and always stored in its owning unit.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct LockRec {
    rel: PathBuf,
}

/// One ExAll() enumeration in flight: the directory (relative to the mount
/// root), its listing snapshotted when the scan began, and the next entry to
/// deliver. The UAE filesys keeps an open host directory handle here instead;
/// a snapshot has the same point-in-time semantics without a live descriptor.
struct ExAllScan {
    rel: PathBuf,
    names: Vec<std::ffi::OsString>,
    next: usize,
}

/// eac_LastKey poison stored after a finished scan, so an ExAll() called again
/// without resetting the control structure fails cleanly instead of resuming a
/// freed scan. Same sentinel as the UAE filesys.
const EXALL_END: u32 = 0xDE11_11AD;

/// One unit's slice of the board-window FileLock pool: a bump cursor over the
/// board-relative range up to `end`, plus a free list of recycled absolute
/// addresses. Slices are fixed and non-overlapping (see `set_mounts`), so units
/// never share allocator state.
#[derive(serde::Serialize, serde::Deserialize)]
struct LockPool {
    /// Board-relative bump cursor.
    next: u32,
    /// Board-relative end of this unit's slice.
    end: u32,
    /// Recycled slot addresses (absolute), reused before bumping.
    free: Vec<u32>,
}

impl LockPool {
    fn new(base: u32, end: u32) -> Self {
        Self {
            next: base,
            end,
            free: Vec::new(),
        }
    }

    /// Hand out one `LOCK_SLOT_SIZE` slot as an absolute guest address, or None
    /// once this unit's slice is exhausted.
    fn alloc(&mut self, board_base: u32) -> Option<u32> {
        self.free.pop().or_else(|| {
            (self.next + LOCK_SLOT_SIZE <= self.end).then(|| {
                let addr = board_base + self.next;
                self.next += LOCK_SLOT_SIZE;
                addr
            })
        })
    }

    /// Return a freed slot (absolute address) for reuse.
    fn release(&mut self, addr: u32) {
        self.free.push(addr);
    }
}

const MAX_CACHED_DIRS: usize = 256;

fn with_ascii_lower<R>(s: &str, f: impl FnOnce(&str) -> R) -> R {
    if s.bytes().all(|b| !b.is_ascii_uppercase()) {
        f(s)
    } else {
        let mut buf = [0u8; 128];
        if let Some(slice) = buf.get_mut(..s.len()) {
            slice.copy_from_slice(s.as_bytes());
            slice.make_ascii_lowercase();
            if let Ok(lower_str) = std::str::from_utf8(slice) {
                return f(lower_str);
            }
        }
        f(&s.to_ascii_lowercase())
    }
}

#[derive(Default)]
struct DirCache {
    exact: HashMap<String, Option<std::sync::Arc<std::ffi::OsString>>>,
    folded: HashMap<String, Option<std::sync::Arc<std::ffi::OsString>>>,
    /// The directory's modification time when the misses in `exact` were
    /// recorded. They hold only while it still reads the same: the host
    /// can add a file at any time, and that moves it.
    misses_as_of: Option<std::time::SystemTime>,
}

/// How long a directory must have been left alone before a miss in it is
/// remembered. A change shows as a new modification time only if it lands
/// in a later tick of the filesystem's clock than the last one, and the
/// coarsest in use (FAT) ticks every two seconds.
const MISS_SETTLE: std::time::Duration = std::time::Duration::from_secs(3);

fn dir_mtime(dir: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(dir).ok()?.modified().ok()
}

/// The directory's modification time, when it is far enough in the past
/// that any later change is certain to move it.
fn settled_mtime(dir: &Path) -> Option<std::time::SystemTime> {
    let mtime = dir_mtime(dir)?;
    let age = std::time::SystemTime::now().duration_since(mtime).ok()?;
    (age >= MISS_SETTLE).then_some(mtime)
}

#[derive(Default)]
struct LruPathCache {
    dirs: HashMap<PathBuf, DirCache>,
    dir_order: VecDeque<PathBuf>,
}

impl LruPathCache {
    fn get(
        &mut self,
        dir: &Path,
        comp: &str,
    ) -> Option<Option<std::sync::Arc<std::ffi::OsString>>> {
        let dir_cache = self.dirs.get_mut(dir)?;
        if let Some(res) = dir_cache.exact.get(comp) {
            let res = res.clone();
            Self::touch_dir_order(&mut self.dir_order, dir);
            return Some(res);
        }
        let res = with_ascii_lower(comp, |lower| dir_cache.folded.get(lower).cloned())?;
        Self::touch_dir_order(&mut self.dir_order, dir);
        Some(res)
    }

    fn touch_dir_order(dir_order: &mut VecDeque<PathBuf>, dir: &Path) {
        if dir_order.back().map(|b| b.as_path()) != Some(dir) {
            if let Some(pos) = dir_order.iter().position(|d| d == dir) {
                let d = dir_order.remove(pos).unwrap();
                dir_order.push_back(d);
            }
        }
    }

    fn insert(&mut self, dir: &Path, comp: &str, result: Option<std::ffi::OsString>) {
        let arc_res = result.map(std::sync::Arc::new);
        if !self.dirs.contains_key(dir) {
            if self.dir_order.len() >= MAX_CACHED_DIRS {
                if let Some(oldest) = self.dir_order.pop_front() {
                    self.dirs.remove(&oldest);
                }
            }
            self.dir_order.push_back(dir.to_path_buf());
            self.dirs.insert(dir.to_path_buf(), DirCache::default());
        }
        if let Some(dir_cache) = self.dirs.get_mut(dir) {
            dir_cache.exact.insert(comp.to_string(), arc_res.clone());
            if let Some(ref res) = arc_res {
                let res_str = res.to_string_lossy();
                dir_cache.exact.insert(res_str.to_string(), arc_res.clone());
                if comp != res_str.as_ref() {
                    with_ascii_lower(comp, |lower| {
                        dir_cache.folded.insert(lower.to_string(), arc_res.clone());
                    });
                }
            }
        }
    }

    /// Remember that `comp` is not in `dir`, as of the modification time
    /// `as_of` the directory had before it was scanned. Misses recorded
    /// under another time are from a directory that has changed since.
    fn insert_miss(&mut self, dir: &Path, comp: &str, as_of: std::time::SystemTime) {
        self.insert(dir, comp, None);
        if let Some(dir_cache) = self.dirs.get_mut(dir) {
            if dir_cache.misses_as_of != Some(as_of) {
                dir_cache
                    .exact
                    .retain(|name, hit| hit.is_some() || name == comp);
                dir_cache.misses_as_of = Some(as_of);
            }
        }
    }

    /// Whether the misses remembered for `dir` are still good: the
    /// directory reads the same modification time as when they were
    /// recorded.
    fn misses_hold(&self, dir: &Path) -> bool {
        self.dirs
            .get(dir)
            .and_then(|dir_cache| dir_cache.misses_as_of)
            .is_some_and(|as_of| dir_mtime(dir) == Some(as_of))
    }

    fn invalidate_dir(&mut self, dir: &Path) {
        if self.dirs.remove(dir).is_some() {
            if let Some(pos) = self.dir_order.iter().position(|d| d == dir) {
                self.dir_order.remove(pos);
            }
        }
    }
}

/// Per-mount state: the immutable [`MountSpec`] from config plus everything the
/// handler learns or hands out at run time, including this unit's slice of the
/// board-window lock pool. `FilesysBoard` owns one per unit, indexed by unit
/// number, so all per-unit state lives in one place and the packet handler is
/// a method on the unit.
#[derive(serde::Serialize, serde::Deserialize)]
struct FilesysUnit {
    /// Unit number: this mount's `HOSTFS<index>` device and board-window slot.
    index: usize,
    mount: MountSpec,
    /// Handler MsgPort, captured from the startup packet; stamped into the
    /// dn_Task/dol_Task/fl_Task fields DOS uses to reach the handler.
    port: Option<u32>,
    /// Guest address of the DeviceNode (from the startup packet); also the
    /// "handler started" marker, cleared at ACTION_DIE.
    device_node: Option<u32>,
    /// Guest address of the volume DosList node the host built.
    volume: Option<u32>,
    /// Open files by fh_Arg1 cookie (host-side only, no guest structure).
    /// The LockRec remembers what the handle refers to, for EXAMINE_FH.
    /// Not serialized: a host File handle cannot round-trip through a save
    /// state, so files open at save time read as stale cookies after
    /// restore (they fail cleanly with ERROR_OBJECT_NOT_FOUND).
    #[serde(skip)]
    files: HashMap<u32, (std::fs::File, LockRec)>,
    /// Cookie counter for this unit's open files (unique within the unit).
    next_file_key: u32,
    /// Guest FileLock address -> what it locks. Ordered, so a save state
    /// writes the locks in the same order on every run: a `HashMap` would
    /// write them in its per-process hash order, and two identical runs
    /// would leave different state files.
    locks: BTreeMap<u32, LockRec>,
    /// EXAMINE_NEXT cursor per directory lock: the last child name handed out.
    /// Positioning by name (not a list index) keeps enumeration stable when the
    /// caller deletes entries as it goes, as `Delete ALL` does.
    /// Not serialized (serde has no OsString impl on wasm): a walk that
    /// spans a save state restarts from the directory's first entry.
    #[serde(skip)]
    examine: HashMap<u32, std::ffi::OsString>,
    /// In-progress ExAll() scans, keyed by the id this handler minted into
    /// eac_LastKey. Each holds the listing snapshotted when the scan began
    /// and the index of the next entry to deliver.
    /// Not serialized, like `examine`: after a restore the guest's
    /// eac_LastKey no longer matches a scan and ExAll() fails cleanly with
    /// ERROR_OBJECT_WRONG_TYPE.
    #[serde(skip)]
    exalls: HashMap<u32, ExAllScan>,
    /// Source of eac_LastKey ids (0 = "new scan" and [`EXALL_END`] are skipped).
    next_exall_id: u32,
    /// This unit's fixed slice of the board-window FileLock pool.
    pool: LockPool,
    #[serde(skip)]
    path_cache: RefCell<LruPathCache>,
}

impl FilesysUnit {
    fn new(index: usize, mount: MountSpec, pool_base: u32, pool_end: u32) -> Self {
        Self {
            index,
            mount,
            port: None,
            device_node: None,
            volume: None,
            files: HashMap::new(),
            next_file_key: 0,
            locks: BTreeMap::new(),
            examine: HashMap::new(),
            exalls: HashMap::new(),
            next_exall_id: 0,
            pool: LockPool::new(pool_base, pool_end),
            path_cache: RefCell::new(LruPathCache::default()),
        }
    }

    fn match_component(&self, dir: &Path, comp: &str) -> Option<std::ffi::OsString> {
        if comp == "." || comp == ".." {
            return None;
        }
        let mut cache = self.path_cache.borrow_mut();
        match cache.get(dir, comp) {
            Some(Some(name)) => return Some((*name).clone()),
            // The cache is dropped when the guest changes a directory, but
            // the host can add a file at any time, and a remembered miss
            // would hide it from then on. So a miss is believed only while
            // the directory's modification time stands.
            Some(None) if cache.misses_hold(dir) => return None,
            Some(None) => cache.invalidate_dir(dir),
            None => {}
        }
        // Read before the scan: a file added during it then moves the time
        // away from the one the miss is recorded under.
        let settled = settled_mtime(dir);
        let res = match_component_uncached(dir, comp);
        match (&res, settled) {
            (Some(_), _) => cache.insert(dir, comp, res.clone()),
            (None, Some(as_of)) => cache.insert_miss(dir, comp, as_of),
            // Changed too recently for a later change to be told apart.
            (None, None) => {}
        }
        res
    }

    fn invalidate_dir(&self, dir: &Path) {
        self.path_cache.borrow_mut().invalidate_dir(dir);
    }
}

/// Host side of the filesys trap gateway: implements the AmigaDOS packet
/// ACTION_* semantics against the host directories in `units`.
///
/// The services board: a [`ZorroDevice`] whose 64K window carries the guest
/// handler ROM, the mount table, the per-unit register banks, and the
/// host-managed structures (volume nodes, FSSMs, the lock pool). The window
/// contents live in `image`; the packet engine reaches the rest of guest
/// memory through a [`GuestBus`] built per doorbell.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub struct FilesysBoard {
    /// Per-mount state, indexed by unit number (built from the config mounts
    /// in `set_mounts`).
    units: Vec<FilesysUnit>,
    /// Board base address, captured from the DIAG_DOORBELL value (the
    /// DiagPoint's A0).
    board_base: Option<u32>,
    /// Cull the ROM's scsi.device at expansion init (`[machine]
    /// rom_scsi_device_disable`). Our DiagPoint is the one moment the resident
    /// list exists and the driver has not run yet; see [`crate::romtags`].
    /// Survives the per-boot reset below -- it is configuration, not state.
    cull_rom_scsi_device: bool,
    /// The clipboard unit is in the mount table (`[clipboard] share`
    /// configured at build time): its HOSTCLIP handler process runs the
    /// guest bridge. Configuration, like `cull_rom_scsi_device`.
    #[serde(default)]
    clipboard_fitted: bool,
    /// The host side of the clipboard unit (`crate::clipboard`).
    #[serde(default)]
    clipboard: ClipboardService,
    /// The clipboard unit's handler process has rung its startup packet.
    #[serde(default)]
    clipboard_started: bool,
    /// The 64K window contents (see [`board_image`]). Registers live here
    /// too: writes latch into the image (with side effects for the
    /// doorbells), so the read side is plain memory at any size/alignment.
    image: Vec<u8>,
    /// Set when a DosPacket is handled, drained by `take_activity` to blink
    /// the HDD LED. Transient: not part of the save state.
    #[serde(skip)]
    activity: bool,
}

impl FilesysBoard {
    /// A services board serving `mounts`, its window pre-seeded with the
    /// handler ROM and mount table.
    pub fn new(mounts: Vec<MountSpec>) -> Self {
        Self::new_with_clipboard(mounts, false)
    }

    /// A services board serving `mounts` and, with `clipboard`, the
    /// clipboard unit (host sharing starts enabled).
    pub fn new_with_clipboard(mounts: Vec<MountSpec>, clipboard: bool) -> Self {
        let mut board = Self {
            image: board_image(&mounts, clipboard),
            clipboard_fitted: clipboard,
            ..Self::default()
        };
        board.set_mounts(mounts);
        if clipboard {
            board.clipboard.set_enabled(true, &mut board.image);
        }
        board
    }

    /// Rebuild to power-on state keeping only configuration: the mounts,
    /// the scsi.device cull, the clipboard unit and its host-side sharing
    /// switch (and what the host last saw on its clipboard).
    ///
    /// The window image keeps its storage. `plain_rom` hands the batch CPU
    /// path a slice of it, and that path holds the address until its batch
    /// returns: across this rebuild, when the DiagPoint's doorbell or a
    /// RESET inside the batch is what asked for it. The fresh contents are
    /// therefore copied into the old allocation, never swapped in. Every
    /// image is the same 64K (`board_image`), so the copy does not grow it.
    fn rebuild_from_config(&mut self) {
        let mounts: Vec<MountSpec> = std::mem::take(&mut self.units)
            .into_iter()
            .map(|u| u.mount)
            .collect();
        let cull = self.cull_rom_scsi_device;
        let mut clipboard = std::mem::take(&mut self.clipboard);
        let mut image = std::mem::take(&mut self.image);
        *self = FilesysBoard::new_with_clipboard(mounts, self.clipboard_fitted);
        image.clear();
        image.extend_from_slice(&self.image);
        self.image = image;
        self.cull_rom_scsi_device = cull;
        clipboard.reset(&mut self.image);
        self.clipboard = clipboard;
    }

    /// Whether the clipboard unit is in the mount table (the guest bridge
    /// exists at all).
    pub fn clipboard_fitted(&self) -> bool {
        self.clipboard_fitted
    }

    /// The host side of the clipboard unit.
    pub fn clipboard(&self) -> &ClipboardService {
        &self.clipboard
    }

    /// Host clipboard sharing on or off at runtime (the menu toggle).
    pub fn set_clipboard_sharing(&mut self, on: bool) {
        self.clipboard.set_enabled(on, &mut self.image);
    }

    /// Whether host sharing is on: the unit is fitted and enabled.
    pub fn clipboard_sharing(&self) -> bool {
        self.clipboard_fitted && self.clipboard.enabled()
    }

    /// Record the host clipboard's current text; true if it changed since
    /// this side last saw or set it (see
    /// [`ClipboardService::host_text_changed`]).
    pub fn clipboard_host_text_changed(&mut self, text: &str) -> bool {
        self.clipboard.host_text_changed(text)
    }

    /// Stage host clipboard text for the guest; returns the generation
    /// staged (see [`ClipboardService::stage_host_text`]).
    pub fn stage_host_clipboard(&mut self, text: &str) -> Option<u32> {
        if !self.clipboard_fitted {
            return None;
        }
        self.clipboard.stage_host_text(text, &mut self.image)
    }

    /// Text the guest copied since the last call, for the host clipboard.
    pub fn take_guest_clipboard(&mut self) -> Option<String> {
        self.clipboard.take_guest_text()
    }

    /// Whether the board serves at least one mount, which is what gives the
    /// machine an HDD LED even with no real disk controller.
    pub fn has_mounts(&self) -> bool {
        !self.units.is_empty()
    }

    /// `[machine] rom_scsi_device_disable`: unlink the ROM's scsi.device at
    /// expansion init, before Kickstart initialises it.
    pub fn set_cull_rom_scsi_device(&mut self, cull: bool) {
        self.cull_rom_scsi_device = cull;
    }

    /// A save state was restored into this board: its mounts name host
    /// directories the state chose, so check each against what the running
    /// session had opened.
    pub(crate) fn note_restored_mounts(&self) {
        for unit in &self.units {
            crate::hostbind::restored(unit.mount.host_binding(), &unit.mount.path);
        }
    }

    pub fn set_mounts(&mut self, mounts: Vec<MountSpec>) {
        // Give each unit a fixed, non-overlapping slice of the board-window
        // lock pool. Size the slices by the board's *maximum* unit count, not
        // the current mount count, so a unit's slice stays at the same offset
        // no matter how many are active -- outstanding lock addresses must not
        // move when units are added or removed at runtime (the eventual
        // mount/eject-on-the-fly goal).
        for mount in &mounts {
            crate::hostbind::opened(mount.host_binding(), &mount.path);
        }
        let chunk = (POOL_END - POOL_OFFSET) / MOUNT_MAX_COUNT as u32;
        self.units = mounts
            .into_iter()
            .enumerate()
            .map(|(i, mount)| {
                let base = POOL_OFFSET + i as u32 * chunk;
                FilesysUnit::new(i, mount, base, base + chunk)
            })
            .collect();
    }

    /// Dispatch a DosPacket to its unit; returns (dp_Res1, dp_Res2). `unit`
    /// comes from the handler (D2); `board_base` is stamped in from here so
    /// the units need not each carry it.
    fn handle_packet(
        &mut self,
        bus: &mut dyn AddressBus,
        unit: usize,
        port: u32,
        pkt: u32,
        guest_op: &mut Option<GuestOp>,
    ) -> (u32, u32) {
        if unit >= self.units.len() {
            log::warn!("filesys: packet for unknown unit {unit}");
            return (DOSFALSE, ERROR_OBJECT_NOT_FOUND);
        }
        let base = self.board_base.expect("packet before DiagPoint");
        self.units[unit].handle_packet(bus, base, port, pkt, guest_op)
    }
}

impl FilesysUnit {
    /// Host path a lock refers to.
    fn lock_path(&self, rec: &LockRec) -> PathBuf {
        self.mount.path.join(&rec.rel)
    }

    /// The error a mutating packet must fail with, or None when the mount takes
    /// writes. A `[[filesys]] readonly` mount answers exactly like a
    /// write-protected disk.
    fn write_refusal(&self) -> Option<u32> {
        self.mount.readonly.then_some(ERROR_DISK_WRITE_PROTECTED)
    }

    /// The error for a packet that would open another file, when the unit
    /// already holds [`MAX_OPEN_FILES`].
    fn open_refusal(&self) -> Option<u32> {
        (self.files.len() >= MAX_OPEN_FILES).then_some(ERROR_NO_FREE_STORE)
    }

    /// Remember an unfinished ExAll() scan, forgetting the oldest ones
    /// beyond [`MAX_EXALL_SCANS`]. Scan ids only grow (they wrap after 2^32
    /// scans), so the smallest id is the oldest.
    fn keep_exall_scan(&mut self, id: u32, scan: ExAllScan) {
        self.exalls.insert(id, scan);
        while self.exalls.len() > MAX_EXALL_SCANS {
            let Some(&oldest) = self.exalls.keys().filter(|&&k| k != id).min() else {
                break;
            };
            self.exalls.remove(&oldest);
        }
    }

    /// The error for a packet that would create or change `rec`, when `rec`
    /// names a file the host loads by itself (see [`IMPLICIT_CONFIG_NAME`]).
    fn host_config_refusal(rec: &LockRec) -> Option<u32> {
        names_implicit_config(&rec.rel).then_some(ERROR_WRITE_PROTECTED)
    }

    /// Allocate a FileLock in this unit's board-window sub-pool and register
    /// it. The handler port and volume node come from the unit.
    fn alloc_lock(
        &mut self,
        bus: &mut dyn AddressBus,
        board_base: u32,
        access: u32,
        rec: LockRec,
    ) -> Option<u32> {
        let addr = self.pool.alloc(board_base)?;
        let lock = FileLock {
            link: long(0),
            key: long(addr),
            access: long(access),
            task: long(self.port.unwrap_or(0)),
            volume: long(self.volume.unwrap_or(0) >> 2),
        };
        write_bytes(bus, addr, lock.as_bytes());
        self.locks.insert(addr, rec);
        Some(addr)
    }

    /// Resolve a DOS path (BPTR lock + name) to a lock record. AmigaDOS path
    /// semantics: an optional `prefix:` is stripped (the supplied lock is
    /// already the base it named), `/` goes to the parent, and names are
    /// case-insensitive.
    /// Resolve a name that is about to be created: every component but the last
    /// must exist (and is matched case-insensitively, like `resolve`), while a
    /// missing last component is taken literally so it can be created under the
    /// spelling the guest asked for.
    fn resolve_for_create(&self, lock_bptr: u32, name: &[u8]) -> Option<LockRec> {
        self.resolve_inner(lock_bptr, name, true)
    }

    fn resolve(&self, lock_bptr: u32, name: &[u8]) -> Option<LockRec> {
        self.resolve_inner(lock_bptr, name, false)
    }

    fn resolve_inner(&self, lock_bptr: u32, name: &[u8], create_leaf: bool) -> Option<LockRec> {
        // A lock handed to this unit's handler always belongs to this unit.
        let mut rel = if lock_bptr != 0 {
            self.locks.get(&(lock_bptr << 2))?.rel.clone()
        } else {
            PathBuf::new()
        };

        let mut rest = name;
        if let Some(colon) = name.iter().position(|&b| b == b':') {
            if !name[..colon].contains(&b'/') {
                // "Volume:" or "Assign:" prefix: DOS routes the packet by
                // the prefix but passes the user's string through unmodified,
                // and the supplied lock is already the right base -- for an
                // assign like LIBS: it IS the target directory. Strip the
                // prefix and stay at the lock (matches UAE's get_aino;
                // restarting at the root instead broke "LIBS:foo" opens).
                rest = &name[colon + 1..];
            }
        }
        if rest.is_empty() {
            // Bare "DEVICE:" or an empty name: the base itself. (split()
            // below would yield one empty component = "parent", wrong.)
            return Some(LockRec { rel });
        }
        // A single trailing '/' does not mean parent: "Sub/" is Sub itself
        // (the "directory part" convention; verified against FFS, where
        // "Prefs/" lists Prefs but "Prefs//" lists its parent).
        let mut comps: Vec<&[u8]> = rest.split(|&b| b == b'/').collect();
        if comps.last() == Some(&&b""[..]) {
            comps.pop();
        }
        let last = comps.len().saturating_sub(1);
        for (i, comp) in comps.iter().enumerate() {
            if comp.is_empty() {
                // Leading or doubled '/': up to the parent.
                if !rel.pop() {
                    return None;
                }
                continue;
            }
            let comp = latin1_to_utf8(comp);
            let dir = self.mount.path.join(&rel);
            // Host symlinks are followed, wherever they point: the guest has no
            // packet that creates one, so a symlink inside the mount was placed
            // there by the host user, and grafting an outside directory into a
            // mount that way is a feature (same trust model as the UAE family).
            // The escapes we do block ("..", separators) are the ones a guest
            // program could construct on its own.
            match self.match_component(&dir, &comp) {
                Some(existing) => rel.push(existing),
                // The leaf may legitimately not exist yet, but a name the host
                // would read as a path (or as "here"/"up") never becomes one.
                None if create_leaf && i == last && is_creatable_name(&comp) => {
                    if !dir.is_dir() {
                        return None;
                    }
                    rel.push(&comp);
                }
                None => return None,
            }
        }
        Some(LockRec { rel })
    }

    /// Fill a FileInfoBlock from a host path.
    fn fill_fib(
        &self,
        bus: &mut dyn AddressBus,
        fib: u32,
        rec: &LockRec,
        disk_key: u32,
    ) -> Result<(), u32> {
        let path = self.lock_path(rec);
        let meta = std::fs::metadata(&path).map_err(|_| ERROR_OBJECT_NOT_FOUND)?;
        // The volume label is config-supplied ASCII; a leaf name comes from the
        // host and is mapped back to Latin-1. Anything the guest could have
        // reached is representable (resolve only matches names it could name),
        // and dir_listing already hides the rest, so this never loses data here.
        let name: Vec<u8> = if rec.rel.as_os_str().is_empty() {
            self.mount.volume.clone().into_bytes()
        } else {
            rec.rel
                .file_name()
                .and_then(utf8_to_latin1)
                .unwrap_or_default()
        };
        let entry_type: i32 = if !meta.is_dir() {
            ST_FILE
        } else if rec.rel.as_os_str().is_empty() {
            ST_ROOT
        } else {
            ST_USERDIR
        };

        let (protection, (days, mins, ticks), comment) = host_attributes(&path, &meta);
        let fib_data = FileInfoBlock {
            disk_key: long(disk_key),
            dir_entry_type: long(entry_type as u32),
            file_name: bcpl::<108>(&name),
            protection: long(protection),
            entry_type: long(entry_type as u32),
            size: long(meta.len().min(u32::MAX as u64) as u32),
            num_blocks: long(meta.len().div_ceil(512).min(u32::MAX as u64) as u32),
            date: [long(days), long(mins), long(ticks)],
            comment: bcpl::<80>(&comment),
        };
        write_bytes(bus, fib, fib_data.as_bytes());
        Ok(())
    }

    /// Sorted directory listing used by EXAMINE_NEXT, hiding the `.uaem`
    /// metadata sidecars (their contents surface as the companion file's
    /// attributes instead). Recomputed per call, which makes a full
    /// EXAMINE_NEXT walk quadratic in the directory size -- deliberately so:
    /// the fresh listing is what keeps a walk correct while the caller
    /// mutates the directory (Delete ALL), and EXAMINE_NEXT is the legacy
    /// slow path anyway, superseded by ACTION_EXAMINE_ALL for software that
    /// cares about speed. Revisit only if a real workload hurts.
    fn dir_listing(&self, rec: &LockRec) -> Vec<std::ffi::OsString> {
        let mut names: Vec<_> = std::fs::read_dir(self.lock_path(rec))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name())
            .filter(|n| !n.as_encoded_bytes().ends_with(b".uaem"))
            // Hide names that have no Latin-1 spelling: the guest could neither
            // display nor reopen them. amiberry's my_readdir skips them too.
            .filter(|n| utf8_to_latin1(n).is_some())
            .collect();
        names.sort();
        names
    }
}

impl FilesysBoard {
    /// Write one FileSysStartupMsg per mount into the board window, plus the
    /// shared display device name and the per-unit DosEnvecs they reference.
    /// dn_Startup points at these so the Early Startup boot menu shows
    /// "CLFS hostfs-N" instead of dereferencing garbage, ACTION_STARTUP reads
    /// the unit back from fssm_Unit, and the guest handler passes de_BootPri
    /// to AddBootNode.
    fn write_startup_msgs(&self, bus: &mut dyn AddressBus, base: u32) {
        write_bytes(bus, base + FSSM_DEVNAME_OFFSET, &bcpl::<32>(b"hostfs"));
        // The clipboard unit's entry follows the mounts and never boots.
        let clipboard_pri = self.clipboard_fitted.then_some(-128i8);
        let boot_pris = self
            .units
            .iter()
            .map(|u| u.mount.boot_pri)
            .chain(clipboard_pri);
        for (unit, boot_pri) in boot_pris.enumerate() {
            let unit = unit as u32;
            // Fake-but-sane geometry and a stock de_DosType, mirroring the
            // envec WinUAE's directory harddrives boot Kickstart 1.3 with:
            // 1.3's BCPL boot init inspects the boot node's environment
            // before it starts the handler, and a degenerate volume (1
            // block, unknown DosType) is rejected up front -- the boot
            // then dies composing the "is not validated" requester. The
            // handler never reads this geometry; the volume node and Info()
            // report ID_HOSTFS_DISK.
            let envec = DosEnvec {
                table_size: long(16),  // entries after this one, through dos_type
                size_block: long(128), // longwords = 512-byte blocks
                sec_org: long(0),
                surfaces: long(1),
                sectors_per_block: long(1),
                blocks_per_track: long(127),
                reserved: long(2),
                pre_alloc: long(0),
                interleave: long(0),
                low_cyl: long(1),
                high_cyl: long(511),
                num_buffers: long(50),
                buf_mem_type: long(1), // MEMF_PUBLIC
                max_transfer: long(0x7FFF_FFFF),
                mask: long(0xFFFF_FFFE),
                boot_pri: long(boot_pri as i32 as u32),
                dos_type: long(0x444F_5300), // 'DOS\0'
            };
            let envec_at = base + FSSM_ENVEC_OFFSET + unit * ENVEC_SLOT_SIZE;
            write_bytes(bus, envec_at, envec.as_bytes());
            let fssm = FileSysStartupMsg {
                unit: long(unit),
                device: long((base + FSSM_DEVNAME_OFFSET) >> 2),
                environ: long(envec_at >> 2),
                flags: long(0),
            };
            write_bytes(
                bus,
                base + FSSM_OFFSET + unit * FSSM_SLOT_SIZE,
                fssm.as_bytes(),
            );
        }
    }
}

/// The `dol_VolumeDate` of mount `unit`'s volume node.
///
/// A real volume's date is a property of the medium, written when it was
/// formatted; a host directory has none, so the handler supplies one, and it
/// must not come from the host clock. With no battery clock fitted the OS
/// sets the system time from the boot volume's date (the bundled AROS ROM
/// does, as Kickstart does from the boot disk), so a wall-clock stamp here
/// started the guest's clock -- and every timer.device alarm scheduled from
/// it -- at a different sub-second phase on every run, and identical
/// headless runs drifted apart by a few E-clock ticks. Every unit instead
/// carries the AmigaDOS epoch (1 January 1978, what a clockless Amiga reads
/// from undated media), one tick apart per unit so two mounts sharing a
/// volume name still read as different disks.
fn volume_date(unit: usize) -> DateStamp {
    (0, 0, unit as u32)
}

impl FilesysUnit {
    /// Build this unit's volume DosList node in the board window; the guest
    /// handler AddDosEntry's it (only guest code may take the DosList
    /// semaphore). Returns the node's guest address.
    fn build_volume_node(&mut self, bus: &mut dyn AddressBus, board_base: u32) -> u32 {
        let vol = board_base + VOLUMES_OFFSET + self.index as u32 * VOLUME_SLOT_SIZE;
        let fixed = std::mem::size_of::<VolumeNode>() as u32;
        let (days, mins, ticks) = volume_date(self.index);
        let node = VolumeNode {
            next: long(0),
            r#type: long(2), // DLT_VOLUME
            task: long(self.port.unwrap_or(0)),
            lock: long(0),
            volume_date: [long(days), long(mins), long(ticks)],
            lock_list: long(0),
            disk_type: long(ID_HOSTFS_DISK),
            unused: long(0),
            name: long((vol + fixed) >> 2), // BSTR right after the struct
        };
        write_bytes(bus, vol, node.as_bytes());
        let name: Vec<u8> = self.mount.volume.bytes().take(30).collect();
        write_bytes(bus, vol + fixed, &bcpl::<32>(&name));
        self.volume = Some(vol);
        vol
    }

    /// Handle one DosPacket for this unit; returns (dp_Res1, dp_Res2). Some
    /// packets also need DosList surgery only the guest may perform (the
    /// semaphore); `guest_op` tells the handler what to do after replying.
    /// `port` is the handler's MsgPort, captured at the startup packet and
    /// stamped into the dn_Task/dol_Task/fl_Task fields DOS uses to reach the
    /// handler; `board_base` locates this unit's board-window structures.
    fn handle_packet(
        &mut self,
        bus: &mut dyn AddressBus,
        board_base: u32,
        port: u32,
        pkt: u32,
        guest_op: &mut Option<GuestOp>,
    ) -> (u32, u32) {
        let dp_type = bus.read_long(pkt + 8) as i32;
        let arg = |bus: &mut dyn AddressBus, n: u32| bus.read_long(pkt + 20 + 4 * (n - 1));

        // The first packet is the startup packet (ACTION_STARTUP, synonymous
        // with ACTION_NIL == 0): the handler passes its unit in on every
        // packet, so the first one we see is the one DOS sent to start this
        // unit's process. dp_Arg3 is the DeviceNode; capture the handler
        // MsgPort, wire dn_Task to it, and hand the guest the volume node to
        // AddDosEntry. Kickstart 1.3's boot-path startup instead carries
        // V34's BCPL process parameters (dp_Type = the handler's seglist,
        // dp_Res1 = the stack size) with dp_Arg3 NULL -- the same shape
        // WinUAE's filesys documents -- and V34 dos init has already wired
        // dn_Task itself before sending it, so there is nothing to patch
        // (and no DeviceNode to find it from).
        if self.device_node.is_none() {
            let dn = arg(bus, 3) << 2; // dp_Arg3: BPTR DeviceNode (0 on V34 boot)
            if dn != 0 {
                bus.write_long(dn + DEVICENODE_TASK, port);
            }
            self.device_node = Some(dn);
            self.port = Some(port);
            let vol = self.build_volume_node(bus, board_base);
            *guest_op = Some(GuestOp::AddVolume(vol));
            log::info!(
                "filesys: {}: handler started ({}: -> {})",
                device_name(self.index),
                self.mount.volume,
                self.mount.path.display()
            );
            return (DOSTRUE, 0);
        }

        match dp_type {
            ACTION_IS_FILESYSTEM => (DOSTRUE, 0),
            ACTION_DISK_INFO | ACTION_INFO => {
                // DISK_INFO: Arg1 = BPTR InfoData; INFO: Arg2 (Arg1 is a lock).
                let n = if dp_type == ACTION_DISK_INFO { 1 } else { 2 };
                let id = arg(bus, n) << 2;
                // Like the UAE filesys, report the size and free space of the
                // host filesystem holding the mount (statvfs), scaled so the
                // block counts survive AmigaDOS's 32-bit arithmetic.
                let (total, avail) = host_fs_usage(&self.mount.path).unwrap_or((1 << 30, 1 << 29));
                let (blocksize, numblocks, inuse) = scale_blocks(total, avail);
                let locks_open = !self.locks.is_empty();
                let info = InfoData {
                    num_soft_errors: long(0),
                    unit_number: long(self.index as u32),
                    // C:Info prints this as "Read Only" or "Read/Write".
                    disk_state: long(if self.mount.readonly {
                        ID_WRITE_PROTECTED
                    } else {
                        ID_VALIDATED
                    }),
                    num_blocks: long(numblocks),
                    num_blocks_used: long(inuse),
                    bytes_per_block: long(blocksize),
                    disk_type: long(ID_HOSTFS_DISK),
                    volume_node: long(self.volume.unwrap_or(0) >> 2),
                    in_use: long(if locks_open { DOSTRUE } else { 0 }),
                };
                write_bytes(bus, id, info.as_bytes());
                log::debug!(
                    "filesys: {}: InfoData at {id:#010X}: blocks={numblocks} \
                     used={inuse} bs={blocksize} (host total={total} avail={avail})",
                    device_name(self.index)
                );
                (DOSTRUE, 0)
            }
            ACTION_LOCATE_OBJECT => {
                let name_bptr = arg(bus, 2);
                let name = read_bstr(bus, name_bptr);
                log::debug!(
                    "filesys: {}: locate \"{}\" (lock {:#X})",
                    device_name(self.index),
                    latin1_to_utf8(&name),
                    arg(bus, 1)
                );
                let Some(rec) = self.resolve(arg(bus, 1), &name) else {
                    return (DOSFALSE, ERROR_OBJECT_NOT_FOUND);
                };
                if !self.lock_path(&rec).exists() {
                    return (DOSFALSE, ERROR_OBJECT_NOT_FOUND);
                }
                let access = arg(bus, 3);
                match self.alloc_lock(bus, board_base, access, rec) {
                    Some(addr) => (addr >> 2, 0),
                    None => (DOSFALSE, ERROR_OBJECT_NOT_FOUND),
                }
            }
            ACTION_FREE_LOCK => {
                let addr = arg(bus, 1) << 2;
                if addr != 0 && self.locks.remove(&addr).is_some() {
                    self.examine.remove(&addr);
                    self.pool.release(addr);
                }
                (DOSTRUE, 0)
            }
            ACTION_EXAMINE_OBJECT => {
                let lock = arg(bus, 1) << 2;
                let Some(rec) = self.locks.get(&lock).cloned() else {
                    return (DOSFALSE, ERROR_OBJECT_NOT_FOUND);
                };
                // Examine restarts any enumeration on this lock.
                self.examine.remove(&lock);
                let fib = arg(bus, 2) << 2;
                match self.fill_fib(bus, fib, &rec, 0) {
                    Ok(()) => (DOSTRUE, 0),
                    Err(e) => (DOSFALSE, e),
                }
            }
            ACTION_EXAMINE_NEXT => {
                let lock = arg(bus, 1) << 2;
                let Some(rec) = self.locks.get(&lock).cloned() else {
                    return (DOSFALSE, ERROR_NO_MORE_ENTRIES);
                };
                let fib = arg(bus, 2) << 2;
                // Position by the last name handed out, not a list index: a
                // caller that deletes each entry as it examines (Delete ALL)
                // shrinks the host directory under us, so an index into the
                // re-read, re-sorted listing would skip whatever slid into the
                // used slot. The listing is sorted, so "the first name after the
                // last one" is a cursor that survives the entries vanishing.
                let names = self.dir_listing(&rec);
                let last = self.examine.get(&lock).cloned();
                let Some(name) = examine_after(&names, last.as_deref()).cloned() else {
                    self.examine.remove(&lock);
                    return (DOSFALSE, ERROR_NO_MORE_ENTRIES);
                };
                let child = LockRec {
                    rel: rec.rel.join(&name),
                };
                self.examine.insert(lock, name);
                match self.fill_fib(bus, fib, &child, 0) {
                    Ok(()) => (DOSTRUE, 0),
                    Err(e) => (DOSFALSE, e),
                }
            }
            ACTION_EXAMINE_ALL => {
                // ExAll(): Arg1 = lock, Arg2 = buffer (APTR), Arg3 = its size,
                // Arg4 = type (ED_NAME=1 .. 8, cumulative fields), Arg5 =
                // struct ExAllControl. The autodoc declares Arg5 a BPTR, but
                // dos.library passes the AllocDosObject pointer unshifted --
                // use it raw, like the UAE filesys does.
                //
                // eac_MatchString/eac_MatchFunc are deliberately ignored, also
                // like the UAE filesys: the doc makes filtering the handler's
                // job, but the common callers pattern-match guest-side, and
                // three decades of UAE mounts have not missed it.
                let buf = arg(bus, 2);
                let bufsize = arg(bus, 3);
                let ed_type = arg(bus, 4);
                let control = arg(bus, 5);
                log::debug!(
                    "filesys: {}: exall type {ed_type} buf {bufsize}B (lock {:#X})",
                    device_name(self.index),
                    arg(bus, 1)
                );
                bus.write_long(control, 0); // eac_Entries
                if ed_type == 0 || ed_type > 8 {
                    return (DOSFALSE, ERROR_BAD_NUMBER);
                }
                let id = bus.read_long(control + 4); // eac_LastKey
                if id == EXALL_END {
                    // Called again after the scan already ended.
                    return (DOSFALSE, ERROR_NO_MORE_ENTRIES);
                }
                // eac_LastKey = 0 starts a scan; otherwise it resumes the one
                // it names. The scan is taken out of the map and put back only
                // if it continues, so every error path frees it (as the UAE
                // filesys does).
                let (scan_id, mut scan) = if id == 0 {
                    let bptr = arg(bus, 1);
                    let rec = match self.locks.get(&(bptr << 2)) {
                        Some(r) => r.clone(),
                        // Lock 0 (and, like the UAE filesys, any unknown
                        // lock) scans the root.
                        None => LockRec {
                            rel: PathBuf::new(),
                        },
                    };
                    let names = self.dir_listing(&rec);
                    self.next_exall_id += 1;
                    if self.next_exall_id == 0 || self.next_exall_id == EXALL_END {
                        self.next_exall_id = 1;
                    }
                    let scan = ExAllScan {
                        rel: rec.rel,
                        names,
                        next: 0,
                    };
                    bus.write_long(control + 4, self.next_exall_id);
                    (self.next_exall_id, scan)
                } else {
                    match self.exalls.remove(&id) {
                        Some(s) => (id, s),
                        None => return (DOSFALSE, ERROR_OBJECT_WRONG_TYPE),
                    }
                };

                let dir = self.mount.path.join(&scan.rel);
                let end = u64::from(buf) + u64::from(bufsize);
                let mut at = buf;
                let mut last_entry = None;
                let mut count = 0u32;
                while let Some(name) = scan.names.get(scan.next) {
                    // A stat failure means the entry vanished since the
                    // snapshot: skip it, the guest could not open it anyway.
                    let path = dir.join(name);
                    let Ok(meta) = std::fs::metadata(&path) else {
                        scan.next += 1;
                        continue;
                    };
                    let latin = utf8_to_latin1(name).unwrap_or_default();
                    let (protection, date, comment) = host_attributes(&path, &meta);
                    let entry_type = if meta.is_dir() { ST_USERDIR } else { ST_FILE };
                    let packed = write_exall_entry(
                        bus,
                        at,
                        end,
                        ed_type,
                        &latin,
                        entry_type,
                        meta.len(),
                        protection,
                        date,
                        &comment,
                    );
                    let Some(next_at) = packed else {
                        break; // out of buffer; deliver what we have
                    };
                    last_entry = Some(at);
                    at = next_at;
                    count += 1;
                    scan.next += 1;
                }

                // The chain ends with ed_Next = 0 (an empty batch zeroes the
                // buffer head), and eac_Entries reports what was packed.
                match last_entry {
                    Some(e) => bus.write_long(e, 0),
                    None if buf != 0 => bus.write_long(buf, 0),
                    None => {}
                }
                bus.write_long(control, count);
                if scan.next < scan.names.len() {
                    if count == 0 {
                        // Not even one entry fits the caller's buffer.
                        return (DOSFALSE, ERROR_NO_FREE_STORE);
                    }
                    self.keep_exall_scan(scan_id, scan);
                    (DOSTRUE, 0)
                } else {
                    // Done. The final batch is delivered on this failing
                    // return: ExAll() defines RESULT1 = FALSE with
                    // ERROR_NO_MORE_ENTRIES as "no continuation", and the
                    // caller still consumes eac_Entries entries.
                    bus.write_long(control + 4, EXALL_END);
                    (DOSFALSE, ERROR_NO_MORE_ENTRIES)
                }
            }
            ACTION_EXAMINE_ALL_END => {
                // ExAllEnd(): abort the scan eac_LastKey (Arg5 = control)
                // names, freeing its state early.
                let control = arg(bus, 5);
                let id = bus.read_long(control + 4);
                match self.exalls.remove(&id) {
                    Some(_) => (DOSTRUE, 0),
                    None => (DOSFALSE, ERROR_OBJECT_WRONG_TYPE),
                }
            }
            ACTION_COPY_DIR => {
                // DupLock(): Arg1 = lock (0 = the root); result is a new
                // shared lock on the same object.
                let bptr = arg(bus, 1);
                let rec = if bptr == 0 {
                    LockRec {
                        rel: PathBuf::new(),
                    }
                } else {
                    match self.locks.get(&(bptr << 2)) {
                        Some(r) => r.clone(),
                        None => return (DOSFALSE, ERROR_INVALID_LOCK),
                    }
                };
                match self.alloc_lock(bus, board_base, ACCESS_READ, rec) {
                    Some(addr) => (addr >> 2, 0),
                    None => (DOSFALSE, ERROR_OBJECT_NOT_FOUND),
                }
            }
            ACTION_PARENT => {
                // Arg1 = lock; result is a shared lock on its parent, or 0
                // with no error for the root.
                let Some(rec) = self.locks.get(&(arg(bus, 1) << 2)).cloned() else {
                    return (DOSFALSE, ERROR_INVALID_LOCK);
                };
                if rec.rel.as_os_str().is_empty() {
                    return (DOSFALSE, 0); // the root has no parent
                }
                let mut rel = rec.rel;
                rel.pop();
                let parent = LockRec { rel };
                match self.alloc_lock(bus, board_base, ACCESS_READ, parent) {
                    Some(addr) => (addr >> 2, 0),
                    None => (DOSFALSE, ERROR_OBJECT_NOT_FOUND),
                }
            }
            ACTION_SET_PROTECT => {
                // Arg2 = lock, Arg3 = BSTR name, Arg4 = mask (fib_Protection).
                // The host mode cannot hold the h/s/p/a bits or a non-default
                // rwed set, so anything but the default lands in a .uaem sidecar.
                if let Some(err) = self.write_refusal() {
                    return (DOSFALSE, err);
                }
                let name_bptr = arg(bus, 3);
                let name = read_bstr(bus, name_bptr);
                let Some(rec) = self.resolve(arg(bus, 2), &name) else {
                    return (DOSFALSE, ERROR_OBJECT_NOT_FOUND);
                };
                let path = self.lock_path(&rec);
                if !path.exists() {
                    return (DOSFALSE, ERROR_OBJECT_NOT_FOUND);
                }
                match set_protection(&path, arg(bus, 4) & 0xFF) {
                    Ok(()) => (DOSTRUE, 0),
                    Err(e) => (DOSFALSE, host_error(&e)),
                }
            }
            ACTION_FINDINPUT => {
                // Open(MODE_OLDFILE): Arg1 = BPTR FileHandle, Arg2 = lock,
                // Arg3 = BSTR name. On success fh_Arg1 carries our cookie.
                let fh = arg(bus, 1) << 2;
                let name_bptr = arg(bus, 3);
                let name = read_bstr(bus, name_bptr);
                log::debug!(
                    "filesys: {}: open \"{}\" (lock {:#X})",
                    device_name(self.index),
                    latin1_to_utf8(&name),
                    arg(bus, 2)
                );
                let Some(rec) = self.resolve(arg(bus, 2), &name) else {
                    return (DOSFALSE, ERROR_OBJECT_NOT_FOUND);
                };
                let path = self.lock_path(&rec);
                if path.is_dir() {
                    return (DOSFALSE, ERROR_OBJECT_WRONG_TYPE);
                }
                if let Some(err) = self.open_refusal() {
                    return (DOSFALSE, err);
                }
                match open_existing(&path) {
                    Ok(f) => {
                        self.next_file_key += 1;
                        let key = self.next_file_key;
                        self.files.insert(key, (f, rec));
                        bus.write_long(fh + FILEHANDLE_ARG1, key);
                        (DOSTRUE, 0)
                    }
                    Err(_) => (DOSFALSE, ERROR_OBJECT_NOT_FOUND),
                }
            }
            ACTION_SAME_LOCK => {
                // SameLock(): Arg1/Arg2 = locks (0 = the root). DOSTRUE if
                // they reference the same object.
                let rec_of = |hle: &Self, bptr: u32| -> Option<LockRec> {
                    if bptr == 0 {
                        Some(LockRec {
                            rel: PathBuf::new(),
                        })
                    } else {
                        hle.locks.get(&(bptr << 2)).cloned()
                    }
                };
                let (Some(a), Some(b)) = (rec_of(self, arg(bus, 1)), rec_of(self, arg(bus, 2)))
                else {
                    return (DOSFALSE, ERROR_INVALID_LOCK);
                };
                // Both locks belong to this unit, so equal paths mean the same
                // object.
                if a.rel == b.rel {
                    (DOSTRUE, 0)
                } else {
                    (DOSFALSE, 0)
                }
            }
            ACTION_FH_FROM_LOCK => {
                // OpenFromLock(): Arg1 = BPTR FileHandle, Arg2 = lock. On
                // success the handle absorbs the lock (the caller must not
                // free it); on failure the lock stays valid.
                let fh = arg(bus, 1) << 2;
                let lock_addr = arg(bus, 2) << 2;
                let Some(rec) = self.locks.get(&lock_addr).cloned() else {
                    return (DOSFALSE, ERROR_INVALID_LOCK);
                };
                let path = self.lock_path(&rec);
                if path.is_dir() {
                    return (DOSFALSE, ERROR_OBJECT_WRONG_TYPE);
                }
                if let Some(err) = self.open_refusal() {
                    return (DOSFALSE, err);
                }
                match open_existing(&path) {
                    Ok(f) => {
                        self.next_file_key += 1;
                        let key = self.next_file_key;
                        self.files.insert(key, (f, rec));
                        bus.write_long(fh + FILEHANDLE_ARG1, key);
                        self.locks.remove(&lock_addr);
                        self.pool.release(lock_addr);
                        (DOSTRUE, 0)
                    }
                    Err(_) => (DOSFALSE, ERROR_OBJECT_NOT_FOUND),
                }
            }
            ACTION_PARENT_FH => {
                // ParentOfFH(): Arg1 = fh_Arg1 cookie; result is a shared
                // lock on the directory containing the open file.
                let rec = match self.files.get(&arg(bus, 1)) {
                    Some((_, rec)) => rec.clone(),
                    None => return (DOSFALSE, ERROR_INVALID_LOCK),
                };
                let mut rel = rec.rel;
                rel.pop();
                let parent = LockRec { rel };
                match self.alloc_lock(bus, board_base, ACCESS_READ, parent) {
                    Some(addr) => (addr >> 2, 0),
                    None => (DOSFALSE, ERROR_OBJECT_NOT_FOUND),
                }
            }
            ACTION_EXAMINE_FH => {
                // ExamineFH(): Arg1 = fh_Arg1 cookie, Arg2 = BPTR FIB.
                let rec = match self.files.get(&arg(bus, 1)) {
                    Some((_, rec)) => rec.clone(),
                    None => return (DOSFALSE, ERROR_INVALID_LOCK),
                };
                let fib = arg(bus, 2) << 2;
                match self.fill_fib(bus, fib, &rec, 0) {
                    Ok(()) => (DOSTRUE, 0),
                    Err(e) => (DOSFALSE, e),
                }
            }
            ACTION_FLUSH => {
                // Nothing buffered on the host side; success by definition.
                (DOSTRUE, 0)
            }
            ACTION_READ => {
                // Arg1 = fh_Arg1 cookie, Arg2 = buffer APTR, Arg3 = length.
                // Res1 = bytes read (0 = EOF), or -1 with Res2 = error.
                use std::io::Read;
                let key = arg(bus, 1);
                let buf = arg(bus, 2);
                // The length is a LONG: a negative one is an error, not a
                // request for up to 4 GiB.
                let Ok(len) = usize::try_from(arg(bus, 3) as i32) else {
                    return (DOSTRUE, ERROR_BAD_NUMBER); // res1 = -1
                };
                let Some((f, _)) = self.files.get_mut(&key) else {
                    return (DOSTRUE, ERROR_INVALID_LOCK); // res1 = -1
                };
                // Transfer in bounded chunks: the length is guest-supplied, so
                // allocating it up front would let a bogus multi-GB read force
                // an unbounded host allocation (OOM/DoS). DOS reads a regular
                // file fully, so loop until len bytes or EOF -- same result,
                // capped memory.
                const READ_CHUNK: usize = 64 * 1024;
                let mut chunk = vec![0u8; len.min(READ_CHUNK)];
                let mut done = 0usize;
                while done < len {
                    let want = (len - done).min(READ_CHUNK);
                    match f.read(&mut chunk[..want]) {
                        Ok(0) => break, // EOF
                        Ok(n) => {
                            for (i, &b) in chunk[..n].iter().enumerate() {
                                bus.write_byte(buf + (done + i) as u32, b);
                            }
                            done += n;
                        }
                        Err(_) => return (DOSTRUE, ERROR_SEEK_ERROR), // res1 = -1
                    }
                }
                (done as u32, 0)
            }
            ACTION_SEEK => {
                // Arg1 = fh_Arg1, Arg2 = position, Arg3 = OFFSET_* mode.
                // Res1 = previous position, or -1 with Res2 = error.
                use std::io::{Seek, SeekFrom};
                let key = arg(bus, 1);
                // Sign-extend: a backward relative seek is a negative LONG
                // (iffparse patches chunk lengths with Seek(-n, OFFSET_CURRENT)).
                let pos = arg(bus, 2) as i32 as i64;
                let mode = arg(bus, 3) as i32;
                let Some((f, _)) = self.files.get_mut(&key) else {
                    return (DOSTRUE, ERROR_INVALID_LOCK); // res1 = -1
                };
                let (old, end) = match (f.stream_position(), f.metadata()) {
                    (Ok(o), Ok(m)) => (o, m.len() as i64),
                    _ => return (DOSTRUE, ERROR_SEEK_ERROR),
                };
                let target = match mode {
                    OFFSET_BEGINNING => pos,
                    OFFSET_CURRENT => old as i64 + pos,
                    OFFSET_END => end + pos,
                    _ => -1,
                };
                if target < 0 || target > end {
                    return (DOSTRUE, ERROR_SEEK_ERROR); // res1 = -1
                }
                match f.seek(SeekFrom::Start(target as u64)) {
                    Ok(_) => (old as u32, 0),
                    Err(_) => (DOSTRUE, ERROR_SEEK_ERROR),
                }
            }
            ACTION_END => {
                note_host_write();
                self.files.remove(&arg(bus, 1));
                (DOSTRUE, 0)
            }
            ACTION_DIE => {
                // Shut the handler down (dismount tools send this; stock
                // Assign DISMOUNT only unlinks the DeviceNode). Refuse
                // while anything is held open, like a real handler.
                if !self.locks.is_empty() || !self.files.is_empty() {
                    return (DOSFALSE, ERROR_OBJECT_IN_USE);
                }
                // Clear dn_Task so the next reference to the device simply
                // restarts the handler (and re-adds the volume). Dropping
                // device_node/port marks the unit un-started again. (0 =
                // started by V34's boot path, which never told us the node.)
                if let Some(dn) = self.device_node.take() {
                    if dn != 0 {
                        bus.write_long(dn + DEVICENODE_TASK, 0);
                    }
                }
                self.port = None;
                let vol = self.volume.take().unwrap_or(0);
                *guest_op = Some(GuestOp::Die(vol));
                log::info!(
                    "filesys: {}: ACTION_DIE, handler exits",
                    device_name(self.index)
                );
                (DOSTRUE, 0)
            }
            ACTION_FINDOUTPUT | ACTION_FINDUPDATE => {
                // Open(MODE_NEWFILE) truncates or creates; Open(MODE_READWRITE)
                // opens for update, creating the file if it is not there.
                // Arg1 = BPTR FileHandle, Arg2 = lock, Arg3 = BSTR name.
                if let Some(err) = self.write_refusal() {
                    return (DOSFALSE, err);
                }
                let fh = arg(bus, 1) << 2;
                let name_bptr = arg(bus, 3);
                let name = read_bstr(bus, name_bptr);
                let Some(rec) = self.resolve_for_create(arg(bus, 2), &name) else {
                    return (DOSFALSE, ERROR_OBJECT_NOT_FOUND);
                };
                let path = self.lock_path(&rec);
                if path.is_dir() {
                    return (DOSFALSE, ERROR_OBJECT_WRONG_TYPE);
                }
                if let Some(err) = Self::host_config_refusal(&rec) {
                    return (DOSFALSE, err);
                }
                // Checked before the open: MODE_NEWFILE truncates.
                if let Some(err) = self.open_refusal() {
                    return (DOSFALSE, err);
                }
                let mut opts = std::fs::OpenOptions::new();
                opts.read(true).write(true).create(true);
                if dp_type == ACTION_FINDOUTPUT {
                    opts.truncate(true);
                }
                match opts.open(&path) {
                    Ok(f) => {
                        self.next_file_key += 1;
                        let key = self.next_file_key;
                        self.files.insert(key, (f, rec));
                        bus.write_long(fh + FILEHANDLE_ARG1, key);
                        if let Some(parent) = path.parent() {
                            self.invalidate_dir(parent);
                        }
                        (DOSTRUE, 0)
                    }
                    Err(e) => (DOSFALSE, host_error(&e)),
                }
            }
            ACTION_WRITE => {
                // Arg1 = fh_Arg1 cookie, Arg2 = buffer APTR, Arg3 = length.
                // Res1 = bytes written, or -1 with Res2 = error.
                use std::io::Write;
                note_host_write();
                let key = arg(bus, 1);
                let buf = arg(bus, 2);
                let Ok(len) = usize::try_from(arg(bus, 3) as i32) else {
                    return (DOSTRUE, ERROR_BAD_NUMBER); // res1 = -1
                };
                if let Some(err) = self.write_refusal() {
                    return (DOSTRUE, err); // res1 = -1
                }
                let Some((f, rec)) = self.files.get_mut(&key) else {
                    return (DOSTRUE, ERROR_INVALID_LOCK);
                };
                // Open(MODE_OLDFILE) hands out a writable handle too.
                if let Some(err) = Self::host_config_refusal(rec) {
                    return (DOSTRUE, err); // res1 = -1
                }
                // Chunked for the same reason as ACTION_READ: the length comes
                // from the guest, so a bogus one must not size a host buffer.
                const WRITE_CHUNK: usize = 64 * 1024;
                let mut chunk = vec![0u8; len.min(WRITE_CHUNK)];
                let mut done = 0usize;
                while done < len {
                    let want = (len - done).min(WRITE_CHUNK);
                    for (i, b) in chunk[..want].iter_mut().enumerate() {
                        *b = bus.read_byte(buf + (done + i) as u32);
                    }
                    match f.write_all(&chunk[..want]) {
                        Ok(()) => done += want,
                        Err(e) => return (DOSTRUE, host_error(&e)), // res1 = -1
                    }
                }
                (done as u32, 0)
            }
            ACTION_SET_FILE_SIZE => {
                // Arg1 = fh_Arg1, Arg2 = offset, Arg3 = OFFSET_* mode.
                // Res1 = the new size, or -1 with Res2 = error.
                use std::io::{Seek, SeekFrom};
                let key = arg(bus, 1);
                let offset = arg(bus, 2) as i32 as i64;
                let mode = arg(bus, 3) as i32;
                if let Some(err) = self.write_refusal() {
                    return (DOSTRUE, err); // res1 = -1
                }
                let Some((f, rec)) = self.files.get_mut(&key) else {
                    return (DOSTRUE, ERROR_INVALID_LOCK);
                };
                if let Some(err) = Self::host_config_refusal(rec) {
                    return (DOSTRUE, err); // res1 = -1
                }
                let (pos, end) = match (f.stream_position(), f.metadata()) {
                    (Ok(p), Ok(m)) => (p as i64, m.len() as i64),
                    _ => return (DOSTRUE, ERROR_SEEK_ERROR),
                };
                let size = match mode {
                    OFFSET_BEGINNING => offset,
                    OFFSET_CURRENT => pos + offset,
                    OFFSET_END => end + offset,
                    _ => -1,
                };
                if size < 0 {
                    return (DOSTRUE, ERROR_SEEK_ERROR);
                }
                if let Err(e) = f.set_len(size as u64) {
                    return (DOSTRUE, host_error(&e));
                }
                // Truncating below the file position leaves it past the end;
                // DOS expects the position clamped to the new size.
                if pos > size && f.seek(SeekFrom::Start(size as u64)).is_err() {
                    return (DOSTRUE, ERROR_SEEK_ERROR);
                }
                (size as u32, 0)
            }
            ACTION_CREATE_DIR => {
                // Arg1 = lock, Arg2 = BSTR name. Result is a lock on the new
                // directory (the caller frees it).
                if let Some(err) = self.write_refusal() {
                    return (DOSFALSE, err);
                }
                let name_bptr = arg(bus, 2);
                let name = read_bstr(bus, name_bptr);
                let Some(rec) = self.resolve_for_create(arg(bus, 1), &name) else {
                    return (DOSFALSE, ERROR_OBJECT_NOT_FOUND);
                };
                if let Some(err) = Self::host_config_refusal(&rec) {
                    return (DOSFALSE, err);
                }
                let path = self.lock_path(&rec);
                if path.exists() {
                    return (DOSFALSE, ERROR_OBJECT_EXISTS);
                }
                if let Err(e) = std::fs::create_dir(&path) {
                    return (DOSFALSE, host_error(&e));
                }
                if let Some(parent) = path.parent() {
                    self.invalidate_dir(parent);
                }
                match self.alloc_lock(bus, board_base, ACCESS_READ, rec) {
                    Some(addr) => (addr >> 2, 0),
                    None => (DOSFALSE, ERROR_OBJECT_NOT_FOUND),
                }
            }
            ACTION_DELETE_OBJECT => {
                // Arg1 = lock, Arg2 = BSTR name.
                if let Some(err) = self.write_refusal() {
                    return (DOSFALSE, err);
                }
                let name_bptr = arg(bus, 2);
                let name = read_bstr(bus, name_bptr);
                let Some(rec) = self.resolve(arg(bus, 1), &name) else {
                    return (DOSFALSE, ERROR_OBJECT_NOT_FOUND);
                };
                // An empty name on the root lock (or "Volume:") is the
                // volume's own root directory. It is the mount, not an
                // entry in it: the guest cannot remove the host directory
                // it was given, empty or not.
                if rec.rel.as_os_str().is_empty() {
                    return (DOSFALSE, ERROR_OBJECT_IN_USE);
                }
                let path = self.lock_path(&rec);
                let meta = match std::fs::symlink_metadata(&path) {
                    Ok(m) => m,
                    Err(e) => return (DOSFALSE, host_error(&e)),
                };
                // The object's own delete-protection bit (kept in the .uaem
                // sidecar) refuses the delete, per the ACTION_DELETE_OBJECT
                // autodoc. A residual host permission failure stays
                // ERROR_WRITE_PROTECTED via host_error, which the same autodoc
                // sanctions ("a delete operation on a file also implies a
                // write"); the whole-volume case returns
                // ERROR_DISK_WRITE_PROTECTED through write_refusal above.
                if read_uaem(&path).is_some_and(|u| u.protection & FIBF_DELETE != 0) {
                    return (DOSFALSE, ERROR_DELETE_PROTECTED);
                }
                let res = if meta.is_dir() {
                    std::fs::remove_dir(&path)
                } else {
                    std::fs::remove_file(&path)
                };
                match res {
                    Ok(()) => {
                        // The attribute sidecar belongs to the file, not to the
                        // guest: it goes with it.
                        let _ = std::fs::remove_file(uaem_path(&path));
                        if let Some(parent) = path.parent() {
                            self.invalidate_dir(parent);
                        }
                        (DOSTRUE, 0)
                    }
                    Err(e) => (DOSFALSE, host_error(&e)),
                }
            }
            ACTION_RENAME_OBJECT => {
                // Arg1 = source lock, Arg2 = BSTR source name,
                // Arg3 = target dir lock, Arg4 = BSTR target name. Both locks
                // reached this handler, so both are on this unit's volume.
                if let Some(err) = self.write_refusal() {
                    return (DOSFALSE, err);
                }
                let (from_bptr, to_bptr) = (arg(bus, 2), arg(bus, 4));
                let from_name = read_bstr(bus, from_bptr);
                let to_name = read_bstr(bus, to_bptr);
                let Some(from) = self.resolve(arg(bus, 1), &from_name) else {
                    return (DOSFALSE, ERROR_OBJECT_NOT_FOUND);
                };
                let Some(to) = self.resolve_for_create(arg(bus, 3), &to_name) else {
                    return (DOSFALSE, ERROR_DIRECTORY_NOT_FOUND);
                };
                if let Some(err) = Self::host_config_refusal(&to) {
                    return (DOSFALSE, err);
                }
                let (from_path, to_path) = (self.lock_path(&from), self.lock_path(&to));
                // A rename that only changes case is not an overwrite: on a
                // case-insensitive host the two paths are the same file.
                let renaming_in_place = from_path == to_path;
                if to_path.exists() && !renaming_in_place {
                    return (DOSFALSE, ERROR_OBJECT_EXISTS);
                }
                match std::fs::rename(&from_path, &to_path) {
                    Ok(()) => {
                        let (from_uaem, to_uaem) = (uaem_path(&from_path), uaem_path(&to_path));
                        if from_uaem.exists() {
                            let _ = std::fs::rename(&from_uaem, &to_uaem);
                        }
                        if let Some(parent) = from_path.parent() {
                            self.invalidate_dir(parent);
                        }
                        if let Some(parent) = to_path.parent() {
                            self.invalidate_dir(parent);
                        }
                        (DOSTRUE, 0)
                    }
                    Err(e) => (DOSFALSE, host_error(&e)),
                }
            }
            ACTION_SET_DATE => {
                // Arg2 = lock, Arg3 = BSTR name, Arg4 = ptr to DateStamp.
                if let Some(err) = self.write_refusal() {
                    return (DOSFALSE, err);
                }
                let name_bptr = arg(bus, 3);
                let name = read_bstr(bus, name_bptr);
                let Some(rec) = self.resolve(arg(bus, 2), &name) else {
                    return (DOSFALSE, ERROR_OBJECT_NOT_FOUND);
                };
                let ds = arg(bus, 4);
                let (days, mins, ticks) = (
                    bus.read_long(ds),
                    bus.read_long(ds + 4),
                    bus.read_long(ds + 8),
                );
                let path = self.lock_path(&rec);
                if let Err(e) = set_host_mtime(&path, days, mins, ticks) {
                    return (DOSFALSE, host_error(&e));
                }
                // If a sidecar already exists (for protection or a comment), keep
                // its stored date in step with the new mtime. A file with only a
                // date and no other attributes needs no sidecar -- the mtime holds
                // it -- so we never create one here.
                if let Some(mut info) = read_uaem(&path) {
                    info.date = Some((days, mins, ticks));
                    if let Err(e) = write_uaem(&path, &info) {
                        return (DOSFALSE, host_error(&e));
                    }
                }
                (DOSTRUE, 0)
            }
            ACTION_SET_COMMENT => {
                // Arg2 = lock, Arg3 = BSTR name, Arg4 = BSTR comment. The host
                // cannot hold a file comment, so it goes in the .uaem sidecar.
                if let Some(err) = self.write_refusal() {
                    return (DOSFALSE, err);
                }
                let name_bptr = arg(bus, 3);
                let name = read_bstr(bus, name_bptr);
                let comment_bptr = arg(bus, 4);
                let comment = read_bstr(bus, comment_bptr);
                let Some(rec) = self.resolve(arg(bus, 2), &name) else {
                    return (DOSFALSE, ERROR_OBJECT_NOT_FOUND);
                };
                let path = self.lock_path(&rec);
                if !path.exists() {
                    return (DOSFALSE, ERROR_OBJECT_NOT_FOUND);
                }
                // Keep the existing protection and date -- including a
                // denied `w` held only in the host mode -- and change just
                // the comment.
                let mut info = read_attributes(&path);
                info.comment = comment;
                match write_uaem(&path, &info) {
                    Ok(()) => (DOSTRUE, 0),
                    Err(e) => (DOSFALSE, host_error(&e)),
                }
            }
            // Relabel: the volume name comes from the config, not the guest.
            ACTION_RENAME_DISK => (DOSFALSE, ERROR_ACTION_NOT_KNOWN),
            _ => {
                log::debug!(
                    "filesys: {}: unhandled action {dp_type}",
                    device_name(self.index)
                );
                (DOSFALSE, ERROR_ACTION_NOT_KNOWN)
            }
        }
    }
}

/// The guest-memory view the packet engine works through while a doorbell is
/// serviced: the board's own window (`image`, taken out of the device for the
/// duration), all RAM the CPU can see (chip, slow, Ramsey motherboard and
/// CPU-slot accelerator fast RAM, and every RAM-backed Zorro board), and the
/// ROMs read-only (the romtags cull reads resident tags in Kickstart).
/// Deliberately wider than the 24-bit Zorro II DMA decode a real bus-master
/// gets: DosPackets and I/O buffers live wherever exec allocated them -- on a
/// big-box machine that is the 32-bit motherboard RAM -- and this board is
/// paravirtual, not a DMA engine.
struct GuestBus<'a> {
    base: u32,
    image: Vec<u8>,
    mem: &'a mut Memory,
    /// Accesses outside guest memory so far. A packet with a bogus buffer
    /// makes one per byte, so only the first is logged as it happens; the
    /// rest are summarized when the bus is dropped.
    faults: u64,
}

impl GuestBus<'_> {
    fn new(base: u32, image: Vec<u8>, mem: &mut Memory) -> GuestBus<'_> {
        GuestBus {
            base,
            image,
            mem,
            faults: 0,
        }
    }

    fn fault(&mut self, what: &str, addr: u32) {
        if self.faults == 0 {
            log::warn!("filesys: guest {what} at {addr:#010X}");
        }
        self.faults += 1;
    }
}

impl Drop for GuestBus<'_> {
    fn drop(&mut self) {
        if self.faults > 1 {
            log::warn!(
                "filesys: {} more guest accesses outside its memory in the same request",
                self.faults - 1
            );
        }
    }
}

impl GuestBus<'_> {
    fn byte_mut(&mut self, addr: u32) -> Option<&mut u8> {
        let off = addr.wrapping_sub(self.base) as usize;
        if off < self.image.len() {
            return Some(&mut self.image[off]);
        }
        let a = addr as usize;
        if a < self.mem.chip_ram.len() {
            return Some(&mut self.mem.chip_ram[a]);
        }
        let slow = crate::memory::SLOW_RAM_BASE as usize;
        if a >= slow && a < slow + self.mem.slow_ram.len() {
            return Some(&mut self.mem.slow_ram[a - slow]);
        }
        let mb = self.mem.mb_ram_base() as usize;
        if a >= mb && a < mb + self.mem.mb_ram.len() {
            return Some(&mut self.mem.mb_ram[a - mb]);
        }
        let accel = crate::memory::ACCEL_RAM_BASE as usize;
        if a >= accel && a < accel + self.mem.accel_ram.len() {
            return Some(&mut self.mem.accel_ram[a - accel]);
        }
        if let Some((board, off)) = self.mem.zorro.region_at(addr, 1) {
            return Some(&mut self.mem.zorro.board_ram_mut(board)[off]);
        }
        None
    }

    fn get(&mut self, addr: u32) -> u8 {
        if let Some(b) = self.byte_mut(addr) {
            return *b;
        }
        let a = u64::from(addr);
        if (crate::memory::ROM_BASE..0x0100_0000).contains(&a) && !self.mem.rom.is_empty() {
            // A 256K ROM mirrors across the 512K window (no A18 decode).
            let off = (a - crate::memory::ROM_BASE) as usize;
            return self.mem.rom[off % self.mem.rom.len()];
        }
        let ext = a.wrapping_sub(self.mem.extended_rom_base) as usize;
        if a >= self.mem.extended_rom_base && ext < self.mem.extended_rom.len() {
            return self.mem.extended_rom[ext];
        }
        self.fault("read outside RAM/ROM", addr);
        0
    }

    fn put(&mut self, addr: u32, value: u8) {
        match self.byte_mut(addr) {
            Some(b) => *b = value,
            None => self.fault("write outside RAM", addr),
        }
    }
}

impl AddressBus for GuestBus<'_> {
    fn read_byte(&mut self, addr: u32) -> u8 {
        self.get(addr)
    }
    fn read_word(&mut self, addr: u32) -> u16 {
        (u16::from(self.get(addr)) << 8) | u16::from(self.get(addr.wrapping_add(1)))
    }
    fn read_long(&mut self, addr: u32) -> u32 {
        (u32::from(self.read_word(addr)) << 16) | u32::from(self.read_word(addr.wrapping_add(2)))
    }
    fn write_byte(&mut self, addr: u32, value: u8) {
        self.put(addr, value);
    }
    fn write_word(&mut self, addr: u32, value: u16) {
        self.put(addr, (value >> 8) as u8);
        self.put(addr.wrapping_add(1), value as u8);
    }
    fn write_long(&mut self, addr: u32, value: u32) {
        self.write_word(addr, (value >> 16) as u16);
        self.write_word(addr.wrapping_add(2), value as u16);
    }
}

impl FilesysBoard {
    /// The (bank, register) a window offset falls in, if it is a register.
    fn reg_at(off: u32) -> Option<(Bank, u32)> {
        if let Some(bank) = off.checked_sub(clipboard::CLIP_REGS_OFFSET) {
            if bank < clipboard::CLIP_BANK_SIZE {
                return Some((Bank::Clipboard, bank));
            }
        }
        let bank = off.checked_sub(REGS_OFFSET)?;
        let unit = (bank / REG_BANK_SIZE) as usize;
        (unit < MOUNT_MAX_COUNT).then_some((Bank::Unit(unit), bank % REG_BANK_SIZE))
    }

    /// REG_DOSPKT of the clipboard unit: its HOSTCLIP device takes the
    /// startup packet (wiring dn_Task so DOS does not restart the process)
    /// and answers anything else with ERROR_ACTION_NOT_KNOWN -- it is not a
    /// filesystem, and a stray `HOSTCLIP:` reference must fail, not hang.
    fn ring_clipboard_doorbell(&mut self, pkt: u32, host: &mut DeviceHost) {
        let Some(base) = self.board_base else {
            log::warn!("clipboard: doorbell before expansion init");
            return;
        };
        let port = self.image_long(clipboard::CLIP_REGS_OFFSET + REG_MSGPORT);
        // The first packet is the startup packet, whatever its shape (V36
        // ACTION_STARTUP with the DeviceNode in dp_Arg3, or Kickstart 1.3's
        // boot-path BCPL parameters with dp_Arg3 NULL; see FilesysUnit).
        let first = !std::mem::replace(&mut self.clipboard_started, true);
        self.with_guest_bus(host, base, |_, bus| {
            let (res1, res2) = if first {
                let dn = bus.read_long(pkt + 20 + 8) << 2; // dp_Arg3
                if dn != 0 {
                    bus.write_long(dn + DEVICENODE_TASK, port);
                }
                log::info!("clipboard: guest bridge process started");
                (DOSTRUE, 0)
            } else {
                (DOSFALSE, ERROR_ACTION_NOT_KNOWN)
            };
            bus.write_long(pkt + 12, res1); // dp_Res1
            bus.write_long(pkt + 16, res2); // dp_Res2
        });
        self.latch(clipboard::CLIP_REGS_OFFSET + REG_RESULT, RES_REPLY);
        self.latch(clipboard::CLIP_REGS_OFFSET + REG_ARG, 0);
    }

    /// Run `f` against the guest-memory view. The window image is moved into
    /// the [`GuestBus`] for the duration so the engine sees its own board
    /// through the same bus as the rest of guest memory.
    fn with_guest_bus<R>(
        &mut self,
        host: &mut DeviceHost,
        base: u32,
        f: impl FnOnce(&mut Self, &mut GuestBus) -> R,
    ) -> R {
        let mut bus = GuestBus::new(base, std::mem::take(&mut self.image), host.memory_mut());
        let r = f(self, &mut bus);
        self.image = std::mem::take(&mut bus.image);
        r
    }

    /// DIAG_DOORBELL: expansion init runs exactly once per boot. (Re)capture
    /// the board base (the doorbell value: DiagPoint's A0) and drop every
    /// per-boot structure -- after a warm reboot the old ports, locks, and
    /// open files are stale, and exec tends to reallocate the new handler
    /// ports at the same addresses, which would misroute the startup packets
    /// of the new boot. Rebuild from a fresh default, keeping only the
    /// configuration, so a newly added per-boot field can never be left
    /// un-reset (this is how next_file_key came to be missed).
    fn diag_entry(&mut self, base: u32, host: &mut DeviceHost) {
        self.rebuild_from_config();
        self.board_base = Some(base);
        log::info!(
            "filesys: expansion init at board {base:#010X}, {} mount(s)",
            self.units.len()
        );
        self.with_guest_bus(host, base, |board, bus| {
            board.write_startup_msgs(bus, base);
            if board.cull_rom_scsi_device {
                let culled = crate::romtags::cull_rom_device(bus, "scsi.device");
                log::info!("romtags: {culled} ROM scsi.device resident(s) culled");
            }
        });
    }

    /// REG_DOSPKT: handle the DosPacket at `pkt` for `unit`, filling
    /// dp_Res1/dp_Res2 and latching REG_RESULT/REG_ARG.
    fn ring_doorbell(&mut self, unit: usize, pkt: u32, host: &mut DeviceHost) {
        let Some(base) = self.board_base else {
            log::warn!("filesys: doorbell for unit {unit} before expansion init");
            return;
        };
        let port = self.units.get(unit).and_then(|u| u.port).unwrap_or(0);
        // Any packet touching a mount is host filesystem traffic: blink the
        // HDD LED, mirroring a real filesystem handler's disk access.
        self.activity = true;
        let mut guest_op = None;
        let (res1, res2, dp_type) = self.with_guest_bus(host, base, |board, bus| {
            let dp_type = bus.read_long(pkt + 8) as i32;
            let (res1, res2) = board.handle_packet(bus, unit, port, pkt, &mut guest_op);
            bus.write_long(pkt + 12, res1); // dp_Res1
            bus.write_long(pkt + 16, res2); // dp_Res2
            (res1, res2, dp_type)
        });
        log::debug!(
            "filesys: {}: packet type {dp_type} at {pkt:#010X} -> res1={res1:#X} res2={res2}",
            device_name(unit),
        );
        // REG_RESULT tells the handler what to do next (reply the packet,
        // then Add/RemDosEntry the node in REG_ARG).
        let (result, arg) = match guest_op {
            Some(GuestOp::AddVolume(vol)) => (RES_ADDVOLUME, vol),
            Some(GuestOp::Die(vol)) => (RES_DIE, vol),
            None => (RES_REPLY, 0),
        };
        self.latch(
            REGS_OFFSET + unit as u32 * REG_BANK_SIZE + REG_RESULT,
            result,
        );
        self.latch(REGS_OFFSET + unit as u32 * REG_BANK_SIZE + REG_ARG, arg);
    }

    /// Store a longword into the window image (register latch).
    fn latch(&mut self, off: u32, value: u32) {
        self.image[off as usize..off as usize + 4].copy_from_slice(&value.to_be_bytes());
    }

    /// Read back a longword latched into the window image.
    fn image_long(&self, off: u32) -> u32 {
        let off = off as usize;
        u32::from_be_bytes(self.image[off..off + 4].try_into().unwrap())
    }

    /// Whether this write is the one that completes the longword register
    /// starting at `reg_off`: either the whole 32 bits in one access (a
    /// 32-bit guest data bus, 68020+), or the low word of a `move.l` a
    /// 68000/68010's 16-bit-wide bus always splits into two word bus
    /// cycles -- high word to `reg_off`, then low word to `reg_off + 2`
    /// (see `write_move_dest_68000` in the CPU core). Our guest ROM and
    /// handler only ever store these registers with `move.l`/`ULONG =`, so
    /// this covers every write shape they can produce; firing on the high
    /// word alone would act on half a value.
    fn completes_long_reg(off: u32, size: usize, reg_off: u32) -> bool {
        (size == 4 && off == reg_off) || (size == 2 && off == reg_off + 2)
    }
}

impl ZorroDevice for FilesysBoard {
    /// The window is honest memory on the read side: registers are latched
    /// into the image, so any size or alignment reads what was stored.
    fn read(&mut self, off: u32, size: usize, _host: &mut DeviceHost) -> u32 {
        let off = off as usize;
        if off + size > self.image.len() {
            return 0;
        }
        self.image[off..off + size]
            .iter()
            .fold(0, |acc, &b| (acc << 8) | u32::from(b))
    }

    /// The handler ROM: every HOSTFS handler process runs in place from
    /// it (`dn_SegList` points into the window). Only the code is offered;
    /// the mount table, register banks and lock pool above it stay on the
    /// device path.
    fn plain_rom(&self) -> Option<(u32, &[u8])> {
        let rom = self
            .image
            .get(ROM_OFFSET..ROM_OFFSET + FILESYS_HANDLER.len())?;
        Some((ROM_OFFSET as u32, rom))
    }

    fn write(&mut self, off: u32, size: usize, value: u32, host: &mut DeviceHost) {
        // Latch first: the window behaves as RAM apart from the doorbells.
        let at = off as usize;
        if at + size <= self.image.len() {
            for i in 0..size {
                self.image[at + i] = (value >> (8 * (size - 1 - i))) as u8;
            }
        }
        if Self::completes_long_reg(off, size, DIAG_DOORBELL) {
            self.diag_entry(self.image_long(DIAG_DOORBELL), host);
        } else if let Some((Bank::Unit(unit), reg)) = Self::reg_at(off) {
            let reg_off = REGS_OFFSET + unit as u32 * REG_BANK_SIZE;
            if Self::completes_long_reg(reg, size, REG_DOSPKT) {
                let pkt = self.image_long(reg_off + REG_DOSPKT);
                self.ring_doorbell(unit, pkt, host);
            } else if Self::completes_long_reg(reg, size, REG_MSGPORT) {
                let port = self.image_long(reg_off + REG_MSGPORT);
                if let Some(u) = self.units.get_mut(unit) {
                    u.port = (port != 0).then_some(port);
                    if port == 0 {
                        log::info!("filesys: {}: handler exited", device_name(unit));
                    }
                }
            }
        } else if let Some((Bank::Clipboard, reg)) = Self::reg_at(off) {
            let bank = clipboard::CLIP_REGS_OFFSET;
            if Self::completes_long_reg(reg, size, REG_DOSPKT) {
                let pkt = self.image_long(bank + REG_DOSPKT);
                self.ring_clipboard_doorbell(pkt, host);
            } else if Self::completes_long_reg(reg, size, clipboard::CLIP_REG_CTRL) {
                let verb = self.image_long(bank + clipboard::CLIP_REG_CTRL);
                self.clipboard.control(verb, &mut self.image);
            } else if Self::completes_long_reg(reg, size, clipboard::CLIP_REG_GUESTGEN) {
                let gen = self.image_long(bank + clipboard::CLIP_REG_GUESTGEN);
                self.clipboard.note_guest_gen(gen);
            }
        }
    }

    fn peek_word(&self, off: u32) -> Option<u16> {
        let off = off as usize;
        (off + 2 <= self.image.len())
            .then(|| u16::from_be_bytes([self.image[off], self.image[off + 1]]))
    }

    fn tick(&mut self, _cck: u32, _host: &mut DeviceHost) {}

    fn next_deadline(&self) -> crate::zorro_device::DeviceDeadline {
        // Nothing runs on the clock. The clipboard doorbell rises when the
        // host stages text, which the frontend does between CPU slices.
        crate::zorro_device::DeviceDeadline::Idle
    }

    /// The clipboard unit's doorbell: held while host text is waiting and
    /// the guest bridge has a server to answer it.
    fn int2_line(&self) -> bool {
        self.clipboard.int2_line()
    }

    fn take_activity(&mut self) -> bool {
        std::mem::take(&mut self.activity)
    }

    fn reset(&mut self) {
        // Power-on state: per-boot structures dropped, configuration kept.
        // The next DIAG_DOORBELL rebuilds the rest.
        self.rebuild_from_config();
    }

    fn kind(&self) -> &'static str {
        "filesys"
    }
}

/// Metadata from a UAE `.uaem` sidecar file: the attributes a host
/// filesystem cannot hold (script/pure/archive bits, file comment, exact
/// datestamp), written by UAE-family emulators next to the real file.
#[derive(Default)]
struct UaemInfo {
    /// fib_Protection value (deny-style rwed like the FIB wants). 0 is the
    /// default (rwed all allowed, no h/s/p/a), which needs no sidecar.
    protection: u32,
    /// DateStamp, when the sidecar's timestamp parses.
    date: Option<DateStamp>,
    comment: Vec<u8>,
}

/// Read and parse the `.uaem` sidecar of `path`, if any.
fn read_uaem(path: &Path) -> Option<UaemInfo> {
    parse_uaem(&std::fs::read(uaem_path(path)).ok()?)
}

/// The attributes of `path` as Examine would report them: the sidecar when
/// one exists, otherwise what the host mode implies (fill_fib's fallback --
/// read-only denies `w`). A read-modify-write of one attribute must start
/// from this, not from a bare `read_uaem`, or a host-read-only file with no
/// sidecar would lose its denied `w` in the rewrite.
fn read_attributes(path: &Path) -> UaemInfo {
    read_uaem(path).unwrap_or_else(|| UaemInfo {
        protection: match std::fs::metadata(path) {
            Ok(m) if m.permissions().readonly() => FIBF_WRITE,
            _ => 0,
        },
        ..UaemInfo::default()
    })
}

/// Mirror a protection mask's FIBF_WRITE bit onto the host mode, the one
/// protection the host holds natively: a denied `w` becomes the read-only
/// flag (fill_fib maps it back), so it needs no `.uaem` sidecar and
/// host-side tools see it too.
#[cfg(unix)]
fn apply_host_write_bit(path: &Path, protection: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let perms = std::fs::metadata(path)?.permissions();
    let mode = perms.mode();
    // Deny: clear every write bit (that is what `readonly()` reports on).
    // Allow: the owner bit is enough, leave group/other to the file.
    let new_mode = if protection & FIBF_WRITE != 0 {
        mode & !0o222
    } else {
        mode | 0o200
    };
    if new_mode != mode {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(new_mode))?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn apply_host_write_bit(path: &Path, protection: u32) -> std::io::Result<()> {
    let mut perms = std::fs::metadata(path)?.permissions();
    let deny = protection & FIBF_WRITE != 0;
    if perms.readonly() != deny {
        // Not the world-writable hazard clippy fears: this mirrors the
        // guest's own protection choice onto its own file.
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(deny);
        std::fs::set_permissions(path, perms)?;
    }
    Ok(())
}

/// ACTION_SET_PROTECT's semantics: the `w` bit lands in the host mode, the
/// rest of the mask (and any existing comment) in the `.uaem` sidecar --
/// which write_uaem removes again when the mode alone says it all.
fn set_protection(path: &Path, protection: u32) -> std::io::Result<()> {
    let mut info = read_uaem(path).unwrap_or_default();
    info.protection = protection;
    write_uaem(path, &info)
}

/// Protection, datestamp, and comment of a host object, for a FIB or an
/// ExAllData entry. They come from the UAE `.uaem` sidecar when one exists
/// (written by UAE-family emulators for the attributes a host filesystem
/// cannot hold: script/pure/archive, comments, exact datestamps). Otherwise
/// fall back to what the host can express: read-only denies `w`; `e` stays
/// allowed (mapping Unix x to it would stop most copied binaries from
/// running) -- both matching the UAE fsdb.
fn host_attributes(path: &Path, meta: &std::fs::Metadata) -> (u32, DateStamp, Vec<u8>) {
    let uaem = read_uaem(path);
    let protection = match &uaem {
        Some(u) => u.protection,
        None if meta.permissions().readonly() => FIBF_WRITE,
        None => 0,
    };
    let date = uaem
        .as_ref()
        .and_then(|u| u.date)
        .unwrap_or_else(|| amiga_datestamp(meta.modified().ok()));
    let comment = uaem.map(|u| u.comment).unwrap_or_default();
    (protection, date, comment)
}

/// Pack one ExAllData entry at `at`, returning the address of the next entry,
/// or `None` (writing nothing) if it does not fit before `end`. The layout
/// matches the UAE filesys exalldo(): the fields the `ed_type` level requests
/// are cumulative from ed_Next up, the strings follow the last field, and each
/// string's slot is rounded up to a longword so entries stay aligned. The
/// comment is a plain C string (the "ed_Comment is a BSTR" behavior was a V37
/// FFS bug the autodoc warns about, not the contract).
#[allow(clippy::too_many_arguments)]
fn write_exall_entry(
    bus: &mut dyn AddressBus,
    at: u32,
    end: u64,
    ed_type: u32,
    name: &[u8],
    entry_type: i32,
    size: u64,
    protection: u32,
    (days, mins, ticks): DateStamp,
    comment: &[u8],
) -> Option<u32> {
    let mut fixed = 4u32; // ed_Next
    let mut strings = 0u32;
    if ed_type >= 1 {
        fixed += 4; // ed_Name
        strings += (name.len() as u32 + 1).next_multiple_of(4);
    }
    if ed_type >= 2 {
        fixed += 4; // ed_Type
    }
    if ed_type >= 3 {
        fixed += 4; // ed_Size
    }
    if ed_type >= 4 {
        fixed += 4; // ed_Prot
    }
    if ed_type >= 5 {
        fixed += 12; // ed_Days/Mins/Ticks
    }
    if ed_type >= 6 {
        fixed += 4; // ed_Comment
        strings += (comment.len() as u32 + 1).next_multiple_of(4);
    }
    if ed_type >= 7 {
        fixed += 4; // ed_OwnerUID/GID (two words)
    }
    if ed_type >= 8 {
        fixed += 8; // 64-bit size
    }
    let total = fixed + strings;
    if u64::from(at) + u64::from(total) > end {
        return None;
    }

    let next = at + total;
    bus.write_long(at, next); // ed_Next; the caller zeroes the last one
    let mut sp = at + fixed; // string cursor
    if ed_type >= 1 {
        bus.write_long(at + 4, sp);
        write_bytes(bus, sp, name);
        bus.write_byte(sp + name.len() as u32, 0);
        // Advance by the rounded slot the size accounting reserved, so the
        // next string starts longword-aligned as documented.
        sp += (name.len() as u32 + 1).next_multiple_of(4);
    }
    if ed_type >= 2 {
        bus.write_long(at + 8, entry_type as u32);
    }
    if ed_type >= 3 {
        bus.write_long(at + 12, size.min(u32::MAX as u64) as u32);
    }
    if ed_type >= 4 {
        bus.write_long(at + 16, protection);
    }
    if ed_type >= 5 {
        bus.write_long(at + 20, days);
        bus.write_long(at + 24, mins);
        bus.write_long(at + 28, ticks);
    }
    if ed_type >= 6 {
        bus.write_long(at + 32, sp);
        write_bytes(bus, sp, comment);
        bus.write_byte(sp + comment.len() as u32, 0);
    }
    if ed_type >= 7 {
        bus.write_long(at + 36, 0); // uid/gid: the host has no Amiga owner
    }
    if ed_type >= 8 {
        bus.write_long(at + 40, (size >> 32) as u32);
        bus.write_long(at + 44, size as u32);
    }
    Some(next)
}

/// The attribute sidecar that belongs to a host path.
fn uaem_path(path: &Path) -> PathBuf {
    let mut side = path.as_os_str().to_owned();
    side.push(".uaem");
    PathBuf::from(side)
}

/// Persist `info` to `path`'s `.uaem` sidecar, or delete the sidecar when the
/// host object itself can carry everything: the mtime holds the date, the
/// host read-only flag holds a denied `w`, and default attributes need
/// nothing at all. Only the bits with no host representation (h/s/p/a,
/// denied r/e/d, a comment) force a sidecar. The line format matches
/// amiberry's fsdb_host.cpp, so sidecars stay interoperable between the two
/// emulators.
fn write_uaem(path: &Path, info: &UaemInfo) -> std::io::Result<()> {
    // The `w` bit lives in the host mode; sync it here rather than in the
    // callers, or deleting a sidecar whose only content was a denied `w`
    // (the fast path below) could leave the mode stale and lose the bit.
    apply_host_write_bit(path, info.protection)?;
    let side = uaem_path(path);
    if info.protection & 0xFF & !FIBF_WRITE == 0 && info.comment.is_empty() {
        return match std::fs::remove_file(&side) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            other => other,
        };
    }

    // The rwed group is stored deny-style in fib_Protection; `^ 0xF` turns it
    // back into the "allowed" letters the sidecar shows (the inverse of
    // parse_uaem's flip). h/s/p/a are stored directly.
    let mode = info.protection ^ 0xF;
    let mut line: Vec<u8> = (0..8)
        .zip(b"hsparwed")
        .map(|(i, &l)| if mode & (1 << (7 - i)) != 0 { l } else { b'-' })
        .collect();

    let (days, mins, ticks) = info.date.unwrap_or_else(|| {
        amiga_datestamp(std::fs::metadata(path).ok().and_then(|m| m.modified().ok()))
    });
    let (y, m, d) = civil_from_days(days_from_civil(1978, 1, 1) + i64::from(days));
    let text = format!(
        " {y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}.{:02}",
        mins / 60,
        mins % 60,
        ticks / 50,
        (ticks % 50) * 2,
    );
    line.extend_from_slice(text.as_bytes());
    if !info.comment.is_empty() {
        line.push(b' ');
        // The sidecar body is UTF-8 like the host filenames (amiberry writes
        // the comment through the same host-name encoding).
        line.extend_from_slice(latin1_to_utf8(&info.comment).as_bytes());
    }
    line.push(b'\n');

    // Write through a temp file and rename so a crash never leaves a truncated
    // sidecar in place of the old one (matching amiberry).
    let tmp = {
        let mut t = side.clone().into_os_string();
        t.push(".tmp");
        PathBuf::from(t)
    };
    std::fs::write(&tmp, &line)?;
    std::fs::rename(&tmp, &side)
}

/// The civil date of `z` days since 1970-01-01 (Howard Hinnant's algorithm,
/// the inverse of [`days_from_civil`]).
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Open an existing file writable, the way AmigaDOS hands out a file handle.
/// When the host denies write only because the file or its filesystem is
/// read-only, fall back to a read-only handle, so a later write fails as it
/// would on a protected Amiga file. Any other error propagates unchanged.
/// The configuration file a later run loads from its working directory
/// without being asked (`implicit_config_file` in main.rs). A guest that
/// could write one into a mounted directory would choose the host paths,
/// plugins and network access of the next machine started there, which is
/// more than the directory it was given. So a guest may read a file of this
/// name but not create, overwrite, extend, truncate or rename onto one, in
/// any directory of any mount.
const IMPLICIT_CONFIG_NAME: &str = "copperline.toml";

pub(crate) fn names_implicit_config(rel: &Path) -> bool {
    rel.file_name()
        .and_then(|name| name.to_str())
        // Windows drops trailing dots and spaces from a name, so those
        // spellings reach the same file.
        .map(|name| name.trim_end_matches(['.', ' ']))
        .is_some_and(|name| name.eq_ignore_ascii_case(IMPLICIT_CONFIG_NAME))
}

fn open_existing(path: &Path) -> std::io::Result<std::fs::File> {
    use std::io::ErrorKind as K;
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .or_else(|e| match e.kind() {
            K::PermissionDenied | K::ReadOnlyFilesystem => std::fs::File::open(path),
            _ => Err(e),
        })
}

/// Map a host I/O error onto the AmigaDOS error the guest expects, so a full
/// disk says "disk full" rather than a generic failure.
fn host_error(e: &std::io::Error) -> u32 {
    use std::io::ErrorKind as K;
    match e.kind() {
        K::NotFound => ERROR_OBJECT_NOT_FOUND,
        K::PermissionDenied => ERROR_WRITE_PROTECTED,
        K::AlreadyExists => ERROR_OBJECT_EXISTS,
        K::DirectoryNotEmpty => ERROR_DIRECTORY_NOT_EMPTY,
        K::StorageFull => ERROR_DISK_FULL,
        K::CrossesDevices => ERROR_RENAME_ACROSS_DEVICES,
        K::InvalidFilename => ERROR_INVALID_COMPONENT_NAME,
        _ => ERROR_SEEK_ERROR,
    }
}

/// Stamp a host file with an AmigaDOS DateStamp (days/minutes/ticks since
/// 1978-01-01). The host keeps only the modification time, which is what
/// Examine() reports back.
fn set_host_mtime(path: &Path, days: u32, mins: u32, ticks: u32) -> std::io::Result<()> {
    /// Seconds between the Unix epoch and the AmigaDOS epoch.
    const AMIGA_EPOCH_OFFSET: u64 = 252_460_800;
    let secs = AMIGA_EPOCH_OFFSET
        + u64::from(days) * 86_400
        + u64::from(mins) * 60
        + u64::from(ticks) / 50;
    // A tick is 1/50 s = 20 ms: keep the sub-second part, so a DateStamp
    // round-trips through the host mtime at its native resolution.
    let nanos = (ticks % 50) * 20_000_000;
    // checked_add: `+` panics when the sum exceeds the platform's time
    // representation (Windows FILETIME tops out around year 30828, and a
    // garbage guest DateStamp reaches far beyond), and a bad date from the
    // guest must fail the packet, not the emulator.
    let time = std::time::UNIX_EPOCH
        .checked_add(std::time::Duration::new(secs, nanos))
        .ok_or(std::io::ErrorKind::InvalidInput)?;
    std::fs::File::options()
        .write(true)
        .open(path)
        .or_else(|_| std::fs::File::open(path))?
        .set_modified(time)
}

/// Parse a `.uaem` sidecar: one line, eight flag letters ("hsparwed", a
/// letter means the bit is on), a "YYYY-MM-DD HH:MM:SS.CC" timestamp, and
/// an optional comment. Same grammar as the UAE fsdb, including the
/// `^ 0xF` flip of the rwed group into the FIB's deny convention.
fn parse_uaem(data: &[u8]) -> Option<UaemInfo> {
    let data = data.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(data); // BOM
    let flags = data.get(..8)?;
    let mut mode = 0u32;
    for (i, (&c, &l)) in flags.iter().zip(b"hsparwed").enumerate() {
        if c == l {
            mode |= 1 << (7 - i);
        }
    }
    let mut rest = &data[8..];
    while let Some(r) = rest.strip_prefix(b" ") {
        rest = r;
    }
    let (date, after) = match parse_uaem_date(rest) {
        Some((d, a)) => (Some(d), a),
        None => (None, rest),
    };
    let comment = after
        .strip_prefix(b" ")
        .and_then(|c| c.split(|&b| b == b'\n' || b == b'\r').next())
        .unwrap_or_default()
        .to_vec();
    Some(UaemInfo {
        protection: mode ^ 0xF,
        date,
        comment,
    })
}

/// Parse "YYYY-MM-DD HH:MM:SS.CC" into a DateStamp, returning the rest.
/// Converted directly from the civil date (no timezone round trip): the
/// sidecar records the guest's original DateStamp rendered as text.
fn parse_uaem_date(s: &[u8]) -> Option<(DateStamp, &[u8])> {
    // The fields are sliced by byte position, so every byte has to be a
    // whole character.
    let t = std::str::from_utf8(s.get(..22)?)
        .ok()
        .filter(|t| t.is_ascii())?;
    let b = t.as_bytes();
    if !(b[4] == b'-' && b[7] == b'-' && b[10] == b' ' && b[13] == b':') {
        return None;
    }
    let num = |r: std::ops::Range<usize>| t[r].parse::<i64>().ok();
    let days = days_from_civil(num(0..4)?, num(5..7)?, num(8..10)?) - days_from_civil(1978, 1, 1);
    let mins = num(11..13)? * 60 + num(14..16)?;
    let ticks = num(17..19)? * 50 + num(20..22)? / 2;
    if days < 0 {
        return None; // before the AmigaDOS epoch
    }
    Some(((days as u32, mins as u32, ticks as u32), &s[22..]))
}

/// Days since 1970-01-01 of a civil date (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719_468
}

// AmigaDOS filenames are ISO-8859-1 (Latin-1); the host filesystem is UTF-8.
// Latin-1 is exactly the first 256 Unicode code points, so both directions are
// a trivial per-character map and need no iconv. This mirrors amiberry's
// osdep/amiberry_filesys.cpp (utf8_to_latin1_string / iso_8859_1_to_utf8) so
// host directory mounts stay interoperable between the two emulators -- names
// that amiberry drops, we drop the same way.

/// A guest-supplied Latin-1 name -> the host UTF-8 string. Total: every byte is
/// a valid Latin-1 code point.
fn latin1_to_utf8(name: &[u8]) -> String {
    name.iter().map(|&b| b as char).collect()
}

/// A host filename -> AmigaDOS Latin-1 bytes, or None if it contains any
/// character outside Latin-1 (including invalid UTF-8). amiberry hides such
/// entries from the guest rather than mangling them; so do we.
fn utf8_to_latin1(name: &std::ffi::OsStr) -> Option<Vec<u8>> {
    name.to_str()?
        .chars()
        .map(|c| (u32::from(c) <= 0xff).then_some(c as u8))
        .collect()
}

/// The next EXAMINE_NEXT entry from a sorted listing given the last name handed
/// out (`None` to start). Positioning by name rather than index keeps a walk
/// stable when the caller deletes each entry as it goes: the entry that slides
/// into a vacated slot is never skipped, and the just-deleted name still orders
/// the search correctly even though it is gone from `names`.
fn examine_after<'a>(
    names: &'a [std::ffi::OsString],
    last: Option<&std::ffi::OsStr>,
) -> Option<&'a std::ffi::OsString> {
    match last {
        None => names.first(),
        Some(l) => names.iter().find(|n| n.as_os_str() > l),
    }
}

/// Case-insensitive component match: prefer the exact host name, else scan
/// the directory for a case-insensitive match (AmigaDOS names are
/// case-insensitive but case-preserving).
/// Whether a name the guest asked us to create is safe to create verbatim on
/// the host. "." and ".." are ordinary names on AmigaDOS but path operators to
/// the host, and a separator or NUL would let one component become several --
/// either way the write could land outside the mount.
fn is_creatable_name(comp: &str) -> bool {
    !comp.is_empty()
        && comp != "."
        && comp != ".."
        && !comp.contains('/')
        && !comp.contains('\\')
        && !comp.contains('\0')
        // ':' ends a device or volume name on AmigaDOS and is never part of a
        // file name there. A Windows host reads one as a drive-relative path
        // ("D:x", which replaces the whole path it is joined to instead of
        // extending it) or as an alternate data stream ("file:stream").
        && !comp.contains(':')
        // The .uaem sidecars are ours: a guest file by that name would shadow
        // another file's attributes and vanish from directory listings.
        && !comp.to_ascii_lowercase().ends_with(".uaem")
        && is_single_host_component(comp)
        && !(cfg!(windows) && is_windows_alias_name(comp))
}

/// Whether the host's own path parser reads `comp` as exactly one ordinary
/// name. The character checks in `is_creatable_name` are the rules we know
/// about; this asks the host, so a spelling it treats as a root, a drive
/// prefix, or a "here"/"up" step is refused even where no rule names it.
pub(crate) fn is_single_host_component(comp: &str) -> bool {
    let mut parts = Path::new(comp).components();
    matches!(
        (parts.next(), parts.next()),
        (Some(std::path::Component::Normal(name)), None) if name == std::ffi::OsStr::new(comp)
    )
}

/// Whether Win32 would open something other than a file called `comp`. A DOS
/// device name (CON, NUL, COM1, ...) names the device in every directory, with
/// or without an extension, and trailing dots and spaces are dropped, so
/// "x.uaem." is "x.uaem". Only a Windows host applies this (other hosts store
/// these names as written); the predicate itself is host-independent so every
/// platform's tests cover it.
pub(crate) fn is_windows_alias_name(comp: &str) -> bool {
    if comp.ends_with('.') || comp.ends_with(' ') {
        return true;
    }
    let stem = comp.split('.').next().unwrap_or(comp).trim_end_matches(' ');
    let stem = stem.to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return true;
    }
    // COM0-COM9 and LPT0-LPT9. Win32 also accepts the Latin-1 superscript
    // digits 1-3 as the unit, which an Amiga file name can carry.
    ["COM", "LPT"].iter().any(|port| {
        stem.strip_prefix(port).is_some_and(|unit| {
            let mut unit = unit.chars();
            matches!(
                (unit.next(), unit.next()),
                (Some('0'..='9' | '\u{b9}' | '\u{b2}' | '\u{b3}'), None)
            )
        })
    })
}

fn match_component_uncached(dir: &Path, comp: &str) -> Option<std::ffi::OsString> {
    // "." and ".." are not directory shortcuts in AmigaDOS ("/" is the
    // parent), but the host would honor them and ".." escapes the mount.
    if comp == "." || comp == ".." {
        return None;
    }
    let entries = std::fs::read_dir(dir).ok()?;
    let mut case_insensitive_match = None;
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name == comp {
            return Some(name);
        }
        if case_insensitive_match.is_none() && name.to_string_lossy().eq_ignore_ascii_case(comp) {
            case_insensitive_match = Some(name);
        }
    }
    case_insensitive_match
}

/// Total and available bytes of the host filesystem containing `path`.
///
/// The figure is the one for the filesystem `path` sits on, not the one
/// Copperline is running from: both platform calls resolve the path to its
/// own mount, so a save onto another drive is measured against that drive.
/// `path` has to exist -- for a file about to be written, ask about the
/// directory it is going into.
#[cfg(unix)]
pub(crate) fn host_fs_usage(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    let frsize = st.f_frsize as u64;
    Some((st.f_blocks as u64 * frsize, st.f_bavail as u64 * frsize))
}

/// Total and available bytes of the host filesystem containing `path`.
/// `lpFreeBytesAvailableToCaller` is the quota-aware figure, matching what
/// the statvfs `f_bavail` reports on Unix.
#[cfg(windows)]
pub(crate) fn host_fs_usage(path: &Path) -> Option<(u64, u64)> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetDiskFreeSpaceExW(
            directory: *const u16,
            free_to_caller: *mut u64,
            total: *mut u64,
            free: *mut u64,
        ) -> i32;
    }
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
    if unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, &mut total, &mut free) } == 0 {
        return None;
    }
    Some((total, avail))
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn host_fs_usage(_path: &Path) -> Option<(u64, u64)> {
    None
}

/// Fit a host filesystem's size into InfoData block counts. AmigaDOS does
/// 32-bit arithmetic on id_NumBlocks (e.g. multiplies by the block size, and
/// C:Info by 100), so double id_BytesPerBlock until the count is comfortable
/// -- the same trick as the UAE filesys, which also caps the doubling at
/// 32K blocks (beyond ~64 TiB the reported size saturates; nothing Amiga
/// cares).
fn scale_blocks(total: u64, avail: u64) -> (u32, u32, u32) {
    let mut blocksize: u64 = 512;
    while blocksize < 32768 && total / blocksize >= 0x0200_0000 {
        blocksize *= 2;
    }
    let numblocks = (total / blocksize).min(u32::MAX as u64).max(10);
    let free = (avail / blocksize).min(numblocks);
    (
        blocksize as u32,
        numblocks as u32,
        (numblocks - free) as u32,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_mounts() -> Vec<MountSpec> {
        vec![MountSpec {
            path: "/nonexistent".into(),
            volume: "Test".into(),
            boot_pri: -128,
            readonly: false,
        }]
    }

    /// A save state writes a unit's lock table in the same order however
    /// the guest took the locks, so two identical runs leave identical
    /// state files.
    #[test]
    fn lock_table_serializes_in_a_fixed_order() {
        fn state(keys: impl Iterator<Item = u32>) -> Vec<u8> {
            let mut unit = FilesysUnit::new(0, test_mounts().remove(0), 0x8000, 0x10000);
            for key in keys {
                let rel = PathBuf::from(format!("dir{key:x}"));
                unit.locks.insert(key, LockRec { rel });
            }
            let mut bytes = Vec::new();
            crate::savestate::chunk::encode(&unit, &mut bytes).unwrap();
            bytes
        }
        let keys = (0..64u32).map(|i| 0x00EA_8000 + i * LOCK_SLOT_SIZE);
        assert_eq!(state(keys.clone()), state(keys.rev()));
    }

    /// A flat big-endian RAM for driving handle_packet without a machine.
    struct RamBus(Vec<u8>);

    impl AddressBus for RamBus {
        fn read_byte(&mut self, a: u32) -> u8 {
            self.0[a as usize]
        }
        fn read_word(&mut self, a: u32) -> u16 {
            u16::from_be_bytes([self.0[a as usize], self.0[a as usize + 1]])
        }
        fn read_long(&mut self, a: u32) -> u32 {
            u32::from_be_bytes(self.0[a as usize..a as usize + 4].try_into().unwrap())
        }
        fn write_byte(&mut self, a: u32, v: u8) {
            self.0[a as usize] = v;
        }
        fn write_word(&mut self, a: u32, v: u16) {
            self.0[a as usize..a as usize + 2].copy_from_slice(&v.to_be_bytes());
        }
        fn write_long(&mut self, a: u32, v: u32) {
            self.0[a as usize..a as usize + 4].copy_from_slice(&v.to_be_bytes());
        }
    }

    impl RamBus {
        fn cstring(&self, at: u32) -> Vec<u8> {
            let mut v = Vec::new();
            let mut a = at as usize;
            while self.0[a] != 0 {
                v.push(self.0[a]);
                a += 1;
            }
            v
        }
    }

    /// A single mounted HOSTFS unit backed by a temp dir, over a flat guest
    /// RAM, for driving `handle_packet` without a machine. Fixed guest
    /// addresses for the objects a packet references; the temp dir is removed
    /// on drop.
    struct FsTester {
        root: PathBuf,
        board: FilesysBoard,
        bus: RamBus,
        guest_op: Option<GuestOp>,
    }

    impl FsTester {
        const BOARD_BASE: u32 = 0x1_0000;
        const PORT: u32 = 0x3000;
        const PKT: u32 = 0x2000;
        const DN: u32 = 0x1000;
        const FH: u32 = 0x4000;
        const NAME: u32 = 0x5000;
        const BUF: u32 = 0x6000;

        /// Mount `tag` and send the startup packet, so the unit is wired.
        fn mounted(tag: &str) -> Self {
            let root = std::env::temp_dir().join(format!("clfs-{tag}-{}", std::process::id()));
            std::fs::create_dir_all(&root).unwrap();
            let mut board = FilesysBoard::default();
            board.set_mounts(vec![MountSpec {
                path: root.clone(),
                volume: "Test".into(),
                boot_pri: -128,
                readonly: false,
            }]);
            let mut fs = Self {
                root,
                board,
                bus: RamBus(vec![0u8; 0x2_0000]),
                guest_op: None,
            };
            fs.send(0, [0, 0, Self::DN >> 2]);
            fs
        }

        /// Post one packet of type `ty` with three args; returns (Res1, Res2).
        fn send(&mut self, ty: i32, args: [u32; 3]) -> (u32, u32) {
            self.bus.write_long(Self::PKT + 8, ty as u32);
            for (i, a) in args.iter().enumerate() {
                self.bus.write_long(Self::PKT + 20 + 4 * i as u32, *a);
            }
            self.board.units[0].handle_packet(
                &mut self.bus,
                Self::BOARD_BASE,
                Self::PORT,
                Self::PKT,
                &mut self.guest_op,
            )
        }

        /// Lay a BSTR file name at NAME for the next packet to reference.
        fn set_name(&mut self, s: &[u8]) {
            self.bus.0[Self::NAME as usize] = s.len() as u8;
            self.bus.0[Self::NAME as usize + 1..Self::NAME as usize + 1 + s.len()]
                .copy_from_slice(s);
        }

        /// Write `bytes` into the shared buffer at BUF.
        fn set_buf(&mut self, bytes: &[u8]) {
            self.bus.0[Self::BUF as usize..Self::BUF as usize + bytes.len()].copy_from_slice(bytes);
        }
    }

    impl Drop for FsTester {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    /// The handler ROM stays where it is for as long as the board exists.
    /// The batch CPU path maps it into the core by address and keeps that
    /// address until its batch returns, and the batch can hold the very
    /// access that makes the board rebuild itself: the DiagPoint's doorbell,
    /// or a RESET. Both put the power-on contents back, in the same storage.
    #[test]
    fn the_handler_rom_keeps_its_storage_across_expansion_init_and_reset() {
        fn rom(board: &FilesysBoard) -> (*const u8, Vec<u8>) {
            let (off, rom) = board.plain_rom().expect("handler ROM");
            assert_eq!(off, ROM_OFFSET as u32);
            (rom.as_ptr(), rom.to_vec())
        }
        let mut board = FilesysBoard::new_with_clipboard(Vec::new(), true);
        let mut mem = Memory {
            chip_ram: vec![0u8; 0x1_0000],
            slow_ram: Vec::new(),
            mb_ram: Vec::new(),
            accel_ram: Vec::new(),
            rom: Vec::new(),
            overlay: false,
            zorro: crate::zorro::ZorroChain::default(),
            extended_rom: Vec::new(),
            extended_rom_base: 0,
            wcs: Vec::new(),
            wcs_write_protected: false,
        };
        let (at, power_on) = rom(&board);
        assert!(power_on == FILESYS_HANDLER);

        // The window latches guest writes, the ROM's bytes included; each
        // rebuild takes them back out.
        let scribble = |board: &mut FilesysBoard, mem: &mut Memory| {
            board.write(ROM_OFFSET as u32 + 0x10, 4, !0, &mut DeviceHost::new(mem));
            assert!(rom(board).1 != FILESYS_HANDLER);
        };
        let check = |board: &FilesysBoard, when: &str| {
            let (now_at, now) = rom(board);
            assert_eq!(now_at, at, "{when}: the storage moved");
            assert!(now == power_on, "{when}: not the power-on ROM");
        };
        scribble(&mut board, &mut mem);
        let base = 0x00E9_0000;
        board.write(DIAG_DOORBELL, 4, base, &mut DeviceHost::new(&mut mem));
        check(&board, "expansion init");

        scribble(&mut board, &mut mem);
        ZorroDevice::reset(&mut board);
        check(&board, "reset");
    }

    /// The whole MMIO surface, end to end through [`ZorroDevice`]: the
    /// DIAG_DOORBELL captures the board base, the PORT write introduces the
    /// handler, and the packet doorbell handles a startup packet placed in
    /// chip RAM -- results latched in the registers and written into the
    /// packet, dn_Task wired, and the volume node built inside the window.
    #[test]
    fn doorbell_rings_a_packet_through_the_device() {
        let root = std::env::temp_dir().join(format!("clfs-mmio-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let mut board = FilesysBoard::new(vec![MountSpec {
            path: root.clone(),
            volume: "Test".into(),
            boot_pri: -128,
            readonly: false,
        }]);
        let mut mem = Memory {
            chip_ram: vec![0u8; 0x1_0000],
            slow_ram: Vec::new(),
            mb_ram: Vec::new(),
            accel_ram: Vec::new(),
            rom: Vec::new(),
            overlay: false,
            zorro: crate::zorro::ZorroChain::default(),
            extended_rom: Vec::new(),
            extended_rom_base: 0,
            wcs: Vec::new(),
            wcs_write_protected: false,
        };
        let base = 0x00E9_0000u32;
        board.write(DIAG_DOORBELL, 4, base, &mut DeviceHost::new(&mut mem));
        assert_eq!(board.board_base, Some(base));

        // A DeviceNode at 0x1000 and its ACTION_STARTUP packet at 0x2000
        // (dp_Type = 0, dp_Arg3 = the node as a BPTR), both in chip RAM.
        let (dn, pkt, port) = (0x1000u32, 0x2000u32, 0x3000u32);
        mem.chip_ram[(pkt + 20 + 8) as usize..(pkt + 20 + 12) as usize]
            .copy_from_slice(&(dn >> 2).to_be_bytes());

        let unit0 = REGS_OFFSET;
        board.write(unit0 + REG_MSGPORT, 4, port, &mut DeviceHost::new(&mut mem));
        board.write(unit0 + REG_DOSPKT, 4, pkt, &mut DeviceHost::new(&mut mem));

        // Verdict latched: hand the volume node (inside the window) to
        // AddDosEntry; the packet succeeded; dn_Task points at the port.
        let mut host = DeviceHost::new(&mut mem);
        assert_eq!(board.read(unit0 + REG_RESULT, 4, &mut host), RES_ADDVOLUME);
        let vol = board.read(unit0 + REG_ARG, 4, &mut host);
        assert_eq!(vol, base + VOLUMES_OFFSET);
        assert_eq!(
            &mem.chip_ram[(pkt + 12) as usize..(pkt + 16) as usize],
            &DOSTRUE.to_be_bytes()
        );
        assert_eq!(
            &mem.chip_ram[(dn + DEVICENODE_TASK) as usize..(dn + DEVICENODE_TASK + 4) as usize],
            &port.to_be_bytes()
        );

        // The handler exits: PORT goes to 0 and the unit reads as down.
        board.write(unit0 + REG_MSGPORT, 4, 0, &mut DeviceHost::new(&mut mem));
        assert_eq!(board.units[0].port, None);

        std::fs::remove_dir_all(&root).unwrap();
    }

    /// With no battery clock the OS sets its system time from the boot
    /// volume's date, so a volume node stamped from the host clock started
    /// the guest clock at a different sub-second phase on every run and two
    /// identical headless runs drifted apart (the hdbench repeat in
    /// tests/hd_timing.rs). The date is fixed per unit instead: the AmigaDOS
    /// epoch, a tick apart so same-named mounts remain different disks.
    #[test]
    fn volume_node_date_is_fixed_per_unit_not_the_host_clock() {
        let mount = |volume: &str| MountSpec {
            path: "/nonexistent".into(),
            volume: volume.into(),
            boot_pri: -128,
            readonly: false,
        };
        let mut board = FilesysBoard::default();
        board.set_mounts(vec![mount("Same"), mount("Same")]);
        let mut bus = RamBus(vec![0u8; 0x2_0000]);
        let date_at = std::mem::offset_of!(VolumeNode, volume_date) as u32;
        let mut dates = Vec::new();
        for unit in 0..2 {
            // An all-zero packet is the V34-shaped startup packet: dp_Type 0,
            // no DeviceNode to patch.
            let mut guest_op = None;
            board.units[unit].handle_packet(
                &mut bus,
                FsTester::BOARD_BASE,
                FsTester::PORT,
                FsTester::PKT,
                &mut guest_op,
            );
            let Some(GuestOp::AddVolume(vol)) = guest_op else {
                panic!("unit {unit}: startup packet built no volume node");
            };
            dates.push([0, 4, 8].map(|off| bus.read_long(vol + date_at + off)));
        }
        assert_eq!(dates, [[0, 0, 0], [0, 0, 1]]);
    }

    // Every register write below goes through this: high word first, then
    // low, exactly like a 68000's move.l destination split. Shared by every
    // test in this module that drives the board through the MMIO path a
    // real 68000/68010 guest takes, so the split-word convention can't
    // silently drift between them.
    fn split_write(board: &mut FilesysBoard, off: u32, value: u32, mem: &mut Memory) {
        board.write(off, 2, value >> 16, &mut DeviceHost::new(mem));
        board.write(off + 2, 2, value & 0xFFFF, &mut DeviceHost::new(mem));
    }

    /// A 68000/68010 guest has a 16-bit-wide external data bus, so the CPU
    /// core splits every `move.l` destination write into two word bus
    /// cycles -- high word first, then low word (see
    /// `write_move_dest_68000` in the CPU core) -- rather than the single
    /// 32-bit access a 68020+'s 32-bit bus performs. The board's doorbells
    /// must still fire once the low word lands, using the value latched by
    /// both writes, not just whichever half arrived in a single call.
    /// Regression test for the boot hang this produced on A500/68000
    /// configs: every `[[filesys]]` mount stalls forever because
    /// DIAG_DOORBELL's `size == 4` guard never matches.
    #[test]
    fn doorbell_rings_a_packet_split_across_word_writes_like_a_68000() {
        let root = std::env::temp_dir().join(format!("clfs-mmio-68000-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let mut board = FilesysBoard::new(vec![MountSpec {
            path: root.clone(),
            volume: "Test".into(),
            boot_pri: -128,
            readonly: false,
        }]);
        let mut mem = Memory {
            chip_ram: vec![0u8; 0x1_0000],
            slow_ram: Vec::new(),
            mb_ram: Vec::new(),
            accel_ram: Vec::new(),
            rom: Vec::new(),
            overlay: false,
            zorro: crate::zorro::ZorroChain::default(),
            extended_rom: Vec::new(),
            extended_rom_base: 0,
            wcs: Vec::new(),
            wcs_write_protected: false,
        };
        // move.l a0,DIAG_DOORBELL(a0) on a 68000: high word to +0, low word
        // to +2.
        let base = 0x00E9_0000u32;
        board.write(DIAG_DOORBELL, 2, base >> 16, &mut DeviceHost::new(&mut mem));
        assert_eq!(board.board_base, None, "half a doorbell must not fire yet");
        board.write(
            DIAG_DOORBELL + 2,
            2,
            base & 0xFFFF,
            &mut DeviceHost::new(&mut mem),
        );
        assert_eq!(board.board_base, Some(base));

        let (dn, pkt, port) = (0x1000u32, 0x2000u32, 0x3000u32);
        mem.chip_ram[(pkt + 20 + 8) as usize..(pkt + 20 + 12) as usize]
            .copy_from_slice(&(dn >> 2).to_be_bytes());

        let unit0 = REGS_OFFSET;
        split_write(&mut board, unit0 + REG_MSGPORT, port, &mut mem);
        split_write(&mut board, unit0 + REG_DOSPKT, pkt, &mut mem);

        let mut host = DeviceHost::new(&mut mem);
        assert_eq!(board.read(unit0 + REG_RESULT, 4, &mut host), RES_ADDVOLUME);
        assert_eq!(
            &mem.chip_ram[(pkt + 12) as usize..(pkt + 16) as usize],
            &DOSTRUE.to_be_bytes()
        );
        assert_eq!(
            &mem.chip_ram[(dn + DEVICENODE_TASK) as usize..(dn + DEVICENODE_TASK + 4) as usize],
            &port.to_be_bytes()
        );

        std::fs::remove_dir_all(&root).unwrap();
    }

    /// `ACTION_WRITE`/`ACTION_READ` ride the exact same `REG_DOSPKT`
    /// doorbell as the mount's `ACTION_STARTUP` above, so the split-word fix
    /// must hold for every packet a 68000 guest posts, not just the first
    /// one. Drives a full open/write/close, then open/read/close round trip
    /// entirely through 68000-style split-word MMIO writes, and checks both
    /// the bytes that land on the host disk and the bytes read back.
    #[test]
    fn doorbell_write_and_read_round_trip_through_split_word_68000_packets() {
        let root = std::env::temp_dir().join(format!("clfs-mmio-68000-rw-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let mut board = FilesysBoard::new(vec![MountSpec {
            path: root.clone(),
            volume: "Test".into(),
            boot_pri: -128,
            readonly: false,
        }]);
        let mut mem = Memory {
            chip_ram: vec![0u8; 0x1_0000],
            slow_ram: Vec::new(),
            mb_ram: Vec::new(),
            accel_ram: Vec::new(),
            rom: Vec::new(),
            overlay: false,
            zorro: crate::zorro::ZorroChain::default(),
            extended_rom: Vec::new(),
            extended_rom_base: 0,
            wcs: Vec::new(),
            wcs_write_protected: false,
        };

        let base = 0x00E9_0000u32;
        split_write(&mut board, DIAG_DOORBELL, base, &mut mem);
        assert_eq!(board.board_base, Some(base));

        let (dn, pkt, port) = (0x1000u32, 0x2000u32, 0x3000u32);
        let unit0 = REGS_OFFSET;

        // Mount: ACTION_STARTUP (dp_Type 0) with the DeviceNode as Arg3.
        mem.chip_ram[(pkt + 20 + 8) as usize..(pkt + 20 + 12) as usize]
            .copy_from_slice(&(dn >> 2).to_be_bytes());
        split_write(&mut board, unit0 + REG_MSGPORT, port, &mut mem);
        split_write(&mut board, unit0 + REG_DOSPKT, pkt, &mut mem);
        assert_eq!(
            board.read(unit0 + REG_RESULT, 4, &mut DeviceHost::new(&mut mem)),
            RES_ADDVOLUME,
            "mount"
        );

        // Post one DosPacket (dp_Type + up to 3 args) and ring the doorbell
        // through a split word pair, like the real handler's move.l does.
        let post = |board: &mut FilesysBoard, mem: &mut Memory, ty: i32, args: [u32; 3]| {
            mem.chip_ram[(pkt + 8) as usize..(pkt + 12) as usize]
                .copy_from_slice(&(ty as u32).to_be_bytes());
            for (i, a) in args.iter().enumerate() {
                let at = (pkt + 20 + 4 * i as u32) as usize;
                mem.chip_ram[at..at + 4].copy_from_slice(&a.to_be_bytes());
            }
            split_write(board, unit0 + REG_DOSPKT, pkt, mem);
            let res1 = u32::from_be_bytes(
                mem.chip_ram[(pkt + 12) as usize..(pkt + 16) as usize]
                    .try_into()
                    .unwrap(),
            );
            let res2 = u32::from_be_bytes(
                mem.chip_ram[(pkt + 16) as usize..(pkt + 20) as usize]
                    .try_into()
                    .unwrap(),
            );
            (res1, res2)
        };

        // Open("round-trip.txt", MODE_NEWFILE), write through a split
        // doorbell, close.
        let (fh, name, wbuf) = (0x4000u32, 0x5000u32, 0x6000u32);
        let text = b"written via a split-word 68000 doorbell";
        let fname = b"round-trip.txt";
        mem.chip_ram[name as usize] = fname.len() as u8;
        mem.chip_ram[name as usize + 1..name as usize + 1 + fname.len()].copy_from_slice(fname);
        mem.chip_ram[wbuf as usize..wbuf as usize + text.len()].copy_from_slice(text);

        assert_eq!(
            post(
                &mut board,
                &mut mem,
                ACTION_FINDOUTPUT,
                [fh >> 2, 0, name >> 2]
            ),
            (DOSTRUE, 0),
            "open for write"
        );
        let cookie = u32::from_be_bytes(
            mem.chip_ram[(fh + FILEHANDLE_ARG1) as usize..(fh + FILEHANDLE_ARG1 + 4) as usize]
                .try_into()
                .unwrap(),
        );
        assert_eq!(
            post(
                &mut board,
                &mut mem,
                ACTION_WRITE,
                [cookie, wbuf, text.len() as u32]
            ),
            (text.len() as u32, 0),
            "write"
        );
        post(&mut board, &mut mem, ACTION_END, [cookie, 0, 0]);
        assert_eq!(std::fs::read(root.join("round-trip.txt")).unwrap(), text);

        // Open the same file for input and read it back through another
        // split doorbell, into a buffer the write never touched.
        let rbuf = 0x6100u32;
        assert_eq!(
            post(
                &mut board,
                &mut mem,
                ACTION_FINDINPUT,
                [fh >> 2, 0, name >> 2]
            ),
            (DOSTRUE, 0),
            "open for read"
        );
        let cookie = u32::from_be_bytes(
            mem.chip_ram[(fh + FILEHANDLE_ARG1) as usize..(fh + FILEHANDLE_ARG1 + 4) as usize]
                .try_into()
                .unwrap(),
        );
        assert_eq!(
            post(
                &mut board,
                &mut mem,
                ACTION_READ,
                [cookie, rbuf, text.len() as u32]
            ),
            (text.len() as u32, 0),
            "read"
        );
        assert_eq!(
            &mem.chip_ram[rbuf as usize..rbuf as usize + text.len()],
            text
        );
        post(&mut board, &mut mem, ACTION_END, [cookie, 0, 0]);

        std::fs::remove_dir_all(&root).unwrap();
    }

    /// The romtags cull walks ExecBase's ResModules list through the
    /// GuestBus, and on an A3000/A4000 exec builds that list in the best RAM
    /// it has: Ramsey motherboard fast RAM. The bus must reach the
    /// motherboard and CPU-slot banks like any other CPU-visible RAM;
    /// without them every read returns 0, the walk stops at the first slot,
    /// and the boot logs "0 ROM scsi.device resident(s) culled".
    #[test]
    fn guest_bus_reaches_motherboard_and_cpu_slot_ram() {
        let mut mem = Memory {
            chip_ram: vec![0u8; 0x1000],
            slow_ram: Vec::new(),
            mb_ram: Vec::new(),
            accel_ram: Vec::new(),
            rom: vec![0u8; crate::memory::ROM_SIZE],
            overlay: false,
            zorro: crate::zorro::ZorroChain::default(),
            extended_rom: Vec::new(),
            extended_rom_base: 0,
            wcs: Vec::new(),
            wcs_write_protected: false,
        };
        mem.fit_mb_ram(1024 * 1024);
        mem.fit_accel_ram(1024 * 1024);

        // A scsi.device resident tag in Kickstart ROM (struct Resident:
        // rtc_MatchWord, rt_MatchTag, rt_Type = NT_DEVICE, rt_Name).
        let tag = 0x00F8_590Cu32;
        let name = tag + 32;
        let at = (tag - crate::memory::ROM_BASE as u32) as usize;
        mem.rom[at..at + 2].copy_from_slice(&0x4AFCu16.to_be_bytes());
        mem.rom[at + 2..at + 6].copy_from_slice(&tag.to_be_bytes());
        mem.rom[at + 12] = 3;
        mem.rom[at + 14..at + 18].copy_from_slice(&name.to_be_bytes());
        mem.rom[at + 32..at + 44].copy_from_slice(b"scsi.device\0");

        // ExecBase in chip RAM, its ResModules list in motherboard RAM.
        let exec_base = 0x400u32;
        let list = mem.mb_ram_base() as u32 + 0x10;
        mem.chip_ram[4..8].copy_from_slice(&exec_base.to_be_bytes());
        let rm = (exec_base + 300) as usize; // ExecBase.ResModules
        mem.chip_ram[rm..rm + 4].copy_from_slice(&list.to_be_bytes());
        mem.mb_ram[0x10..0x14].copy_from_slice(&tag.to_be_bytes());
        mem.mb_ram[0x14..0x18].copy_from_slice(&0u32.to_be_bytes());

        let mut bus = GuestBus::new(0x00E9_0000, Vec::new(), &mut mem);
        assert_eq!(crate::romtags::cull_rom_device(&mut bus, "scsi.device"), 1);
        drop(bus);
        // The slot in motherboard RAM was rewritten into a jump entry
        // (bit 31 | next slot), unlinking the tag.
        assert_eq!(
            &mem.mb_ram[0x10..0x14],
            &(0x8000_0000u32 | (list + 4)).to_be_bytes()
        );

        // CPU-slot accelerator RAM is reachable the same way.
        let accel = crate::memory::ACCEL_RAM_BASE as u32;
        let mut bus = GuestBus::new(0x00E9_0000, Vec::new(), &mut mem);
        bus.write_long(accel + 8, 0xDEAD_BEEF);
        assert_eq!(bus.read_long(accel + 8), 0xDEAD_BEEF);
        drop(bus);
        assert_eq!(&mem.accel_ram[8..12], &0xDEAD_BEEFu32.to_be_bytes());
    }

    #[test]
    fn board_image_lays_out_rom_mounts_and_diagarea() {
        let img = board_image(&test_mounts(), false);
        assert_eq!(img.len(), 0x1_0000);
        // Fake seglist header: next pointer zero, ROM code at ROM_OFFSET.
        assert_eq!(&img[4..8], &[0, 0, 0, 0]);
        assert_eq!(
            &img[ROM_OFFSET..ROM_OFFSET + FILESYS_HANDLER.len()],
            FILESYS_HANDLER
        );
        // The handler ROM's entry table: process entry (bra.w) at +0, the
        // rt_Init trampoline (bra.w resident_init) at +4, then the
        // expansion-init entry at +8 starting with the DIAG_DOORBELL ring:
        // move.l a0,DIAG_DOORBELL(a0) (see guest/services/entry.s).
        assert_eq!(img[ROM_OFFSET], 0x60);
        assert_eq!(img[ROM_OFFSET + 1], 0x00);
        assert_eq!(img[ROM_OFFSET + 4], 0x60);
        assert_eq!(img[ROM_OFFSET + 5], 0x00);
        assert_eq!(
            &img[ROM_OFFSET + 8..ROM_OFFSET + 12],
            &[0x21, 0x48, (DIAG_DOORBELL >> 8) as u8, DIAG_DOORBELL as u8]
        );

        // Mount table.
        let m = MOUNTS_OFFSET;
        assert_eq!(u16::from_be_bytes([img[m], img[m + 1]]), 1);
        assert_eq!(&img[m + 2..m + 9], b"HOSTFS0");

        // DiagArea header, embedded in the ROM at DIAG_OFFSET (see
        // `_diag_area` in guest/services/entry.s).
        let d = DIAG_OFFSET as usize;
        assert_eq!(img[d], 0x90); // DAC_WORDWIDE | DAC_CONFIGTIME
        let da_size = u16::from_be_bytes([img[d + 2], img[d + 3]]) as usize;
        let da_diag = u16::from_be_bytes([img[d + 4], img[d + 5]]) as usize;
        let da_boot = u16::from_be_bytes([img[d + 6], img[d + 7]]) as usize;
        let da_name = u16::from_be_bytes([img[d + 8], img[d + 9]]) as usize;
        // DAC_CONFIGTIME requires a non-zero da_BootPoint (Kickstart 3.x
        // rejects the whole DiagArea otherwise), and everything referenced
        // must lie inside the copied da_Size bytes.
        assert!(da_diag != 0 && da_diag < da_size);
        assert!(da_boot != 0 && da_boot < da_size);
        assert!(da_name != 0 && da_name < da_size);
        assert!(d + da_size <= ROM_OFFSET + FILESYS_HANDLER.len());
        // The DiagPoint stub reaches the ROM's expansion-init entry through
        // the board base: jsr 16(a0) (16 = ROM_OFFSET + 8, past the process
        // entry and the rt_Init trampoline), then rts.
        assert_eq!(
            &img[d + da_diag..d + da_diag + 6],
            &[0x4E, 0xA8, 0x00, 0x10, 0x4E, 0x75]
        );
        assert_eq!((ROM_OFFSET + 8) as u16, 0x0010);
        assert_eq!(&img[d + da_name..d + da_name + 11], b"Copperline\0");
        // The register banks must not collide with their neighbours: the
        // DosEnvec array below, the DIAG_DOORBELL and lock pool above.
        const {
            assert!(FSSM_ENVEC_OFFSET + MOUNT_MAX_COUNT as u32 * ENVEC_SLOT_SIZE <= REGS_OFFSET);
            assert!(REGS_OFFSET + MOUNT_MAX_COUNT as u32 * REG_BANK_SIZE <= DIAG_DOORBELL);
            assert!(DIAG_DOORBELL + 4 <= POOL_OFFSET);
        }
        assert_eq!(ENVEC_SLOT_SIZE as usize, std::mem::size_of::<DosEnvec>());
    }

    #[test]
    fn resolve_strips_the_prefix_and_keeps_the_lock_base() {
        let root = std::env::temp_dir().join(format!("clfs-resolve-{}", std::process::id()));
        std::fs::create_dir_all(root.join("Libs")).unwrap();
        std::fs::write(root.join("Libs/68040.library"), b"x").unwrap();

        let mut hle = FilesysBoard::default();
        hle.set_mounts(vec![MountSpec {
            path: root.clone(),
            volume: "Test".into(),
            boot_pri: -128,
            readonly: false,
        }]);
        // A lock on Libs, as DOS supplies with opens through the LIBS:
        // assign. The name still carries the user's "LIBS:" prefix; it
        // must be stripped without resetting to the root.
        hle.units[0]
            .locks
            .insert(0x1000, LockRec { rel: "Libs".into() });
        let unit = &hle.units[0];
        let rec = unit.resolve(0x1000 >> 2, b"LIBS:68040.library").unwrap();
        assert_eq!(rec.rel, PathBuf::from("Libs/68040.library"));
        // A volume prefix with no lock starts at the root as before.
        let rec = unit.resolve(0, b"Test:Libs/68040.library").unwrap();
        assert_eq!(rec.rel, PathBuf::from("Libs/68040.library"));

        // Host dot-dirs must not act as path components: ".." would
        // escape the mount root ("." and ".." are legal-ish AmigaDOS
        // names with no special meaning; "/" is the parent).
        assert!(unit.resolve(0, b"..").is_none());
        assert!(unit.resolve(0, b"Libs/../../etc").is_none());
        assert!(unit.resolve(0, b"Libs/.").is_none());

        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Creating a file resolves its parent like any other lookup, but takes the
    /// leaf literally so it lands under the spelling the guest asked for. What
    /// it must never do is let that leaf become a path: the guest picks the
    /// name, and "..", a separator, or a `.uaem` suffix would write outside the
    /// mount or shadow another file's attributes.
    #[test]
    fn a_created_name_stays_inside_the_mount() {
        let root = std::env::temp_dir().join(format!("clfs-create-{}", std::process::id()));
        std::fs::create_dir_all(root.join("Sub")).unwrap();

        let mut hle = FilesysBoard::default();
        hle.set_mounts(vec![MountSpec {
            path: root.clone(),
            volume: "Test".into(),
            boot_pri: -128,
            readonly: false,
        }]);
        let unit = &hle.units[0];

        // A missing leaf under an existing directory is the whole point.
        let rec = unit.resolve_for_create(0, b"Sub/brand-new.txt").unwrap();
        assert_eq!(rec.rel, PathBuf::from("Sub/brand-new.txt"));
        // The parent still has to exist, and is still matched case-insensitively.
        // The resolved parent keeps whatever spelling the host reports, which
        // differs between case-sensitive and case-insensitive filesystems, so
        // only the case-folded path is portable to assert.
        let rec = unit.resolve_for_create(0, b"SUB/other.txt").unwrap();
        assert!(rec.rel.file_name().unwrap() == "other.txt");
        // Fold the host separator too: the joined rel path uses `\` on
        // Windows.
        let rel = rec.rel.to_string_lossy().replace('\\', "/");
        assert!(rel.eq_ignore_ascii_case("Sub/other.txt"), "{rel}");
        assert!(unit.resolve_for_create(0, b"Nope/file.txt").is_none());

        // None of these may resolve: each would escape the mount or collide
        // with our own sidecars.
        for escape in [
            &b".."[..],
            b"Sub/..",
            b"../outside.txt",
            b"Sub/../../outside.txt",
            b".",
            b"ReadMe.txt.uaem",
            // A second ':' is not a volume prefix, so it stays in the leaf. A
            // Windows host would read that leaf as a path on another drive or
            // as an alternate data stream.
            b"Test:D:outside.txt",
            b"Sub/D:outside.txt",
            b"Test:Sub/D:outside.txt",
            b"Test:ReadMe.txt:stream",
        ] {
            assert!(
                unit.resolve_for_create(0, escape).is_none(),
                "resolved {:?}",
                String::from_utf8_lossy(escape)
            );
        }

        // The first ':' is still only the volume or assign prefix.
        let rec = unit.resolve_for_create(0, b"Test:Sub/new.txt").unwrap();
        assert!(rec.rel.file_name().unwrap() == "new.txt");

        std::fs::remove_dir_all(&root).unwrap();
    }

    /// The three packets that create a host name -- open for output, create
    /// directory, and rename -- all refuse a leaf containing ':'. On a
    /// Windows host "D:tmp" joined to the mount path replaces it, so the
    /// object would land on another drive, and ParentDir() on the returned
    /// lock would then hand the guest that drive's root.
    #[test]
    fn create_packets_refuse_a_drive_relative_leaf() {
        let mut fs = FsTester::mounted("drive-leaf");
        std::fs::write(fs.root.join("source.txt"), b"data").unwrap();
        let listing = |root: &Path| {
            let mut names: Vec<_> = std::fs::read_dir(root)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        };

        fs.set_name(b"Test:D:tmp");
        let (res1, _) = fs.send(ACTION_CREATE_DIR, [0, FsTester::NAME >> 2, 0]);
        assert_eq!(res1, DOSFALSE, "CreateDir");

        fs.set_name(b"Test:C:copperline.toml");
        let (res1, _) = fs.send(
            ACTION_FINDOUTPUT,
            [FsTester::FH >> 2, 0, FsTester::NAME >> 2],
        );
        assert_eq!(res1, DOSFALSE, "Open(MODE_NEWFILE)");

        // Rename takes a fourth argument: the target name, laid at BUF.
        fs.set_name(b"source.txt");
        let target = b"Test:D:moved.txt";
        let mut bstr = vec![target.len() as u8];
        bstr.extend_from_slice(target);
        fs.set_buf(&bstr);
        fs.bus
            .write_long(FsTester::PKT + 20 + 4 * 3, FsTester::BUF >> 2);
        let (res1, _) = fs.send(ACTION_RENAME_OBJECT, [0, FsTester::NAME >> 2, 0]);
        assert_eq!(res1, DOSFALSE, "Rename");

        // Nothing was created under any spelling, and the source is intact.
        assert_eq!(listing(&fs.root), ["source.txt"]);
        assert_eq!(std::fs::read(fs.root.join("source.txt")).unwrap(), b"data");
    }

    /// A directory of the implicitly loaded name is no configuration, but
    /// the next run started there finds the name and fails to load it.
    #[test]
    fn the_implicitly_loaded_config_name_cannot_be_made_as_a_directory() {
        let mut fs = FsTester::mounted("implicit-config-dir");
        fs.set_name(b"Copperline.TOML");
        assert_eq!(
            fs.send(ACTION_CREATE_DIR, [0, FsTester::NAME >> 2, 0]),
            (DOSFALSE, ERROR_WRITE_PROTECTED)
        );
        assert_eq!(std::fs::read_dir(&fs.root).unwrap().count(), 0);
        fs.set_name(b"other.toml");
        assert_ne!(
            fs.send(ACTION_CREATE_DIR, [0, FsTester::NAME >> 2, 0]).0,
            DOSFALSE
        );
    }

    /// A later run loads `copperline.toml` from its working directory without
    /// being asked, so a guest that could write one into a mount would pick
    /// the next machine's host access. It may read the file, nothing else.
    #[test]
    fn the_implicitly_loaded_config_name_is_read_only_to_the_guest() {
        let mut fs = FsTester::mounted("implicit-config");
        let config = fs.root.join("Copperline.toml");
        std::fs::write(&config, b"# mine\n").unwrap();
        std::fs::write(fs.root.join("payload.txt"), b"[[filesys]]").unwrap();
        std::fs::create_dir(fs.root.join("Sub")).unwrap();
        fs.set_buf(b"evil");

        // Open(MODE_NEWFILE) and Open(MODE_READWRITE) on the existing file,
        // under a different case than the host's.
        for action in [ACTION_FINDOUTPUT, ACTION_FINDUPDATE] {
            fs.set_name(b"copperline.toml");
            assert_eq!(
                fs.send(action, [FsTester::FH >> 2, 0, FsTester::NAME >> 2]),
                (DOSFALSE, ERROR_WRITE_PROTECTED),
                "open for writing"
            );
        }
        // Creating one where none exists, in a subdirectory.
        fs.set_name(b"Sub/COPPERLINE.TOML");
        assert_eq!(
            fs.send(
                ACTION_FINDOUTPUT,
                [FsTester::FH >> 2, 0, FsTester::NAME >> 2]
            ),
            (DOSFALSE, ERROR_WRITE_PROTECTED),
            "create"
        );
        assert!(!fs.root.join("Sub/COPPERLINE.TOML").exists());

        // Open(MODE_OLDFILE) succeeds and reads, but its handle cannot write
        // or resize the file.
        fs.set_name(b"copperline.toml");
        assert_eq!(
            fs.send(
                ACTION_FINDINPUT,
                [FsTester::FH >> 2, 0, FsTester::NAME >> 2]
            ),
            (DOSTRUE, 0),
            "open for reading"
        );
        let cookie = fs.bus.read_long(FsTester::FH + FILEHANDLE_ARG1);
        assert_eq!(
            fs.send(ACTION_WRITE, [cookie, FsTester::BUF, 4]),
            (DOSTRUE, ERROR_WRITE_PROTECTED),
            "write through a read handle"
        );
        assert_eq!(
            fs.send(ACTION_SET_FILE_SIZE, [cookie, 0, OFFSET_BEGINNING as u32]),
            (DOSTRUE, ERROR_WRITE_PROTECTED),
            "truncate through a read handle"
        );
        assert_eq!(fs.send(ACTION_READ, [cookie, FsTester::BUF, 6]).0, 6);
        fs.send(ACTION_END, [cookie, 0, 0]);

        // Renaming another file onto the name.
        fs.set_name(b"payload.txt");
        let target = b"Sub/copperline.toml";
        let mut bstr = vec![target.len() as u8];
        bstr.extend_from_slice(target);
        fs.set_buf(&bstr);
        fs.bus
            .write_long(FsTester::PKT + 20 + 4 * 3, FsTester::BUF >> 2);
        assert_eq!(
            fs.send(ACTION_RENAME_OBJECT, [0, FsTester::NAME >> 2, 0]),
            (DOSFALSE, ERROR_WRITE_PROTECTED),
            "rename onto the name"
        );

        assert_eq!(std::fs::read(&config).unwrap(), b"# mine\n");
        assert!(fs.root.join("payload.txt").exists());
        assert_eq!(std::fs::read_dir(fs.root.join("Sub")).unwrap().count(), 0);

        // An ordinary TOML file is not affected.
        fs.set_name(b"other.toml");
        assert_eq!(
            fs.send(
                ACTION_FINDOUTPUT,
                [FsTester::FH >> 2, 0, FsTester::NAME >> 2]
            )
            .0,
            DOSTRUE
        );
    }

    /// Host descriptors are shared with the rest of the emulator, so one
    /// mount's open files are capped; closing one makes room again.
    #[test]
    fn open_files_per_mount_are_capped() {
        let mut fs = FsTester::mounted("handle-cap");
        std::fs::write(fs.root.join("file"), b"x").unwrap();
        fs.set_name(b"file");
        let open = |fs: &mut FsTester, action| {
            fs.send(action, [FsTester::FH >> 2, 0, FsTester::NAME >> 2])
        };
        let mut cookies = Vec::new();
        for _ in 0..MAX_OPEN_FILES {
            assert_eq!(open(&mut fs, ACTION_FINDINPUT), (DOSTRUE, 0));
            cookies.push(fs.bus.read_long(FsTester::FH + FILEHANDLE_ARG1));
        }
        for action in [ACTION_FINDINPUT, ACTION_FINDUPDATE, ACTION_FINDOUTPUT] {
            assert_eq!(open(&mut fs, action), (DOSFALSE, ERROR_NO_FREE_STORE));
        }
        // The refused MODE_NEWFILE did not truncate the file.
        assert_eq!(std::fs::read(fs.root.join("file")).unwrap(), b"x");
        fs.send(ACTION_END, [cookies.pop().unwrap(), 0, 0]);
        assert_eq!(open(&mut fs, ACTION_FINDINPUT), (DOSTRUE, 0));
    }

    /// A scan abandoned without ExAllEnd() is never finished; the oldest
    /// are forgotten instead of accumulating directory snapshots.
    #[test]
    fn abandoned_exall_scans_are_bounded() {
        let mut fs = FsTester::mounted("exall-cap");
        let unit = &mut fs.board.units[0];
        let total = MAX_EXALL_SCANS as u32 + 5;
        for id in 1..=total {
            unit.keep_exall_scan(
                id,
                ExAllScan {
                    rel: PathBuf::new(),
                    names: Vec::new(),
                    next: 0,
                },
            );
        }
        assert_eq!(unit.exalls.len(), MAX_EXALL_SCANS);
        assert!(!unit.exalls.contains_key(&5));
        assert!(unit.exalls.contains_key(&6));
        assert!(unit.exalls.contains_key(&total));
    }

    /// Read() and Write() take a LONG length; a negative one fails instead
    /// of being read as a transfer of up to 4 GiB.
    #[test]
    fn a_negative_transfer_length_is_an_error() {
        let mut fs = FsTester::mounted("negative-length");
        std::fs::write(fs.root.join("file"), b"data").unwrap();
        fs.set_name(b"file");
        assert_eq!(
            fs.send(
                ACTION_FINDINPUT,
                [FsTester::FH >> 2, 0, FsTester::NAME >> 2]
            ),
            (DOSTRUE, 0)
        );
        let cookie = fs.bus.read_long(FsTester::FH + FILEHANDLE_ARG1);
        for action in [ACTION_READ, ACTION_WRITE] {
            assert_eq!(
                fs.send(action, [cookie, FsTester::BUF, 0xFFFF_FFFF]),
                (DOSTRUE, ERROR_BAD_NUMBER)
            );
            assert_eq!(
                fs.send(action, [cookie, FsTester::BUF, 0x8000_0000]),
                (DOSTRUE, ERROR_BAD_NUMBER)
            );
        }
        fs.send(ACTION_END, [cookie, 0, 0]);
        assert_eq!(std::fs::read(fs.root.join("file")).unwrap(), b"data");
    }

    /// The volume root is the host directory the mount was given, not an
    /// entry in it: Delete("Volume:") fails even when the directory is empty.
    #[test]
    fn the_mount_root_cannot_be_deleted() {
        let mut fs = FsTester::mounted("delete-root");
        for name in [&b""[..], b"Test:"] {
            fs.set_name(name);
            assert_eq!(
                fs.send(ACTION_DELETE_OBJECT, [0, FsTester::NAME >> 2, 0]),
                (DOSFALSE, ERROR_OBJECT_IN_USE)
            );
        }
        assert!(fs.root.is_dir());
    }

    #[test]
    fn a_creatable_name_is_one_ordinary_host_component() {
        for name in ["ReadMe.txt", "Shell-Startup", ".info", "a b", "caf\u{e9}"] {
            assert!(is_creatable_name(name), "{name:?}");
        }
        for name in ["D:tmp", "C:", "file:stream", ":", "a/b", "a\\b", "..", "."] {
            assert!(!is_creatable_name(name), "{name:?}");
        }
        assert!(is_single_host_component("plain"));
        for name in ["", ".", "..", "a/b", "/abs"] {
            assert!(!is_single_host_component(name), "{name:?}");
        }
    }

    /// The names Win32 resolves to something other than the file asked for.
    /// The predicate is host-independent; `is_creatable_name` applies it on a
    /// Windows host only, where it keeps a guest away from the DOS devices
    /// and from another file's `.uaem` sidecar.
    #[test]
    fn windows_alias_names_are_recognised() {
        for name in [
            "NUL",
            "nul",
            "CON",
            "PRN",
            "AUX",
            "aux.txt",
            "NUL.tar.gz",
            "NUL .txt",
            "COM1",
            "com9.log",
            "LPT0",
            "COM\u{b9}",
            "LPT\u{b3}",
            "CONIN$",
            "conout$",
            "trailing.",
            "trailing ",
            "ReadMe.txt.uaem.",
        ] {
            assert!(is_windows_alias_name(name), "{name:?}");
        }
        for name in [
            "NULL",
            "CONSOLE",
            "COM",
            "COM10",
            "COMA",
            "LPT",
            "auxiliary.txt",
            "my.nul",
            "ReadMe.txt",
            ".info",
            " leading",
        ] {
            assert!(!is_windows_alias_name(name), "{name:?}");
        }
        // Every host refuses what its own parser would misread; only Windows
        // refuses the aliases, since other hosts store those names as written.
        assert_eq!(is_creatable_name("NUL"), !cfg!(windows));
        assert_eq!(is_creatable_name("trailing."), !cfg!(windows));
    }

    /// A handle on an existing file is writable, whichever way it was opened.
    /// This is Workbench's Snapshot: icon.library takes a shared lock on the
    /// .info, OpenFromLock()s it, reads the header, and writes it back through
    /// the same handle. Opening the host file read-only failed that write.
    #[test]
    fn handles_on_existing_files_are_writable() {
        let mut fs = FsTester::mounted("rw");
        fs.set_buf(b"new");

        // OpenFromLock() on a shared lock, then Open(MODE_OLDFILE), which is
        // read/write on the Amiga as well.
        for (file, from_lock) in [("a.info", true), ("b.info", false)] {
            std::fs::write(fs.root.join(file), b"old").unwrap();
            fs.set_name(file.as_bytes());
            let open = if from_lock {
                let (lock, _) =
                    fs.send(ACTION_LOCATE_OBJECT, [0, FsTester::NAME >> 2, ACCESS_READ]);
                fs.send(ACTION_FH_FROM_LOCK, [FsTester::FH >> 2, lock, 0])
            } else {
                fs.send(
                    ACTION_FINDINPUT,
                    [FsTester::FH >> 2, 0, FsTester::NAME >> 2],
                )
            };
            assert_eq!(open, (DOSTRUE, 0), "open {file}");
            let cookie = fs.bus.read_long(FsTester::FH + FILEHANDLE_ARG1);
            assert_eq!(
                fs.send(ACTION_WRITE, [cookie, FsTester::BUF, 3]),
                (3, 0),
                "write {file}"
            );
            fs.send(ACTION_END, [cookie, 0, 0]);
            assert_eq!(std::fs::read(fs.root.join(file)).unwrap(), b"new");
        }
    }

    /// Seek offsets are signed LONGs: a backward relative seek (negative
    /// Arg2) must move the position, not zero-extend into a huge forward
    /// seek. This is iffparse's PopChunk pattern -- stream chunks with
    /// placeholder lengths, then Seek(-n, OFFSET_CURRENT/OFFSET_END) back
    /// and patch them -- which P96Prefs saves rely on.
    #[test]
    fn seek_accepts_negative_offsets() {
        let mut fs = FsTester::mounted("seek");

        // Open("iff.bin", MODE_NEWFILE).
        fs.set_name(b"iff.bin");
        assert_eq!(
            fs.send(
                ACTION_FINDOUTPUT,
                [FsTester::FH >> 2, 0, FsTester::NAME >> 2]
            ),
            (DOSTRUE, 0)
        );
        let cookie = fs.bus.read_long(FsTester::FH + FILEHANDLE_ARG1);

        // Stream 24 bytes with two 0xFFFFFFFF length placeholders.
        fs.set_buf(b"FORM\xff\xff\xff\xffP96SANNO\xff\xff\xff\xffp96p");
        assert_eq!(fs.send(ACTION_WRITE, [cookie, FsTester::BUF, 24]).0, 24);

        // Patch the ANNO length: back 8 from the current position (24 -> 16).
        assert_eq!(
            fs.send(ACTION_SEEK, [cookie, (-8i32) as u32, OFFSET_CURRENT as u32]),
            (24, 0),
            "backward OFFSET_CURRENT seek failed"
        );
        fs.set_buf(&4u32.to_be_bytes());
        fs.send(ACTION_WRITE, [cookie, FsTester::BUF, 4]);

        // Patch the FORM length: 20 back from the end (24 -> 4).
        assert_eq!(
            fs.send(ACTION_SEEK, [cookie, (-20i32) as u32, OFFSET_END as u32]),
            (20, 0),
            "backward OFFSET_END seek failed"
        );
        fs.set_buf(&16u32.to_be_bytes());
        fs.send(ACTION_WRITE, [cookie, FsTester::BUF, 4]);

        fs.send(ACTION_END, [cookie, 0, 0]);
        let on_disk = std::fs::read(fs.root.join("iff.bin")).unwrap();
        assert_eq!(on_disk, b"FORM\x00\x00\x00\x10P96SANNO\x00\x00\x00\x04p96p");
    }

    /// Latin-1 <-> UTF-8 mapping matches amiberry: a guest name with high bytes
    /// finds its UTF-8 host file, the host name maps back to those same bytes,
    /// and a host name outside Latin-1 is hidden from directory listings.
    #[test]
    fn utf8_host_names_map_to_latin1() {
        // "francais" with a c-cedilla (U+00E7): Latin-1 byte 0xE7, UTF-8 0xC3 0xA7.
        assert_eq!(latin1_to_utf8(b"fran\xe7ais"), "fran\u{e7}ais");
        assert_eq!(
            utf8_to_latin1(std::ffi::OsStr::new("fran\u{e7}ais")),
            Some(b"fran\xe7ais".to_vec())
        );
        // Above Latin-1 (U+2603 SNOWMAN): no mapping.
        assert_eq!(utf8_to_latin1(std::ffi::OsStr::new("sn\u{2603}w")), None);

        let root = std::env::temp_dir().join(format!("clfs-latin1-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("fran\u{e7}ais"), b"x").unwrap();
        std::fs::write(root.join("sn\u{2603}w"), b"x").unwrap();

        let mut hle = FilesysBoard::default();
        hle.set_mounts(vec![MountSpec {
            path: root.clone(),
            volume: "Test".into(),
            boot_pri: -128,
            readonly: false,
        }]);
        let unit = &hle.units[0];

        // The guest names it in Latin-1 and reaches the UTF-8 host file.
        let rec = unit.resolve(0, b"fran\xe7ais").unwrap();
        assert_eq!(rec.rel, PathBuf::from("fran\u{e7}ais"));
        // The listing shows the mappable name and hides the snowman.
        let listing = unit.dir_listing(&LockRec {
            rel: PathBuf::new(),
        });
        assert!(listing.iter().any(|n| n == "fran\u{e7}ais"));
        assert!(listing.iter().all(|n| n != "sn\u{2603}w"));

        std::fs::remove_dir_all(&root).unwrap();
    }

    /// EXAMINE_NEXT must visit every entry exactly once even when the caller
    /// deletes each one as it is examined (what `Delete ALL` does). Walking a
    /// re-read listing by index skips whatever slides into the vacated slot;
    /// walking by last-name-returned does not.
    #[test]
    fn examine_next_survives_deletion_mid_walk() {
        let mut remaining: Vec<std::ffi::OsString> = ["a", "b", "c", "d", "e", "f"]
            .iter()
            .map(Into::into)
            .collect();
        let mut visited = Vec::new();
        let mut last: Option<std::ffi::OsString> = None;
        // Re-read the (shrinking) listing each step, exactly as the handler does.
        while let Some(name) = examine_after(&remaining, last.as_deref()).cloned() {
            visited.push(name.to_string_lossy().into_owned());
            last = Some(name.clone());
            // The caller deletes the entry it just examined.
            remaining.retain(|n| *n != name);
        }
        assert_eq!(visited, ["a", "b", "c", "d", "e", "f"]);
        assert!(remaining.is_empty());
    }

    /// A `readonly` mount answers every mutating packet like a write-protected
    /// disk, and says so in the volume's InfoData.
    #[test]
    fn a_readonly_mount_refuses_every_write() {
        let mut hle = FilesysBoard::default();
        hle.set_mounts(vec![
            MountSpec {
                path: "/nonexistent".into(),
                volume: "Locked".into(),
                boot_pri: -128,
                readonly: true,
            },
            MountSpec {
                path: "/nonexistent".into(),
                volume: "Open".into(),
                boot_pri: -128,
                readonly: false,
            },
        ]);
        assert_eq!(
            hle.units[0].write_refusal(),
            Some(ERROR_DISK_WRITE_PROTECTED)
        );
        assert_eq!(hle.units[1].write_refusal(), None);
    }

    /// Info() and the volume node give a validated DOS\x disk: the Video
    /// Toaster's file browser (its load and save requester) lists only
    /// volumes whose Info() type is one it knows, and C:Info calls anything
    /// else an unreadable disk.
    #[test]
    fn a_host_volume_is_a_validated_dos_disk() {
        let mut fs = FsTester::mounted("dostype");
        let Some(GuestOp::AddVolume(vol)) = fs.guest_op else {
            panic!("the startup packet hands over a volume node");
        };
        let long = |bus: &RamBus, at: u32| {
            u32::from_be_bytes(bus.0[at as usize..at as usize + 4].try_into().unwrap())
        };
        // dol_DiskType.
        assert_eq!(long(&fs.bus, vol + 32) & 0xFFFF_FF00, 0x444F_5300);
        const ID: u32 = 0x8000;
        for (ty, args) in [
            (ACTION_DISK_INFO, [ID >> 2, 0, 0]),
            (ACTION_INFO, [0, ID >> 2, 0]),
        ] {
            fs.bus.0[ID as usize..ID as usize + 36].fill(0);
            assert_eq!(fs.send(ty, args).0, DOSTRUE);
            // id_DiskState, id_DiskType.
            assert_eq!(long(&fs.bus, ID + 8), ID_VALIDATED);
            assert_eq!(long(&fs.bus, ID + 24), ID_HOSTFS_DISK);
            // The Toaster's VolType(): DOS\0-DOS\5 are disks it shows.
            assert!((0x444F_5300..=0x444F_5305).contains(&long(&fs.bus, ID + 24)));
        }
    }

    /// SetProtection with only `w` denied lands in the host read-only flag,
    /// not a sidecar -- so cloning a read-only file stays sidecar-free (the
    /// spurious .uaem regression from a WB Copy CLONE). Bits the host cannot
    /// hold still get the sidecar with the mode kept in sync, and returning
    /// to default clears both.
    #[test]
    fn w_only_protection_lands_in_the_host_mode() {
        let root = std::env::temp_dir().join(format!("clfs-prot-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("locked");
        std::fs::write(&file, b"x").unwrap();
        // What Examine reports: the sidecar, or the fill_fib host fallback.
        let examine_prot = |file: &Path| read_attributes(file).protection;

        set_protection(&file, FIBF_WRITE).unwrap();
        assert!(!uaem_path(&file).exists());
        assert!(std::fs::metadata(&file).unwrap().permissions().readonly());
        assert_eq!(examine_prot(&file), FIBF_WRITE);

        // FIBF_SCRIPT has no host representation: sidecar appears with the
        // full mask, and the mode still mirrors the denied w.
        set_protection(&file, 0x40 | FIBF_WRITE).unwrap();
        assert!(uaem_path(&file).exists());
        assert!(std::fs::metadata(&file).unwrap().permissions().readonly());
        assert_eq!(examine_prot(&file), 0x40 | FIBF_WRITE);

        set_protection(&file, 0).unwrap();
        assert!(!uaem_path(&file).exists());
        assert!(!std::fs::metadata(&file).unwrap().permissions().readonly());
        assert_eq!(examine_prot(&file), 0);

        std::fs::remove_dir_all(&root).unwrap();
    }

    /// SetComment on a host-read-only file with no sidecar keeps the file
    /// read-only: the implicit denied `w` is carried into the sidecar's mask
    /// instead of being reset to 0 by the read-modify-write.
    #[test]
    fn a_comment_keeps_the_implicit_denied_w() {
        let root = std::env::temp_dir().join(format!("clfs-cmt-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("guarded");
        std::fs::write(&file, b"x").unwrap();
        let mut perms = std::fs::metadata(&file).unwrap().permissions();
        perms.set_readonly(true); // as a host tool would
        std::fs::set_permissions(&file, perms).unwrap();

        // What ACTION_SET_COMMENT does.
        let mut info = read_attributes(&file);
        assert_eq!(info.protection, FIBF_WRITE);
        info.comment = b"do not touch".to_vec();
        write_uaem(&file, &info).unwrap();

        assert!(std::fs::metadata(&file).unwrap().permissions().readonly());
        let back = read_uaem(&file).unwrap();
        assert_eq!(back.protection, FIBF_WRITE);
        assert_eq!(back.comment, b"do not touch");

        // Clearing the comment removes the sidecar; the denied `w` stays
        // behind in the host mode.
        info.comment.clear();
        write_uaem(&file, &info).unwrap();
        assert!(!uaem_path(&file).exists());
        assert!(std::fs::metadata(&file).unwrap().permissions().readonly());

        // remove_dir_all cannot delete read-only files on Windows.
        set_protection(&file, 0).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A legacy sidecar whose only content is a denied `w` (written by
    /// amiberry, host file left writable) can be rewritten by actions that
    /// never touch protection, like SET_DATE. Deleting it as redundant must
    /// push the bit into the host mode, not drop it.
    #[test]
    fn deleting_a_w_only_legacy_sidecar_keeps_the_denied_w() {
        let root = std::env::temp_dir().join(format!("clfs-legacy-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("inherited");
        std::fs::write(&file, b"x").unwrap();
        std::fs::write(uaem_path(&file), b"----r-ed 2026-07-10 00:00:00.00\n").unwrap();

        // What ACTION_SET_DATE does after set_host_mtime.
        let mut info = read_uaem(&file).unwrap();
        assert_eq!(info.protection, FIBF_WRITE);
        info.date = Some((17722, 0, 0));
        write_uaem(&file, &info).unwrap();

        assert!(!uaem_path(&file).exists());
        assert!(std::fs::metadata(&file).unwrap().permissions().readonly());
        assert_eq!(read_attributes(&file).protection, FIBF_WRITE);

        // remove_dir_all cannot delete read-only files on Windows.
        set_protection(&file, 0).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A full ExAll() session through the packet interface: a batch that
    /// fills the buffer continues (RESULT1 = DOSTRUE), the final batch is
    /// delivered on the DOSFALSE/ERROR_NO_MORE_ENTRIES return, entries carry
    /// the cumulative ED_COMMENT fields with sidecar attributes, and calling
    /// again on the ended control fails cleanly.
    #[test]
    fn examine_all_streams_the_directory_in_batches() {
        let root = std::env::temp_dir().join(format!("clfs-exall-{}", std::process::id()));
        std::fs::create_dir_all(root.join("beta")).unwrap();
        std::fs::write(root.join("alpha.txt"), b"12345").unwrap();
        std::fs::write(root.join("gamma.txt"), b"x").unwrap();
        std::fs::write(
            root.join("gamma.txt.uaem"),
            b"----rwed 2001-02-03 04:05:06.00 hi there\n",
        )
        .unwrap();

        let mut hle = FilesysBoard::default();
        hle.set_mounts(vec![MountSpec {
            path: root.clone(),
            volume: "Test".into(),
            boot_pri: -128,
            readonly: false,
        }]);
        let unit = &mut hle.units[0];
        unit.device_node = Some(0x100); // pretend the startup packet happened

        let mut bus = RamBus(vec![0u8; 0x8000]);
        const PKT: u32 = 0x1000;
        const CONTROL: u32 = 0x2000;
        const BUF: u32 = 0x3000;
        const ED_COMMENT: u32 = 6;
        let send = |unit: &mut FilesysUnit, bus: &mut RamBus, action: i32, bufsize: u32| {
            bus.write_long(PKT + 8, action as u32);
            bus.write_long(PKT + 20, 0); // Arg1: lock 0 = the root
            bus.write_long(PKT + 24, BUF);
            bus.write_long(PKT + 28, bufsize);
            bus.write_long(PKT + 32, ED_COMMENT);
            bus.write_long(PKT + 36, CONTROL);
            unit.handle_packet(bus, 0xEA_0000, 0, PKT, &mut None)
        };

        // 64 bytes fit exactly one ED_COMMENT entry for "alpha.txt" (36 fixed
        // + 12 name + 4 empty comment = 52): the scan must pause and continue.
        let res = send(unit, &mut bus, ACTION_EXAMINE_ALL, 64);
        assert_eq!(res, (DOSTRUE, 0));
        assert_eq!(bus.read_long(CONTROL), 1); // eac_Entries
        let key = bus.read_long(CONTROL + 4);
        assert!(key != 0 && key != EXALL_END);
        assert_eq!(bus.read_long(BUF), 0); // sole entry ends the chain
        let name_ptr = bus.read_long(BUF + 4);
        assert_eq!(bus.cstring(name_ptr), b"alpha.txt");
        assert_eq!(bus.read_long(BUF + 8), ST_FILE as u32);
        assert_eq!(bus.read_long(BUF + 12), 5); // ed_Size
        assert_eq!(bus.read_long(BUF + 16), 0); // ed_Prot
        let comment_ptr = bus.read_long(BUF + 32);
        assert_eq!(bus.cstring(comment_ptr), b"");

        // The rest fits easily: the final batch arrives on the terminating
        // ERROR_NO_MORE_ENTRIES return, and the control is poisoned.
        let res = send(unit, &mut bus, ACTION_EXAMINE_ALL, 0x1000);
        assert_eq!(res, (DOSFALSE, ERROR_NO_MORE_ENTRIES));
        assert_eq!(bus.read_long(CONTROL), 2);
        assert_eq!(bus.read_long(CONTROL + 4), EXALL_END);
        let name_ptr = bus.read_long(BUF + 4);
        assert_eq!(bus.cstring(name_ptr), b"beta");
        assert_eq!(bus.read_long(BUF + 8), ST_USERDIR as u32);
        let second = bus.read_long(BUF);
        let name_ptr = bus.read_long(second + 4);
        assert_eq!(bus.cstring(name_ptr), b"gamma.txt");
        assert_eq!(bus.read_long(second), 0); // chain terminated
        let comment_ptr = bus.read_long(second + 32);
        assert_eq!(bus.cstring(comment_ptr), b"hi there");
        // Strings are packed in longword-rounded slots: the comment starts
        // aligned, past the name's padding, not at its NUL.
        assert_eq!(comment_ptr % 4, 0);
        let days = (days_from_civil(2001, 2, 3) - days_from_civil(1978, 1, 1)) as u32;
        assert_eq!(bus.read_long(second + 20), days);
        assert_eq!(bus.read_long(second + 24), 4 * 60 + 5);
        assert_eq!(bus.read_long(second + 28), 6 * 50);

        // Calling again on the ended control stays a clean failure.
        let res = send(unit, &mut bus, ACTION_EXAMINE_ALL, 0x1000);
        assert_eq!(res, (DOSFALSE, ERROR_NO_MORE_ENTRIES));
        assert_eq!(bus.read_long(CONTROL), 0);

        // ExAllEnd() on a control whose scan no longer exists is an error.
        bus.write_long(CONTROL + 4, 0x1234);
        let res = send(unit, &mut bus, ACTION_EXAMINE_ALL_END, 0x1000);
        assert_eq!(res, (DOSFALSE, ERROR_OBJECT_WRONG_TYPE));

        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A DateStamp survives the trip through the host mtime at its native
    /// 1/50 s resolution: SetFileDate then Examine must return the same
    /// ticks, not the value truncated to whole seconds.
    #[test]
    fn datestamp_round_trips_subsecond_through_host_mtime() {
        let root = std::env::temp_dir().join(format!("clfs-ticks-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("stamped");
        std::fs::write(&file, b"x").unwrap();

        // 2026-07-16 12:34:56.84: 42 ticks past the second.
        let stamp = (17743, 12 * 60 + 34, 56 * 50 + 42);
        set_host_mtime(&file, stamp.0, stamp.1, stamp.2).unwrap();
        let mtime = std::fs::metadata(&file).unwrap().modified().ok();
        assert_eq!(amiga_datestamp(mtime), stamp);

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn uaem_sidecar_parses_flags_date_and_comment() {
        // A real line written by Amiberry for S/Shell-Startup: script bit
        // set, execute denied (rwed stored as "allowed" letters, flipped
        // into the FIB's deny convention by ^ 0xF).
        let info = parse_uaem(b"-s--rw-d 2026-07-10 16:16:51.32").unwrap();
        assert_eq!(info.protection, 0x42); // FIBF_SCRIPT | FIBF_EXECUTE
                                           // 2026-07-10 is 17722 days after 1978-01-01.
        assert_eq!(info.date, Some((17722, 16 * 60 + 16, 51 * 50 + 32 / 2)));
        assert!(info.comment.is_empty());

        let info = parse_uaem(b"----rwed 1985-07-23 12:00:00.00 hello world\n").unwrap();
        assert_eq!(info.protection, 0);
        assert_eq!(info.comment, b"hello world");

        // Pure (resident-able) tool: p bit, all of rwed allowed.
        let info = parse_uaem(b"--p-rwed 1992-05-01 00:00:00.00").unwrap();
        assert_eq!(info.protection, 0x20); // FIBF_PURE

        // Flags but no parsable date: attributes still apply.
        let info = parse_uaem(b"---arwed").unwrap();
        assert_eq!(info.protection, 0x10); // FIBF_ARCHIVE
        assert_eq!(info.date, None);
    }

    /// The date is picked apart by byte position. A sidecar is host data
    /// (and a guest can write one), so a multi-byte character straddling a
    /// field boundary must read as "no date", not split a character.
    #[test]
    fn uaem_sidecar_with_a_multibyte_character_in_the_date_has_no_date() {
        let info = parse_uaem(b"----rwed 2020-01-01 00:0\xC3\xA9:00.00").unwrap();
        assert_eq!(info.protection, 0);
        assert_eq!(info.date, None);
    }

    /// write_uaem produces exactly the byte format amiberry reads, round-trips
    /// through parse_uaem, and deletes the sidecar when attributes go default.
    #[test]
    fn write_uaem_matches_amiberry_and_removes_default() {
        let root = std::env::temp_dir().join(format!("clfs-uaem-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("Shell-Startup");
        std::fs::write(&file, b"; script").unwrap();

        // Script bit + execute denied, a comment, and a fixed datestamp.
        let info = UaemInfo {
            protection: 0x42, // FIBF_SCRIPT | FIBF_EXECUTE
            date: Some((17722, 16 * 60 + 16, 51 * 50 + 32 / 2)),
            comment: b"a comment".to_vec(),
        };
        write_uaem(&file, &info).unwrap();

        // Byte-for-byte what amiberry writes.
        let raw = std::fs::read(uaem_path(&file)).unwrap();
        assert_eq!(raw, b"-s--rw-d 2026-07-10 16:16:51.32 a comment\n");

        // ...and it parses back to the same attributes.
        let back = read_uaem(&file).unwrap();
        assert_eq!(back.protection, 0x42);
        assert_eq!(back.date, info.date);
        assert_eq!(back.comment, b"a comment");

        // Default attributes (rwed, no bits, no comment) delete the sidecar.
        write_uaem(&file, &UaemInfo::default()).unwrap();
        assert!(!uaem_path(&file).exists());
        // Removing an already-absent sidecar is not an error.
        write_uaem(&file, &UaemInfo::default()).unwrap();

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn block_scaling_keeps_counts_32bit_sane() {
        // A small filesystem keeps 512-byte blocks.
        let (bs, blocks, used) = scale_blocks(64 << 20, 16 << 20);
        assert_eq!((bs, blocks), (512, 131072));
        assert_eq!(used, 131072 - 32768);
        // A 512 GB partition scales the block size up so the count stays
        // below the UAE overflow guard (0x02000000 blocks)...
        let (bs, blocks, _) = scale_blocks(1 << 39, 1 << 38);
        assert!(bs > 512 && blocks < 0x0200_0000, "bs={bs} blocks={blocks}");
        assert_eq!(bs as u64 * blocks as u64, 1 << 39);
        // ...and past that the block size caps at 32K, exactly like UAE.
        let (bs, blocks, _) = scale_blocks(8 << 40, 1 << 40);
        assert_eq!(bs, 32768);
        assert_eq!(bs as u64 * blocks as u64, 8 << 40);
        // Free space never exceeds the total.
        let (_, blocks, used) = scale_blocks(1 << 20, u64::MAX);
        assert_eq!(used, 0);
        assert!(blocks >= 10);
    }

    #[test]
    fn host_fs_usage_of_temp_dir_is_sane() {
        // temp_dir exists on every host and names a real volume portably
        // ("/" is not a Windows path).
        let dir = std::env::temp_dir();
        let (total, avail) = host_fs_usage(&dir).expect("host fs usage");
        assert!(total > 0 && avail <= total);
    }

    #[test]
    fn test_lru_path_cache() {
        let root = std::env::temp_dir().join(format!("clfs-lru-test-{}", std::process::id()));
        std::fs::create_dir_all(root.join("SubDir")).unwrap();
        std::fs::write(root.join("SubDir/File.txt"), b"test").unwrap();

        let unit = FilesysUnit::new(
            0,
            MountSpec {
                path: root.clone(),
                volume: "Test".into(),
                boot_pri: -128,
                readonly: false,
            },
            0x3000,
            0x4000,
        );

        let rec1 = unit.resolve(0, b"SUBDIR/file.TXT").unwrap();
        assert_eq!(rec1.rel, Path::new("SubDir").join("File.txt"));

        let rec2 = unit.resolve(0, b"subdir/FILE.txt").unwrap();
        assert_eq!(rec2.rel, Path::new("SubDir").join("File.txt"));

        unit.invalidate_dir(&root);
        let rec3 = unit.resolve(0, b"SubDir/File.txt").unwrap();
        assert_eq!(rec3.rel, Path::new("SubDir").join("File.txt"));

        unit.invalidate_dir(&root.join("SubDir"));
        let rec4 = unit.resolve(0, b"SubDir/File.txt").unwrap();
        assert_eq!(rec4.rel, Path::new("SubDir").join("File.txt"));

        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A mount is live: a name the guest looked up before the host created
    /// it has to be found afterwards. A remembered miss is only dropped
    /// when the guest itself changes the directory, so it must not be
    /// remembered at all.
    #[test]
    fn a_file_the_host_creates_after_a_failed_lookup_is_found() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let unit = FilesysUnit::new(
            0,
            MountSpec {
                path: root.clone(),
                volume: "Test".into(),
                boot_pri: -128,
                readonly: false,
            },
            0x3000,
            0x4000,
        );
        assert!(unit.resolve(0, b"late").is_none());
        std::fs::write(root.join("late"), b"built").unwrap();
        let found = unit.resolve(0, b"late").expect("the new file is visible");
        assert_eq!(found.rel, Path::new("late"));
        // The same for a different spelling of a name that then appears.
        assert!(unit.resolve(0, b"LATER").is_none());
        std::fs::write(root.join("later"), b"built").unwrap();
        assert!(unit.resolve(0, b"LATER").is_some());
    }

    /// A miss is remembered against the directory's modification time: it
    /// is served from memory while that stands, and looked up afresh once
    /// it moves. A directory changed moments ago is not remembered at all,
    /// since a second change within the clock's resolution would not show.
    #[cfg(unix)]
    #[test]
    fn a_remembered_miss_lasts_only_while_the_directory_is_unchanged() {
        use std::time::{Duration, SystemTime};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let mtime = || std::fs::metadata(&root).unwrap().modified().unwrap();
        let set_mtime = |time| {
            std::fs::File::open(&root)
                .unwrap()
                .set_modified(time)
                .unwrap()
        };
        let unit = FilesysUnit::new(
            0,
            MountSpec {
                path: root.clone(),
                volume: "Test".into(),
                boot_pri: -128,
                readonly: false,
            },
            0x3000,
            0x4000,
        );

        // Changed just now: the miss is not kept, whatever the time says
        // afterwards.
        let fresh = mtime();
        assert!(unit.resolve(0, b"early").is_none());
        std::fs::write(root.join("early"), b"x").unwrap();
        set_mtime(fresh);
        assert!(unit.resolve(0, b"early").is_some());

        // Settled: the miss is kept, and holds for as long as the
        // directory looks unchanged ...
        let settled = SystemTime::now() - Duration::from_secs(3600);
        set_mtime(settled);
        assert!(unit.resolve(0, b"late").is_none());
        std::fs::write(root.join("late"), b"x").unwrap();
        set_mtime(settled);
        assert!(
            unit.resolve(0, b"late").is_none(),
            "an unchanged directory was scanned again"
        );
        // ... and no longer.
        set_mtime(settled + Duration::from_secs(60));
        assert!(unit.resolve(0, b"late").is_some());
    }

    /// Windows drops trailing dots and spaces from a name, so those
    /// spellings reach the same file.
    #[test]
    fn the_implicit_config_name_is_recognised_with_trailing_dots_and_spaces() {
        for name in ["copperline.toml", "Copperline.TOML.", "copperline.toml . ."] {
            assert!(names_implicit_config(Path::new(name)), "{name:?}");
            assert!(
                names_implicit_config(&Path::new("Sub").join(name)),
                "{name:?}"
            );
        }
        for name in ["copperline.toml.bak", "other.toml", "copperline"] {
            assert!(!names_implicit_config(Path::new(name)), "{name:?}");
        }
    }

    #[test]
    fn test_lru_path_cache_case_sensitive_exact_collision() {
        let root = std::env::temp_dir().join(format!("clfs-lru-case-test-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("data.bin"), b"lower").unwrap();
        std::fs::write(root.join("DATA.BIN"), b"upper").unwrap();

        // On case-insensitive host filesystems (e.g. Windows/macOS), the second write
        // overwrites the first, so two files with case-differing names cannot exist in the same directory.
        let entries_count = std::fs::read_dir(&root)
            .map(|rd| rd.flatten().count())
            .unwrap_or(0);
        if entries_count < 2 {
            let _ = std::fs::remove_dir_all(&root);
            return;
        }

        let unit = FilesysUnit::new(
            0,
            MountSpec {
                path: root.clone(),
                volume: "Test".into(),
                boot_pri: -128,
                readonly: false,
            },
            0x3000,
            0x4000,
        );

        let rec_upper = unit.resolve(0, b"DATA.BIN").unwrap();
        assert_eq!(rec_upper.rel, Path::new("DATA.BIN"));

        let rec_lower = unit.resolve(0, b"data.bin").unwrap();
        assert_eq!(rec_lower.rel, Path::new("data.bin"));

        let rec_upper2 = unit.resolve(0, b"DATA.BIN").unwrap();
        assert_eq!(rec_upper2.rel, Path::new("DATA.BIN"));

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn test_lru_path_cache_eviction_limit() {
        let root = std::env::temp_dir().join(format!("clfs-lru-evict-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();

        for i in 0..=MAX_CACHED_DIRS {
            let dir = root.join(format!("dir_{i}"));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("file.txt"), b"x").unwrap();
        }

        let unit = FilesysUnit::new(
            0,
            MountSpec {
                path: root.clone(),
                volume: "Test".into(),
                boot_pri: -128,
                readonly: false,
            },
            0x3000,
            0x4000,
        );

        for i in 0..=MAX_CACHED_DIRS {
            let path_bytes = format!("DIR_{i}/FILE.TXT");
            let rec = unit.resolve(0, path_bytes.as_bytes()).unwrap();
            assert_eq!(rec.rel, Path::new(&format!("dir_{i}")).join("file.txt"));
        }

        let cache = unit.path_cache.borrow();
        assert!(cache.dirs.len() <= MAX_CACHED_DIRS);
        assert!(cache.dir_order.len() <= MAX_CACHED_DIRS);

        drop(cache);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    #[ignore]
    fn bench_lru_path_cache_performance() {
        let root = std::env::temp_dir().join(format!("clfs-bench-{}", std::process::id()));
        let dir = root.join("WHDLoad/Games/Turrican2");
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..100 {
            std::fs::write(dir.join(format!("data_file_{i}.dat")), b"data").unwrap();
        }

        let unit = FilesysUnit::new(
            0,
            MountSpec {
                path: root.clone(),
                volume: "DH0".into(),
                boot_pri: -128,
                readonly: false,
            },
            0x3000,
            0x4000,
        );

        let iterations = 2000;
        let paths = [
            b"WHDLOAD/GAMES/TURRICAN2/DATA_FILE_5.DAT".as_slice(),
            b"whdload/games/turrican2/data_file_42.dat".as_slice(),
            b"WhdLoad/Games/Turrican2/Data_File_99.Dat".as_slice(),
        ];

        let start_cold = std::time::Instant::now();
        for _ in 0..iterations {
            unit.invalidate_dir(&root);
            for p in &paths {
                let _ = unit.resolve(0, p);
            }
        }
        let cold_duration = start_cold.elapsed();

        for p in &paths {
            let _ = unit.resolve(0, p);
        }

        let start_hot = std::time::Instant::now();
        for _ in 0..iterations {
            for p in &paths {
                let _ = unit.resolve(0, p);
            }
        }
        let hot_duration = start_hot.elapsed();

        println!(
            "VFS Benchmark ({} lookups):\n  Uncached (Disk Scans): {:?}\n  Cached (LRU Hit):     {:?}\n  Speedup Factor:        {:.2}x",
            iterations * paths.len(),
            cold_duration,
            hot_duration,
            cold_duration.as_secs_f64() / hot_duration.as_secs_f64().max(1e-9)
        );

        std::fs::remove_dir_all(&root).unwrap();
    }

    // ---- Clipboard unit ------------------------------------------------

    fn test_mem() -> Memory {
        Memory {
            chip_ram: vec![0u8; 0x1_0000],
            slow_ram: Vec::new(),
            mb_ram: Vec::new(),
            accel_ram: Vec::new(),
            rom: Vec::new(),
            overlay: false,
            zorro: crate::zorro::ZorroChain::default(),
            extended_rom: Vec::new(),
            extended_rom_base: 0,
            wcs: Vec::new(),
            wcs_write_protected: false,
        }
    }

    /// The clipboard unit's window layout: its own bank and transfer
    /// windows in the gap between the mount table and the volume nodes,
    /// none of it overlapping the ROM or the mount units' structures.
    #[test]
    fn clipboard_unit_is_in_the_mount_table_with_its_own_bank() {
        use crate::clipboard::*;
        const {
            assert!(
                MOUNTS_OFFSET + 2 + (MOUNT_MAX_COUNT + 1) * MOUNT_ENTRY_SIZE
                    <= CLIP_REGS_OFFSET as usize
            );
            assert!(CLIP_REGS_OFFSET + CLIP_BANK_SIZE <= CLIP_H2G_OFFSET);
            assert!(CLIP_H2G_OFFSET + CLIP_CHUNK_SIZE <= CLIP_G2H_OFFSET);
            assert!(CLIP_G2H_OFFSET + CLIP_CHUNK_SIZE <= VOLUMES_OFFSET);
            // The clipboard entry takes FSSM/DosEnvec slot MOUNT_MAX_COUNT.
            assert!(
                FSSM_OFFSET + (MOUNT_MAX_COUNT as u32 + 1) * FSSM_SLOT_SIZE <= FSSM_DEVNAME_OFFSET
            );
            assert!(
                FSSM_ENVEC_OFFSET + (MOUNT_MAX_COUNT as u32 + 1) * ENVEC_SLOT_SIZE <= REGS_OFFSET
            );
        }
        assert!(ROM_OFFSET + FILESYS_HANDLER.len() <= MOUNTS_OFFSET);

        let img = board_image(&test_mounts(), true);
        let m = MOUNTS_OFFSET;
        assert_eq!(u16::from_be_bytes([img[m], img[m + 1]]), 2);
        assert_eq!(&img[m + 2..m + 9], b"HOSTFS0");
        assert_eq!(img[m + 2 + MOUNT_KIND_OFFSET], MOUNT_KIND_FILESYS);
        let e = m + 2 + MOUNT_ENTRY_SIZE;
        assert_eq!(&img[e..e + 9], b"HOSTCLIP\0");
        assert_eq!(img[e + MOUNT_KIND_OFFSET], MOUNT_KIND_CLIPBOARD);
        // Without the unit the table is as before.
        let img = board_image(&test_mounts(), false);
        assert_eq!(u16::from_be_bytes([img[m], img[m + 1]]), 1);
        assert_eq!(img[e + MOUNT_KIND_OFFSET], 0);
    }

    /// Expansion init writes the clipboard entry's FileSysStartupMsg and
    /// DosEnvec (never a boot candidate) after the mounts', and the unit's
    /// packet pump answers its startup packet -- wiring dn_Task -- and
    /// refuses everything else, since HOSTCLIP: is no filesystem.
    #[test]
    fn clipboard_unit_answers_its_startup_packet_and_refuses_the_rest() {
        use crate::clipboard::*;
        let mut board = FilesysBoard::new_with_clipboard(test_mounts(), true);
        assert!(board.clipboard_fitted());
        assert!(board.clipboard_sharing());
        let mut mem = test_mem();
        let base = 0x00E9_0000u32;
        split_write(&mut board, DIAG_DOORBELL, base, &mut mem);
        assert_eq!(board.board_base, Some(base));
        // FSSM slot 1 (the clipboard entry) points at DosEnvec slot 1 with
        // de_BootPri = -128.
        let mut host = DeviceHost::new(&mut mem);
        let fssm = FSSM_OFFSET + FSSM_SLOT_SIZE;
        assert_eq!(board.read(fssm, 4, &mut host), 1, "fssm_Unit");
        let envec = board.read(fssm + 8, 4, &mut host) << 2;
        assert_eq!(envec, base + FSSM_ENVEC_OFFSET + ENVEC_SLOT_SIZE);
        let pri_at = envec - base + 15 * 4;
        assert_eq!(board.read(pri_at, 4, &mut host), (-128i32) as u32);

        // Startup: DeviceNode at 0x1000, packet at 0x2000, port 0x3000.
        let (dn, pkt, port) = (0x1000u32, 0x2000u32, 0x3000u32);
        mem.chip_ram[(pkt + 20 + 8) as usize..(pkt + 20 + 12) as usize]
            .copy_from_slice(&(dn >> 2).to_be_bytes());
        split_write(&mut board, CLIP_REGS_OFFSET + REG_MSGPORT, port, &mut mem);
        split_write(&mut board, CLIP_REGS_OFFSET + REG_DOSPKT, pkt, &mut mem);
        let mut host = DeviceHost::new(&mut mem);
        assert_eq!(
            board.read(CLIP_REGS_OFFSET + REG_RESULT, 4, &mut host),
            RES_REPLY
        );
        assert_eq!(board.read(CLIP_REGS_OFFSET + REG_ARG, 4, &mut host), 0);
        assert_eq!(
            &mem.chip_ram[(pkt + 12) as usize..(pkt + 16) as usize],
            &DOSTRUE.to_be_bytes()
        );
        assert_eq!(
            &mem.chip_ram[(dn + DEVICENODE_TASK) as usize..(dn + DEVICENODE_TASK + 4) as usize],
            &port.to_be_bytes()
        );
        // A mount unit's structures are untouched: unit 0 has no port.
        assert_eq!(board.units[0].port, None);

        // Anything after the startup packet is not a filesystem action.
        let pkt2 = 0x2100u32;
        mem.chip_ram[(pkt2 + 8) as usize..(pkt2 + 12) as usize]
            .copy_from_slice(&(ACTION_LOCATE_OBJECT as u32).to_be_bytes());
        split_write(&mut board, CLIP_REGS_OFFSET + REG_DOSPKT, pkt2, &mut mem);
        assert_eq!(
            &mem.chip_ram[(pkt2 + 12) as usize..(pkt2 + 16) as usize],
            &DOSFALSE.to_be_bytes()
        );
        assert_eq!(
            &mem.chip_ram[(pkt2 + 16) as usize..(pkt2 + 20) as usize],
            &ERROR_ACTION_NOT_KNOWN.to_be_bytes()
        );
    }

    /// The bridge registers through the MMIO path a 68000 guest takes
    /// (split-word writes): host text staged, the doorbell held on INT2
    /// until the guest's server acknowledges it, the text fetched through
    /// the H2G window, the guest's acknowledgement recorded, and a guest
    /// clip pushed back through the G2H window.
    #[test]
    fn clipboard_registers_carry_text_both_ways_through_the_device() {
        use crate::clipboard::*;
        let mut board = FilesysBoard::new_with_clipboard(Vec::new(), true);
        let mut mem = test_mem();
        let base = 0x00E9_0000u32;
        split_write(&mut board, DIAG_DOORBELL, base, &mut mem);
        let bank = CLIP_REGS_OFFSET;
        let mut host = DeviceHost::new(&mut mem);
        assert_eq!(
            board.read(bank + CLIP_REG_STATUS, 4, &mut host),
            CLIP_ST_PRESENT
        );
        assert!(!board.int2_line());

        // Host text staged before the guest bridge is up waits silently.
        assert!(board.clipboard_host_text_changed("Hi\r\nthere"));
        assert_eq!(board.stage_host_clipboard("Hi\r\nthere"), Some(1));
        assert!(!board.int2_line());
        split_write(&mut board, bank + CLIP_REG_CTRL, CLIP_CTRL_ENABLE, &mut mem);
        assert!(board.int2_line(), "doorbell rings once the server exists");
        let mut host = DeviceHost::new(&mut mem);
        assert_eq!(
            board.read(bank + CLIP_REG_STATUS, 4, &mut host),
            CLIP_ST_PRESENT | CLIP_ST_IRQ
        );
        assert_eq!(board.read(bank + CLIP_REG_HOSTGEN, 4, &mut host), 1);
        split_write(&mut board, bank + CLIP_REG_CTRL, CLIP_CTRL_IRQACK, &mut mem);
        assert!(!board.int2_line());

        // FETCH offset 0: the whole (short) text in one chunk.
        split_write(&mut board, bank + CLIP_REG_OFFSET, 0, &mut mem);
        split_write(&mut board, bank + CLIP_REG_CTRL, CLIP_CTRL_FETCH, &mut mem);
        let mut host = DeviceHost::new(&mut mem);
        assert_eq!(board.read(bank + CLIP_REG_LEN, 4, &mut host), 8);
        assert_eq!(board.read(bank + CLIP_REG_TOTAL, 4, &mut host), 8);
        assert_eq!(board.read(bank + CLIP_REG_STAGEDGEN, 4, &mut host), 1);
        let h2g = CLIP_H2G_OFFSET as usize;
        assert_eq!(&board.image[h2g..h2g + 8], b"Hi\nthere");
        split_write(&mut board, bank + CLIP_REG_GUESTGEN, 1, &mut mem);
        assert_eq!(board.clipboard().guest_gen(), 1);

        // The guest copies: its IFF stream lands byte-wise in the G2H
        // window (word writes here), then PUSH + COMMIT.
        let iff = ftxt_build(b"from the guest");
        let g2h = CLIP_G2H_OFFSET;
        for (i, pair) in iff.chunks(2).enumerate() {
            let w = (u32::from(pair[0]) << 8) | u32::from(*pair.get(1).unwrap_or(&0));
            board.write(g2h + 2 * i as u32, 2, w, &mut DeviceHost::new(&mut mem));
        }
        split_write(&mut board, bank + CLIP_REG_OFFSET, 0, &mut mem);
        split_write(&mut board, bank + CLIP_REG_LEN, iff.len() as u32, &mut mem);
        split_write(&mut board, bank + CLIP_REG_CTRL, CLIP_CTRL_PUSH, &mut mem);
        split_write(&mut board, bank + CLIP_REG_CTRL, CLIP_CTRL_COMMIT, &mut mem);
        assert_eq!(
            board.take_guest_clipboard().as_deref(),
            Some("from the guest")
        );
        assert_eq!(board.clipboard().guest_text(), Some("from the guest"));

        // Sharing switched off: the service reads absent, host text is not
        // staged, and a guest clip is discarded (but still reported).
        board.set_clipboard_sharing(false);
        assert!(!board.clipboard_sharing());
        let mut host = DeviceHost::new(&mut mem);
        assert_eq!(board.read(bank + CLIP_REG_STATUS, 4, &mut host), 0);
        assert_eq!(board.stage_host_clipboard("more"), None);
        split_write(&mut board, bank + CLIP_REG_CTRL, CLIP_CTRL_PUSH, &mut mem);
        split_write(&mut board, bank + CLIP_REG_CTRL, CLIP_CTRL_COMMIT, &mut mem);
        assert!(board.take_guest_clipboard().is_none());
        board.set_clipboard_sharing(true);
        assert_eq!(board.stage_host_clipboard("more"), Some(2));
    }

    /// A save state taken mid-transfer resumes it: the staged text, the
    /// generations and the doorbell are in the board's serialized state;
    /// what the host clipboard last held is not (it is host state).
    #[test]
    fn clipboard_transfer_survives_a_state_round_trip() {
        use crate::clipboard::*;
        let mut board = FilesysBoard::new_with_clipboard(Vec::new(), true);
        let mut mem = test_mem();
        let base = 0x00E9_0000u32;
        split_write(&mut board, DIAG_DOORBELL, base, &mut mem);
        let bank = CLIP_REGS_OFFSET;
        split_write(&mut board, bank + CLIP_REG_CTRL, CLIP_CTRL_ENABLE, &mut mem);
        assert!(board.clipboard_host_text_changed("a"));
        board.stage_host_clipboard(&"a".repeat(5000));
        split_write(&mut board, bank + CLIP_REG_OFFSET, 0, &mut mem);
        split_write(&mut board, bank + CLIP_REG_CTRL, CLIP_CTRL_FETCH, &mut mem);
        assert!(board.int2_line());

        let bytes = bincode::serialize(&board).unwrap();
        let mut restored: FilesysBoard = bincode::deserialize(&bytes).unwrap();
        assert!(restored.clipboard_fitted());
        assert!(restored.clipboard_sharing());
        assert!(restored.int2_line());
        assert_eq!(restored.clipboard().host_gen(), 1);
        split_write(&mut restored, bank + CLIP_REG_OFFSET, 4096, &mut mem);
        split_write(
            &mut restored,
            bank + CLIP_REG_CTRL,
            CLIP_CTRL_FETCH,
            &mut mem,
        );
        let mut host = DeviceHost::new(&mut mem);
        assert_eq!(
            restored.read(bank + CLIP_REG_LEN, 4, &mut host),
            5000 - 4096
        );
        assert_eq!(restored.read(bank + CLIP_REG_STAGEDGEN, 4, &mut host), 1);
        // The host-side hash is transient, so the next poll restages.
        assert!(restored.clipboard_host_text_changed("a"));

        // A board saved without the unit (an older state) loads with it
        // absent and sharing off.
        let old = FilesysBoard::new(test_mounts());
        let bytes = bincode::serialize(&old).unwrap();
        let restored: FilesysBoard = bincode::deserialize(&bytes).unwrap();
        assert!(!restored.clipboard_fitted());
        assert!(!restored.clipboard_sharing());
    }

    /// A reset (and the next boot's expansion init) drops the guest bridge
    /// and everything in flight but keeps the unit and its sharing switch,
    /// and forgets the host hash so the rebooted guest gets the text again.
    #[test]
    fn clipboard_reset_keeps_the_configuration_and_drops_the_bridge() {
        use crate::clipboard::*;
        let mut board = FilesysBoard::new_with_clipboard(test_mounts(), true);
        let mut mem = test_mem();
        let base = 0x00E9_0000u32;
        split_write(&mut board, DIAG_DOORBELL, base, &mut mem);
        let bank = CLIP_REGS_OFFSET;
        split_write(&mut board, bank + CLIP_REG_CTRL, CLIP_CTRL_ENABLE, &mut mem);
        assert!(board.clipboard_host_text_changed("x"));
        board.stage_host_clipboard("x");
        assert!(board.int2_line());
        board.set_clipboard_sharing(false);

        board.reset();
        assert!(board.clipboard_fitted());
        assert!(!board.clipboard_sharing(), "the switch is configuration");
        assert!(!board.int2_line());
        assert!(!board.clipboard().guest_ready());
        assert_eq!(board.clipboard().host_gen(), 0);
        let m = MOUNTS_OFFSET;
        assert_eq!(u16::from_be_bytes([board.image[m], board.image[m + 1]]), 2);
        board.set_clipboard_sharing(true);
        assert!(board.clipboard_host_text_changed("x"));

        // The next boot's expansion init likewise.
        board.stage_host_clipboard("x");
        split_write(&mut board, DIAG_DOORBELL, base, &mut mem);
        assert!(board.clipboard_sharing());
        assert_eq!(board.clipboard().host_gen(), 0);
        assert!(!board.int2_line());
    }
}
