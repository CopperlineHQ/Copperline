// SPDX-License-Identifier: GPL-3.0-or-later

//! Host optical drives: the disc in a real CD/DVD drive as the disc in an
//! emulated one.
//!
//! A host drive stands in wherever a CD image does -- `[cd] image`, a
//! `[scsi]`/`[ide]`/`[lide]` slot, `--insert-cd-after`, a positional
//! argument -- named the way the host names it: a drive letter on Windows
//! (`D:`), the device node on Linux (`/dev/sr0`) and macOS (`/dev/disk4`).
//! [`super::CdImage::load`] asks [`drive_name`] before it looks at file
//! extensions, so every CD controller (SCSI, ATAPI, Akiko, the CDTV's own)
//! takes a host drive with no change of its own.
//!
//! # What is read, and how
//!
//! The drive's table of contents gives the tracks. A data track is read
//! *cooked* -- the 2048 bytes of user data each sector carries, which every
//! drive returns and the host's own filesystem reads -- unless the disc is
//! CD-ROM XA, whose Mode 2 sectors are read as the 2336 bytes after their
//! header so that Form 2 data (a Video CD's MPEG stream) arrives whole.
//! Audio tracks are read as 2352-byte CD-DA frames. A raw frame the guest
//! asks for is synthesized from those exactly as for a cooked image, so its
//! sync, header and EDC/ECC are the canonical ones, and subcode is
//! regenerated from the table of contents as it is for an image that stored
//! none.
//!
//! # Not stalling the machine
//!
//! The controllers read a sector when its time comes, on the emulation
//! thread. A file answers in microseconds; a drive that has to seek or spin
//! up takes hundreds of milliseconds or seconds, and a machine waiting on it
//! drops frames and audio. So reads go through a cache of runs of
//! [`CHUNK`] sectors, and a worker thread keeps the runs after the last one
//! the guest read fetched ahead of it. Only a read nobody could see coming
//! -- a seek -- waits for the drive. Which bytes come back never depends on
//! the cache, so the emulated timeline is the one an image of the same disc
//! gives.

use anyhow::{bail, ensure, Context, Result};
use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use super::{CdTrack, TrackKind, DATA_SECTOR_BYTES, MODE2_SECTOR_BYTES, RAW_SECTOR_BYTES};

#[cfg(target_os = "linux")]
#[path = "host/linux.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "host/macos.rs"]
mod platform;
#[cfg(windows)]
#[path = "host/windows.rs"]
mod platform;

/// Hosts with no optical-drive backend: nothing is ever recognised as a
/// drive, so a CD slot only ever takes image files there.
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod platform {
    use anyhow::{bail, Result};

    pub(super) fn recognize(_path: &std::path::Path) -> Option<String> {
        None
    }

    pub(super) fn open(name: &str) -> Result<Box<dyn super::CdDevice>> {
        bail!("{name}: this build of Copperline cannot read host CD drives")
    }

    pub(super) fn list() -> Result<Vec<super::HostDrive>> {
        Ok(Vec::new())
    }
}

/// How a run of sectors is read from the drive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Area {
    /// The 2048 bytes of user data (Mode 1, or Mode 2 Form 1).
    Cooked,
    /// The 2336 bytes after a Mode 2 sector's header: subheader first.
    Mode2,
    /// A 2352-byte CD-DA frame, samples little-endian as on the disc.
    Audio,
}

impl Area {
    /// Bytes one sector of this area takes.
    pub(crate) const fn bytes(self) -> usize {
        match self {
            Self::Cooked => DATA_SECTOR_BYTES,
            Self::Mode2 => MODE2_SECTOR_BYTES,
            Self::Audio => RAW_SECTOR_BYTES,
        }
    }

    /// The track kind a [`super::CdImage`] reports for sectors read this way.
    const fn kind(self) -> TrackKind {
        match self {
            Self::Cooked => TrackKind::Mode1_2048,
            Self::Mode2 => TrackKind::Mode2_2336,
            Self::Audio => TrackKind::Audio,
        }
    }
}

/// One track as the drive's table of contents gives it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct TocTrack {
    pub number: u8,
    /// The CONTROL field's data bit: a data track rather than CD-DA.
    pub data: bool,
    /// The track's session is CD-ROM XA (its data is Mode 2).
    pub xa: bool,
    /// LBA of the track's INDEX 01.
    pub start: u32,
}

/// A disc's table of contents.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Toc {
    pub tracks: Vec<TocTrack>,
    /// LBA of the (last session's) lead-out: the disc's length in sectors.
    pub leadout: u32,
}

/// The CONTROL nibble's data-track bit.
const CONTROL_DATA: u8 = 0x04;
/// The full TOC's A0 PSEC disc type for CD-ROM XA.
const DISC_TYPE_XA: u8 = 0x20;
/// Sectors before LBA 0 in absolute MSF time (00:02:00).
const MSF_OFFSET: u32 = super::LEADIN_SECTORS;

/// An absolute MSF address (binary, not BCD) as an LBA.
fn msf_lba(minute: u8, second: u8, frame: u8) -> Option<u32> {
    if second >= 60 || frame >= 75 {
        return None;
    }
    let absolute = (u32::from(minute) * 60 + u32::from(second)) * 75 + u32::from(frame);
    absolute.checked_sub(MSF_OFFSET)
}

/// An LBA as the absolute MSF address the drive's MSF fields use.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn lba_msf(lba: u32) -> (u8, u8, u8) {
    let absolute = lba + MSF_OFFSET;
    (
        (absolute / (60 * 75)) as u8,
        ((absolute / 75) % 60) as u8,
        (absolute % 75) as u8,
    )
}

/// Parse an MMC READ TOC response in format 0010b, the full TOC: the
/// lead-in's Q entries, with every field binary (MMC converts them; macOS
/// guarantees it). POINT 01-63h are tracks, A0h carries each session's
/// disc type in PSEC, and A2h its lead-out.
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
pub(crate) fn parse_full_toc(bytes: &[u8]) -> Result<Toc> {
    let end = response_end(bytes)?;
    let mut xa_sessions = Vec::new();
    let mut tracks: Vec<(u8, TocTrack)> = Vec::new();
    let mut leadout: Option<(u8, u32)> = None;
    for entry in bytes[4..end].chunks_exact(11) {
        let session = entry[0];
        let adr = entry[1] >> 4;
        let control = entry[1] & 0x0F;
        let point = entry[3];
        // ADR 5 entries are multisession and recording pointers, not tracks.
        if adr != 1 {
            continue;
        }
        match point {
            0x01..=0x63 => {
                let start = msf_lba(entry[8], entry[9], entry[10])
                    .with_context(|| format!("track {point}'s start is not a valid address"))?;
                tracks.push((
                    session,
                    TocTrack {
                        number: point,
                        data: control & CONTROL_DATA != 0,
                        xa: false,
                        start,
                    },
                ));
            }
            0xA0 if entry[9] == DISC_TYPE_XA => xa_sessions.push(session),
            0xA2 => {
                let lba = msf_lba(entry[8], entry[9], entry[10])
                    .context("the lead-out is not a valid address")?;
                if leadout.is_none_or(|(last, _)| session >= last) {
                    leadout = Some((session, lba));
                }
            }
            _ => {}
        }
    }
    tracks.sort_by_key(|(_, track)| track.number);
    let tracks = tracks
        .into_iter()
        .map(|(session, mut track)| {
            track.xa = track.data && xa_sessions.contains(&session);
            track
        })
        .collect();
    let leadout = leadout.context("the full TOC has no lead-out entry")?.1;
    let toc = Toc { tracks, leadout };
    toc.validate()?;
    Ok(toc)
}

/// Where a READ TOC response's entries end: its length field counts the
/// bytes after itself, so it must cover the rest of the four-byte header,
/// and a drive that says more than it returned is read as far as it did.
fn response_end(bytes: &[u8]) -> Result<usize> {
    ensure!(bytes.len() >= 4, "a {}-byte TOC response", bytes.len());
    let length = usize::from(u16::from_be_bytes([bytes[0], bytes[1]])) + 2;
    ensure!(
        length >= 4,
        "a TOC response whose length field says {} bytes, short of its header",
        length - 2
    );
    Ok(length.min(bytes.len()))
}

/// Parse an MMC READ TOC response in format 0000b with LBA addresses (the
/// MSF bit clear). It says nothing of the disc type, so no track is XA.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn parse_formatted_toc(bytes: &[u8]) -> Result<Toc> {
    let end = response_end(bytes)?;
    let mut tracks = Vec::new();
    let mut leadout = None;
    for entry in bytes[4..end].chunks_exact(8) {
        let control = entry[1] & 0x0F;
        let number = entry[2];
        let lba = i32::from_be_bytes([entry[4], entry[5], entry[6], entry[7]]);
        let lba = u32::try_from(lba).with_context(|| format!("track {number} starts at {lba}"))?;
        match number {
            0xAA => leadout = Some(lba),
            0x01..=0x63 => tracks.push(TocTrack {
                number,
                data: control & CONTROL_DATA != 0,
                xa: false,
                start: lba,
            }),
            _ => {}
        }
    }
    let toc = Toc {
        tracks,
        leadout: leadout.context("the TOC has no lead-out entry")?,
    };
    toc.validate()?;
    Ok(toc)
}

impl Toc {
    /// A table of contents the layout can be built on: tracks in order,
    /// each starting after the last, all before the lead-out.
    pub(crate) fn validate(&self) -> Result<()> {
        ensure!(!self.tracks.is_empty(), "the disc has no tracks");
        for pair in self.tracks.windows(2) {
            ensure!(
                pair[0].number < pair[1].number && pair[0].start < pair[1].start,
                "tracks {} and {} are out of order",
                pair[0].number,
                pair[1].number
            );
        }
        let last = self.tracks[self.tracks.len() - 1];
        ensure!(
            last.start < self.leadout,
            "track {} starts at {}, not before the lead-out at {}",
            last.number,
            last.start,
            self.leadout
        );
        Ok(())
    }

    /// Whether `other` describes the same disc: the same tracks, kinds of
    /// track and lead-out. The XA flag is left out, since it can come from
    /// a separate query (the full TOC, a probe read) that may not answer
    /// the same way twice.
    pub(crate) fn same_disc(&self, other: &Self) -> bool {
        self.leadout == other.leadout
            && self.tracks.len() == other.tracks.len()
            && self
                .tracks
                .iter()
                .zip(&other.tracks)
                .all(|(a, b)| a.number == b.number && a.data == b.data && a.start == b.start)
    }

    /// One Mode 1 track covering `sectors`: what a DVD, which has no CD
    /// table of contents, is read as.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) fn single_data_track(sectors: u32) -> Self {
        Self {
            tracks: vec![TocTrack {
                number: 1,
                data: true,
                xa: false,
                start: 0,
            }],
            leadout: sectors,
        }
    }
}

/// A host optical drive, opened.
pub(crate) trait CdDevice: Send {
    /// The disc's table of contents.
    fn read_toc(&mut self) -> Result<Toc>;

    /// `count` consecutive sectors from `lba`, each `area.bytes()` long,
    /// into `buf` (exactly `count * area.bytes()` bytes).
    fn read(&mut self, lba: u32, count: u32, area: Area, buf: &mut [u8]) -> Result<()>;

    /// Whether the disc may have been taken out or changed since the drive
    /// was opened (or this was last asked). A host that cannot tell says
    /// no; one that will not eject a disc while it is open never needs to.
    fn media_changed(&mut self) -> bool {
        false
    }
}

/// Read `count` Mode 2 sectors from `lba` with a drive whose only Mode 2
/// read names the form it expects, as Windows' `XAForm2` does: a Form 1
/// sector fails that read, so each sector the run will not give is read
/// on its own, as Form 2, and failing that as its 2048 bytes of user data,
/// from which the Form 1 sector's 2336 bytes are rebuilt. A track can mix
/// both forms (a Video CD's files are Form 1, its video Form 2).
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn read_mode2_by_form(
    lba: u32,
    count: u32,
    buf: &mut [u8],
    mut form2: impl FnMut(u32, u32, &mut [u8]) -> Result<()>,
    mut cooked: impl FnMut(u32, &mut [u8]) -> Result<()>,
) -> Result<()> {
    if form2(lba, count, buf).is_ok() {
        return Ok(());
    }
    for (i, sector) in buf.chunks_exact_mut(MODE2_SECTOR_BYTES).enumerate() {
        let at = lba + i as u32;
        if form2(at, 1, sector).is_ok() {
            continue;
        }
        let mut data = [0u8; DATA_SECTOR_BYTES];
        cooked(at, &mut data).with_context(|| format!("sector {at} as Form 1 or Form 2"))?;
        sector.copy_from_slice(&super::mode2_form1_payload(&data));
    }
    Ok(())
}

/// A host optical drive as `--list-cd-drives` shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostDrive {
    /// What to write where a CD image goes (`D:`, `/dev/sr0`,
    /// `/dev/disk4`); `None` for a macOS drive with no disc in it, whose
    /// device node only exists while a disc does.
    pub name: Option<String>,
    /// Vendor and model, as the host reports them.
    pub description: String,
    /// Whether a disc is in the drive, when the host says without the drive
    /// being opened.
    pub disc: Option<bool>,
}

impl HostDrive {
    /// The drive for a listing: description, then the disc's state.
    pub fn label(&self) -> String {
        let state = match self.disc {
            Some(true) => " (disc in)",
            Some(false) => " (no disc)",
            None => "",
        };
        let description = if self.description.is_empty() {
            "optical drive"
        } else {
            &self.description
        };
        format!("{description}{state}")
    }
}

/// The host's optical drives. Listing opens no drive, so it spins nothing up.
pub fn list_drives() -> Result<Vec<HostDrive>> {
    platform::list()
}

/// The canonical name of the host optical drive `path` names, if it names
/// one: `D:`, `D:\` and `\\.\D:` all give `D:` on Windows when D: is a CD
/// drive, a node under `/dev` gives itself on Linux and macOS when it is an
/// optical drive (Linux) or the media in one (macOS). Only paths
/// [`names_a_device`] accepts are ever looked up, so ordinary image paths
/// cost nothing here.
pub fn drive_name(path: &Path) -> Option<String> {
    if !names_a_device(path) {
        return None;
    }
    platform::recognize(path)
}

/// Whether `path` is a host drive with a disc in it, in the sense
/// [`drive_name`] means.
pub fn is_host_drive(path: &Path) -> bool {
    drive_name(path).is_some()
}

/// Whether `path` is written as a device rather than a file -- a drive
/// letter with nothing after it, or the Win32 device namespace, on
/// Windows; anything under `/dev` elsewhere -- so that one which is not a
/// CD drive can be reported as that rather than as a missing cue sheet.
pub fn names_a_device(path: &Path) -> bool {
    let Some(text) = path.to_str() else {
        return false;
    };
    if cfg!(windows) {
        drive_letter(text).is_some()
    } else {
        text.starts_with("/dev/") && !names_a_file(path)
    }
}

/// Whether a path under `/dev` is an ordinary file or folder after all
/// (Linux's `/dev/shm` holds such things), or a missing one that names a
/// file by its extension, so it keeps the image handling any other path
/// gets. Following links, so `/dev/cdrom` is the drive it points at.
fn names_a_file(path: &Path) -> bool {
    match std::fs::metadata(path) {
        Ok(meta) => meta.is_file() || meta.is_dir(),
        Err(_) => path.extension().is_some(),
    }
}

/// The drive letter of `D:`, `D:\`, `D:/`, `\\.\D:` or `//./D:`, upper
/// case. A path with anything past the drive's root names a file or
/// folder on it, not the drive.
pub(crate) fn drive_letter(text: &str) -> Option<char> {
    let bare = text
        .strip_prefix(r"\\.\")
        .or_else(|| text.strip_prefix("//./"))
        .unwrap_or(text);
    let mut chars = bare.chars();
    let letter = chars.next().filter(char::is_ascii_alphabetic)?;
    if chars.next() != Some(':') {
        return None;
    }
    match chars.as_str() {
        "" | "\\" | "/" => Some(letter.to_ascii_uppercase()),
        _ => None,
    }
}

/// Sectors per cached run: the unit the drive is read in.
const CHUNK: u32 = 16;
/// Runs the worker keeps fetched past the last one the guest read, about
/// one second of a double-speed drive.
const AHEAD: usize = 8;
/// Runs kept in all, about 4.8 MB of CD-DA.
const KEEP: usize = 128;

/// A stretch of the disc read one way, from one track's start (or the
/// disc's, for the first) to the next track's.
#[derive(Debug, Clone, Copy)]
struct Extent {
    start: u32,
    end: u32,
    area: Area,
}

/// The sectors one cached run holds: one [`CHUNK`]-aligned block, cut
/// down to the extent it is read in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Span {
    area: Area,
    first: u32,
    count: u32,
}

impl Span {
    fn key(self) -> (Area, u32) {
        (self.area, self.first)
    }

    fn end(self) -> u32 {
        self.first + self.count
    }
}

#[derive(Default)]
struct Cache {
    last_check: Option<std::time::Instant>,
    runs: HashMap<(Area, u32), Arc<[u8]>>,
    /// Oldest first, for eviction.
    order: VecDeque<(Area, u32)>,
    /// What the worker should fetch next, nearest first.
    ahead: VecDeque<Span>,
    closed: bool,
}

impl Cache {
    fn insert(&mut self, span: Span, data: Arc<[u8]>) {
        if self.runs.insert(span.key(), data).is_none() {
            self.order.push_back(span.key());
        }
        while self.order.len() > KEEP {
            if let Some(old) = self.order.pop_front() {
                self.runs.remove(&old);
            }
        }
    }
}

/// What the machine's reads and the worker share. Lock order is device,
/// then cache; nothing holds the cache while it waits for the device. The
/// device is `None` while the drive is let go: after [`HostCd::release`],
/// a disc change, or a restored state whose tray was open.
struct Shared {
    device: Mutex<Option<Box<dyn CdDevice>>>,
    cache: Mutex<Cache>,
    wake: Condvar,
}

/// How a released drive is opened again.
type Opener = dyn Fn() -> Result<Box<dyn CdDevice>> + Send + Sync;

/// How often a read that finds its run cached also asks the drive whether
/// its disc has changed. A read that goes to the drive always asks.
const MEDIA_CHECK: std::time::Duration = std::time::Duration::from_millis(500);

fn lock<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Read `span` into a fresh buffer. Every read goes through one of these
/// rather than a caller's array: a heap block is aligned for the DMA a
/// Windows CD driver may do straight into it, where a byte array on the
/// stack need not be.
fn read_span(device: &mut dyn CdDevice, span: Span) -> Result<Arc<[u8]>> {
    let mut data = vec![0u8; span.count as usize * span.area.bytes()];
    device.read(span.first, span.count, span.area, &mut data)?;
    Ok(data.into())
}

/// Drop everything read from the disc: it is gone, or may be.
fn forget(shared: &Shared) {
    let mut cache = lock(&shared.cache);
    cache.ahead.clear();
    cache.runs.clear();
    cache.order.clear();
}

/// Let the drive go if its disc has changed, so that nothing read from the
/// old disc is served for the new one and the next read must prove which
/// disc it is reading. Called with the device locked.
fn drop_if_changed(shared: &Shared, slot: &mut Option<Box<dyn CdDevice>>, name: &str) {
    if slot.as_mut().is_some_and(|device| device.media_changed()) {
        *slot = None;
        forget(shared);
        log::warn!("cd: the disc in {name} has been taken out or changed");
    }
}

/// The worker: fetch whatever the last read said comes next, until the
/// drive is closed.
fn fetch_ahead(shared: &Shared, name: &str) {
    loop {
        let span = {
            let mut cache = lock(&shared.cache);
            loop {
                if cache.closed {
                    return;
                }
                match cache.ahead.pop_front() {
                    Some(span) if !cache.runs.contains_key(&span.key()) => break span,
                    Some(_) => {}
                    None => {
                        cache = shared
                            .wake
                            .wait(cache)
                            .unwrap_or_else(PoisonError::into_inner);
                    }
                }
            }
        };
        let mut slot = lock(&shared.device);
        // Asked before every run fetched, or a disc swapped since the last
        // read would have its sectors cached under the old one's layout.
        drop_if_changed(shared, &mut slot, name);
        // A drive let go is opened again by the guest's next read, not here.
        let Some(device) = slot.as_mut() else {
            continue;
        };
        if lock(&shared.cache).runs.contains_key(&span.key()) {
            continue;
        }
        // A run that will not read is left for the guest's own read of it
        // to meet, and report, sector by sector.
        if let Ok(data) = read_span(&mut **device, span) {
            lock(&shared.cache).insert(span, data);
        }
    }
}

/// What tells apart two discs with the same table of contents: the first
/// data track's volume descriptor (its sector 16), which carries the
/// volume's name and creation time. A disc with no data track has its
/// table of contents alone; audio is not used, because reading it again
/// need not give the same bytes.
fn fingerprint(device: &mut dyn CdDevice, toc: &Toc, extents: &[Extent]) -> Option<String> {
    let track = toc.tracks.iter().find(|t| t.data)?;
    let sector = track.start.checked_add(16)?;
    let extent = extents
        .iter()
        .find(|e| track.start >= e.start && track.start < e.end)?;
    if extent.area == Area::Audio || sector >= extent.end {
        return None;
    }
    let span = Span {
        area: extent.area,
        first: sector,
        count: 1,
    };
    read_span(device, span)
        .or_else(|_| read_span(device, span))
        .ok()
        .map(|data| crate::hash::sha256_hex(&data))
}

/// A machine's same-process snapshots may refer to a drive that has never
/// been released. A snapshot neither pins a disc after eject nor grants
/// access to another machine's drive. File saves never enter this scope.
#[derive(Clone, Default)]
pub(crate) struct SnapshotDrives(Arc<Mutex<HashMap<u64, std::sync::Weak<HostCd>>>>);

thread_local! {
    static SNAPSHOT_DRIVES: std::cell::RefCell<Option<SnapshotDrives>> = const { std::cell::RefCell::new(None) };
}

impl SnapshotDrives {
    pub(crate) fn scope<T>(&self, operation: impl FnOnce() -> T) -> T {
        struct Restore(Option<SnapshotDrives>);
        impl Drop for Restore {
            fn drop(&mut self) {
                SNAPSHOT_DRIVES.with(|slot| *slot.borrow_mut() = self.0.take());
            }
        }
        let _restore = Restore(SNAPSHOT_DRIVES.with(|slot| slot.replace(Some(self.clone()))));
        operation()
    }

    pub(super) fn held(id: u64) -> Result<Arc<HostCd>> {
        let drive = SNAPSHOT_DRIVES
            .with(|slot| {
                let scope = slot.borrow();
                let mounts = lock(&scope.as_ref()?.0);
                mounts.get(&id)?.upgrade()
            })
            .context("the original host CD mount is no longer available")?;
        {
            let mut device = lock(&drive.shared.device);
            drop_if_changed(&drive.shared, &mut device, &drive.name);
            ensure!(device.is_some(), changed_disc(&drive.name));
        }
        Ok(drive)
    }
}

/// The disc in a host optical drive, as a [`super::CdImage`] backend.
pub(crate) struct HostCd {
    name: String,
    /// The disc's table of contents and fingerprint as it went in: what a
    /// reopened drive must still hold.
    toc: Toc,
    fingerprint: Option<String>,
    extents: Vec<Extent>,
    total_sectors: u32,
    shared: Arc<Shared>,
    worker: Option<std::thread::JoinHandle<()>>,
    opener: Box<Opener>,
    /// How often a read served from the cache checks for a disc change.
    check_every: std::time::Duration,
}

impl std::fmt::Debug for HostCd {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostCd")
            .field("name", &self.name)
            .field("extents", &self.extents)
            .field("total_sectors", &self.total_sectors)
            .finish_non_exhaustive()
    }
}

impl Drop for HostCd {
    fn drop(&mut self) {
        lock(&self.shared.cache).closed = true;
        self.shared.wake.notify_all();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// The message for a drive whose disc is not the one the machine has.
fn changed_disc(name: &str) -> String {
    format!(
        "{name}: the disc in the drive is not the one the machine has; put it in \
         from the CD Drive menu"
    )
}

/// The reads of each stretch of the disc, rebuilt from a save state's
/// track list: what [`HostCd::with_device`] derived when the disc went in.
fn extents_of(tracks: &[CdTrack], total: u32) -> Result<Vec<Extent>> {
    let mut extents = Vec::with_capacity(tracks.len());
    for (i, track) in tracks.iter().enumerate() {
        let area = match track.kind {
            TrackKind::Mode1_2048 => Area::Cooked,
            TrackKind::Mode2_2336 => Area::Mode2,
            TrackKind::Audio => Area::Audio,
            kind => bail!(
                "track {} is {kind:?}, which no host drive reads",
                track.number
            ),
        };
        let start = if i == 0 { 0 } else { track.start_sector };
        let end = track.start_sector + track.sector_count;
        ensure!(
            start < end && extents.last().is_none_or(|e: &Extent| e.end == start),
            "track {} does not follow on from the one before it",
            track.number
        );
        extents.push(Extent { start, end, area });
    }
    ensure!(
        extents.last().is_some_and(|e| e.end == total),
        "the tracks do not end at the disc's {total} sectors"
    );
    Ok(extents)
}

impl HostCd {
    /// Open the host drive called `name` ([`drive_name`]'s answer) and
    /// read its disc's layout.
    pub(crate) fn open(name: &str) -> Result<(Self, Vec<CdTrack>, u32)> {
        let device = platform::open(name)?;
        let (cd, tracks, total) = Self::with_device(name, device, Self::opener(name), true)?;
        crate::hostbind::opened(crate::hostbind::Kind::Cd, Path::new(name));
        Ok((cd, tracks, total))
    }

    fn opener(name: &str) -> Box<Opener> {
        let reopen = name.to_string();
        Box::new(move || platform::open(&reopen))
    }

    /// Resume the disc a save state recorded: its layout comes from the
    /// state, and the drive is opened and proved to hold that disc now, or,
    /// for a state whose emulated tray was open (`released`), only when the
    /// guest next reads it -- the disc may well be out of the drive.
    pub(crate) fn restore(
        name: &str,
        toc: Toc,
        fingerprint: Option<String>,
        tracks: &[CdTrack],
        total: u32,
        released: bool,
    ) -> Result<Self> {
        Self::restore_with(
            name,
            toc,
            fingerprint,
            tracks,
            total,
            released,
            Self::opener(name),
            true,
        )
    }

    fn restore_with(
        name: &str,
        toc: Toc,
        fingerprint: Option<String>,
        tracks: &[CdTrack],
        total: u32,
        released: bool,
        opener: Box<Opener>,
        read_ahead: bool,
    ) -> Result<Self> {
        toc.validate()
            .with_context(|| format!("{name}: the saved table of contents"))?;
        let extents =
            extents_of(tracks, total).with_context(|| format!("{name}: the saved layout"))?;
        let cd = Self::assemble(name, toc, fingerprint, extents, None, opener, read_ahead)?;
        if !released {
            let shared = Arc::clone(&cd.shared);
            let mut slot = lock(&shared.device);
            cd.device(&mut slot)?;
        }
        Ok(cd)
    }

    /// The layout of the disc in `device`, reading ahead on a worker
    /// thread when `read_ahead` is set (tests leave it off to count reads).
    /// `opener` opens the drive again after [`Self::release`].
    fn with_device(
        name: &str,
        mut device: Box<dyn CdDevice>,
        opener: Box<Opener>,
        read_ahead: bool,
    ) -> Result<(Self, Vec<CdTrack>, u32)> {
        let toc = device
            .read_toc()
            .with_context(|| format!("{name}: reading the disc's table of contents"))?;
        toc.validate()
            .with_context(|| format!("{name}: the disc's table of contents"))?;
        let mut extents = Vec::with_capacity(toc.tracks.len());
        for (i, track) in toc.tracks.iter().enumerate() {
            let area = match (track.data, track.xa) {
                (false, _) => Area::Audio,
                (true, true) => mode2_or_cooked(&mut *device, name, track),
                (true, false) => Area::Cooked,
            };
            extents.push(Extent {
                // Sectors before the first track (a hidden pregap) are read
                // as that track's.
                start: if i == 0 { 0 } else { track.start },
                end: toc.tracks.get(i + 1).map_or(toc.leadout, |next| next.start),
                area,
            });
        }
        let total = toc.leadout;
        let tracks = toc
            .tracks
            .iter()
            .zip(&extents)
            .map(|(track, extent)| CdTrack {
                number: track.number,
                kind: extent.area.kind(),
                start_sector: track.start,
                sector_count: extent.end - track.start,
            })
            .collect();
        let fingerprint = fingerprint(&mut *device, &toc, &extents);
        if fingerprint.is_none() && toc.tracks.iter().any(|t| t.data) {
            log::warn!("cd: {name}: cannot read the volume descriptor; automatic reopen disabled");
        }
        let cd = Self::assemble(
            name,
            toc,
            fingerprint,
            extents,
            Some(device),
            opener,
            read_ahead,
        )?;
        Ok((cd, tracks, total))
    }

    fn assemble(
        name: &str,
        toc: Toc,
        fingerprint: Option<String>,
        extents: Vec<Extent>,
        device: Option<Box<dyn CdDevice>>,
        opener: Box<Opener>,
        read_ahead: bool,
    ) -> Result<Self> {
        let shared = Arc::new(Shared {
            device: Mutex::new(device),
            cache: Mutex::new(Cache::default()),
            wake: Condvar::new(),
        });
        let worker = if read_ahead {
            let shared = Arc::clone(&shared);
            let name = name.to_string();
            Some(
                std::thread::Builder::new()
                    .name("cd-read-ahead".into())
                    .spawn(move || fetch_ahead(&shared, &name))
                    .context("starting the CD read-ahead thread")?,
            )
        } else {
            None
        };
        Ok(Self {
            name: name.to_string(),
            total_sectors: toc.leadout,
            toc,
            fingerprint,
            extents,
            shared,
            worker,
            opener,
            check_every: MEDIA_CHECK,
        })
    }

    /// Only data discs without a usable fingerprint need this exception.
    /// A replacement in the same drive gets a different ID even if its
    /// track layout matches exactly.
    pub(super) fn snapshot_id(self: &Arc<Self>) -> Option<u64> {
        if self.fingerprint.is_some()
            || !self.toc.tracks.iter().any(|t| t.data)
            || self.is_released()
        {
            return None;
        }
        SNAPSHOT_DRIVES.with(|slot| {
            let scope = slot.borrow();
            let mut mounts = lock(&scope.as_ref()?.0);
            mounts.retain(|_, drive| drive.strong_count() != 0);
            let current = Arc::downgrade(self);
            if let Some((&id, _)) = mounts.iter().find(|(_, drive)| drive.ptr_eq(&current)) {
                return Some(id);
            }
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            mounts.insert(id, current);
            Some(id)
        })
    }

    /// Let go of the drive, so the host can eject the disc: an emulated
    /// drive whose tray has opened holds nothing. What was read ahead goes
    /// too, since the disc may be changed before it is read again. The next
    /// read opens the drive again, and fails unless the same disc is in it.
    pub(crate) fn release(&self) {
        let released = lock(&self.shared.device).take().is_some();
        forget(&self.shared);
        if released {
            log::info!("cd: {} released to the host", self.name);
        }
    }

    /// Whether the drive is let go (see [`Shared`]): what a save state
    /// records, so that resuming does not reach for a disc the emulated
    /// drive was not holding.
    pub(crate) fn is_released(&self) -> bool {
        lock(&self.shared.device).is_none()
    }

    /// The drive, opened again if it was let go, and proved to hold the
    /// disc the machine has: the same table of contents and, where the disc
    /// has a data track, the same volume descriptor.
    fn device<'a>(
        &self,
        slot: &'a mut Option<Box<dyn CdDevice>>,
    ) -> Result<&'a mut Box<dyn CdDevice>> {
        if slot.is_none() {
            // A damaged data disc can still serve its readable sectors while
            // mounted. Once released, its layout alone cannot prove identity.
            ensure!(
                self.fingerprint.is_some() || !self.toc.tracks.iter().any(|t| t.data),
                "{}: missing data disc fingerprint; insert the disc again",
                self.name
            );
            let mut device = (self.opener)()?;
            let toc = device
                .read_toc()
                .with_context(|| format!("{}: reading the disc's table of contents", self.name))?;
            ensure!(toc.same_disc(&self.toc), changed_disc(&self.name));
            if self.fingerprint.is_some() {
                let found = fingerprint(&mut *device, &toc, &self.extents);
                ensure!(found == self.fingerprint, changed_disc(&self.name));
            }
            log::info!("cd: {} opened", self.name);
            *slot = Some(device);
        }
        Ok(slot.as_mut().expect("just filled"))
    }

    /// The drive's name, as it was opened.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn toc(&self) -> &Toc {
        &self.toc
    }

    pub(crate) fn fingerprint(&self) -> Option<&str> {
        self.fingerprint.as_deref()
    }

    fn extent(&self, sector: u32) -> Option<&Extent> {
        self.extents
            .iter()
            .find(|e| sector >= e.start && sector < e.end)
    }

    pub(crate) fn sector_kind(&self, sector: u32) -> Option<TrackKind> {
        self.extent(sector).map(|e| e.area.kind())
    }

    fn span(&self, sector: u32) -> Option<Span> {
        let extent = self.extent(sector)?;
        let block = sector - sector % CHUNK;
        let first = block.max(extent.start);
        let end = (block + CHUNK).min(extent.end);
        Some(Span {
            area: extent.area,
            first,
            count: end - first,
        })
    }

    fn cached(&self, span: Span) -> Option<Arc<[u8]>> {
        lock(&self.shared.cache).runs.get(&span.key()).cloned()
    }

    /// Tell the worker what follows `span`, replacing whatever an earlier
    /// read asked for: the guest has moved on from there.
    fn look_ahead(&self, span: Span) {
        if self.worker.is_none() {
            return;
        }
        let mut next = Vec::with_capacity(AHEAD);
        let mut sector = span.end();
        while next.len() < AHEAD {
            let Some(span) = self.span(sector) else {
                break;
            };
            next.push(span);
            sector = span.end();
        }
        let mut cache = lock(&self.shared.cache);
        cache.ahead = next
            .into_iter()
            .filter(|span| !cache.runs.contains_key(&span.key()))
            .collect();
        drop(cache);
        self.shared.wake.notify_one();
    }

    /// Read `sector`'s payload: `buf` is its track kind's `sector_bytes()`.
    pub(crate) fn read_payload(&self, sector: u32, buf: &mut [u8]) -> Result<()> {
        let span = self
            .span(sector)
            .with_context(|| format!("sector {sector} beyond end of disc"))?;
        let bytes = span.area.bytes();
        ensure!(
            buf.len() == bytes,
            "{}: a {}-byte buffer for a {bytes}-byte sector",
            self.name,
            buf.len()
        );
        let offset = (sector - span.first) as usize * bytes;
        let cached = {
            let cache = lock(&self.shared.cache);
            cache
                .runs
                .get(&span.key())
                .filter(|_| {
                    cache
                        .last_check
                        .is_some_and(|last| last.elapsed() < self.check_every)
                })
                .cloned()
        };
        let data = match cached {
            Some(data) => data,
            None => {
                let shared = Arc::clone(&self.shared);
                let mut slot = lock(&shared.device);
                lock(&shared.cache).last_check = Some(std::time::Instant::now());
                drop_if_changed(&shared, &mut slot, &self.name);
                let device = self.device(&mut slot)?;
                // The worker may have fetched it while this waited.
                match self.cached(span) {
                    Some(data) => data,
                    None => match read_span(&mut **device, span) {
                        Ok(data) => {
                            lock(&shared.cache).insert(span, Arc::clone(&data));
                            data
                        }
                        Err(error) => {
                            // One unreadable sector should not cost the
                            // readable ones around it.
                            log::debug!(
                                "cd: {}: sectors {}..{} unreadable as a run ({error:#}); \
                                 reading sector {sector} alone",
                                self.name,
                                span.first,
                                span.end()
                            );
                            let one = Span {
                                area: span.area,
                                first: sector,
                                count: 1,
                            };
                            let data = read_span(&mut **device, one).with_context(|| {
                                format!("{}: reading sector {sector}", self.name)
                            })?;
                            buf.copy_from_slice(&data);
                            drop(slot);
                            self.look_ahead(span);
                            return Ok(());
                        }
                    },
                }
            }
        };
        buf.copy_from_slice(&data[offset..offset + bytes]);
        self.look_ahead(span);
        Ok(())
    }
}

/// How an XA track's data is read: as Mode 2 when the drive will, as plain
/// user data otherwise, which still serves the Form 1 sectors a filesystem
/// is made of.
fn mode2_or_cooked(device: &mut dyn CdDevice, name: &str, track: &TocTrack) -> Area {
    let probe = Span {
        area: Area::Mode2,
        first: track.start,
        count: 1,
    };
    match read_span(device, probe) {
        Ok(_) => Area::Mode2,
        Err(error) => {
            log::warn!(
                "cd: {name}: track {} is CD-ROM XA, but the drive will not read its \
                 Mode 2 sectors ({error:#}); reading only their 2048-byte user data",
                track.number
            );
            Area::Cooked
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    /// A disc in memory: each sector's bytes are its LBA's low byte, then
    /// its area's tag, repeated, with `salt` mixed into the data so that
    /// two discs can share a table of contents and still differ.
    struct FakeDrive {
        toc: Toc,
        salt: u8,
        refuse_mode2: bool,
        bad_sector: Option<u32>,
        reads: Arc<AtomicUsize>,
        /// Set to say the disc has been swapped since the drive was opened.
        changed: Arc<AtomicBool>,
    }

    fn fill(lba: u32, area: Area, salt: u8, out: &mut [u8]) {
        let tag = match area {
            Area::Cooked => 0x10,
            Area::Mode2 => 0x20,
            Area::Audio => 0x30,
        };
        for (i, byte) in out.iter_mut().enumerate() {
            *byte = if i % 2 == 0 { lba as u8 } else { tag ^ salt };
        }
    }

    impl CdDevice for FakeDrive {
        fn read_toc(&mut self) -> Result<Toc> {
            Ok(self.toc.clone())
        }

        fn read(&mut self, lba: u32, count: u32, area: Area, buf: &mut [u8]) -> Result<()> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            assert_eq!(buf.len(), count as usize * area.bytes());
            ensure!(!(self.refuse_mode2 && area == Area::Mode2), "illegal mode");
            ensure!(lba + count <= self.toc.leadout, "past the lead-out");
            if let Some(bad) = self.bad_sector {
                ensure!(
                    !(lba..lba + count).contains(&bad),
                    "unrecoverable read error"
                );
            }
            for (i, sector) in buf.chunks_exact_mut(area.bytes()).enumerate() {
                fill(lba + i as u32, area, self.salt, sector);
            }
            Ok(())
        }

        fn media_changed(&mut self) -> bool {
            self.changed.swap(false, Ordering::SeqCst)
        }
    }

    fn mixed_toc() -> Toc {
        Toc {
            tracks: vec![
                TocTrack {
                    number: 1,
                    data: true,
                    xa: false,
                    start: 0,
                },
                TocTrack {
                    number: 2,
                    data: false,
                    xa: false,
                    start: 40,
                },
                TocTrack {
                    number: 3,
                    data: false,
                    xa: false,
                    start: 70,
                },
            ],
            leadout: 100,
        }
    }

    fn no_reopen() -> Box<Opener> {
        Box::new(|| bail!("the fake drive cannot be opened again"))
    }

    fn drive(toc: Toc) -> (FakeDrive, Arc<AtomicUsize>) {
        let reads = Arc::new(AtomicUsize::new(0));
        (
            FakeDrive {
                toc,
                salt: 0,
                refuse_mode2: false,
                bad_sector: None,
                reads: Arc::clone(&reads),
                changed: Arc::new(AtomicBool::new(false)),
            },
            reads,
        )
    }

    /// An opener handing out a fresh drive holding whatever disc `disc`
    /// says: its table of contents and salt.
    fn reopening(disc: &Arc<Mutex<(Toc, u8)>>) -> Box<Opener> {
        let disc = Arc::clone(disc);
        Box::new(move || {
            let (toc, salt) = lock(&disc).clone();
            let (mut fake, _) = drive(toc);
            fake.salt = salt;
            Ok(Box::new(fake) as Box<dyn CdDevice>)
        })
    }

    /// A full TOC entry: session, ADR/CONTROL, POINT, PMIN/PSEC/PFRAME.
    fn full_entry(session: u8, control: u8, point: u8, p: (u8, u8, u8)) -> [u8; 11] {
        [session, 0x10 | control, 0, point, 0, 0, 0, 0, p.0, p.1, p.2]
    }

    fn full_toc(entries: &[[u8; 11]]) -> Vec<u8> {
        let length = (2 + entries.len() * 11) as u16;
        let mut bytes = length.to_be_bytes().to_vec();
        bytes.extend([1, 1]);
        for entry in entries {
            bytes.extend(entry);
        }
        bytes
    }

    #[test]
    fn msf_addresses_count_from_two_seconds() {
        assert_eq!(msf_lba(0, 2, 0), Some(0));
        assert_eq!(msf_lba(0, 2, 33), Some(33));
        assert_eq!(msf_lba(74, 59, 74), Some((74 * 60 + 59) * 75 + 74 - 150));
        assert_eq!(msf_lba(0, 1, 74), None, "inside the lead-in");
        assert_eq!(msf_lba(1, 60, 0), None);
        assert_eq!(msf_lba(1, 0, 75), None);
        for lba in [0, 1, 149, 150, 4499, 333_000] {
            let (m, s, f) = lba_msf(lba);
            assert_eq!(msf_lba(m, s, f), Some(lba));
        }
    }

    #[test]
    fn full_toc_gives_tracks_lead_out_and_xa_sessions() {
        let bytes = full_toc(&[
            // Session 1, CD-ROM XA: A0 PSEC 0x20.
            full_entry(1, 0x04, 0xA0, (1, 0x20, 0)),
            full_entry(1, 0x00, 0xA1, (2, 0, 0)),
            full_entry(1, 0x04, 0xA2, (10, 0, 0)),
            full_entry(1, 0x04, 0x01, (0, 2, 0)),
            full_entry(1, 0x00, 0x02, (5, 0, 0)),
            // An ADR 5 pointer is not a track.
            [1, 0x54, 0, 0xB0, 12, 30, 0, 2, 79, 59, 74],
        ]);
        let toc = parse_full_toc(&bytes).unwrap();
        assert_eq!(
            toc.tracks,
            vec![
                TocTrack {
                    number: 1,
                    data: true,
                    xa: true,
                    start: 0,
                },
                TocTrack {
                    number: 2,
                    data: false,
                    xa: false,
                    start: 5 * 60 * 75 - 150,
                },
            ]
        );
        assert_eq!(toc.leadout, 10 * 60 * 75 - 150);
    }

    #[test]
    fn full_toc_takes_the_last_sessions_lead_out() {
        let bytes = full_toc(&[
            full_entry(1, 0x00, 0xA0, (1, 0, 0)),
            full_entry(1, 0x00, 0xA2, (20, 0, 0)),
            full_entry(1, 0x00, 0x01, (0, 2, 0)),
            full_entry(2, 0x04, 0xA0, (2, 0x20, 0)),
            full_entry(2, 0x04, 0xA2, (30, 0, 0)),
            full_entry(2, 0x04, 0x02, (23, 0, 0)),
        ]);
        let toc = parse_full_toc(&bytes).unwrap();
        assert_eq!(toc.leadout, 30 * 60 * 75 - 150);
        assert!(!toc.tracks[0].xa, "an audio track is never XA");
        assert!(toc.tracks[1].xa, "the second session is CD-ROM XA");
    }

    #[test]
    fn full_toc_rejects_what_cannot_be_laid_out() {
        assert!(parse_full_toc(&[0, 2]).is_err());
        let no_leadout = full_toc(&[full_entry(1, 0x04, 0x01, (0, 2, 0))]);
        assert!(parse_full_toc(&no_leadout).is_err());
        let bcd_looking = full_toc(&[
            full_entry(1, 0x04, 0xA2, (0x10, 0x00, 0x00)),
            full_entry(1, 0x04, 0x01, (0, 0x99, 0)),
        ]);
        assert!(
            parse_full_toc(&bcd_looking).is_err(),
            "second 0x99 is no time"
        );
        let past_leadout = full_toc(&[
            full_entry(1, 0x04, 0xA2, (1, 0, 0)),
            full_entry(1, 0x04, 0x01, (2, 0, 0)),
        ]);
        assert!(parse_full_toc(&past_leadout).is_err());
    }

    #[test]
    fn formatted_toc_reads_lba_entries() {
        let mut bytes = vec![0, 2 + 3 * 8, 1, 2];
        for (control, number, lba) in [(0x04u8, 1u8, 0i32), (0x00, 2, 1234), (0x04, 0xAA, 5000)] {
            bytes.extend([0, 0x10 | control, number, 0]);
            bytes.extend(lba.to_be_bytes());
        }
        let toc = parse_formatted_toc(&bytes).unwrap();
        assert_eq!(toc.leadout, 5000);
        assert_eq!(toc.tracks.len(), 2);
        assert!(toc.tracks[0].data && !toc.tracks[1].data);
        assert_eq!(toc.tracks[1].start, 1234);
    }

    #[test]
    fn drive_letters_in_every_spelling() {
        for text in ["D:", "d:", r"D:\", "D:/", r"\\.\D:", "//./d:"] {
            assert_eq!(drive_letter(text), Some('D'), "{text}");
        }
        for text in [
            r"D:\game.cue",
            "D:game.iso",
            "DD:",
            ":",
            "",
            "1:",
            r"\\.\PhysicalDrive1",
        ] {
            assert_eq!(drive_letter(text), None, "{text}");
        }
    }

    #[test]
    fn image_paths_are_never_looked_up_as_drives() {
        for path in ["game.cue", "/discs/game.iso", "sr0", "disk4"] {
            assert!(!names_a_device(Path::new(path)), "{path}");
            assert!(!is_host_drive(Path::new(path)), "{path}");
        }
        if cfg!(windows) {
            assert!(names_a_device(Path::new("D:")));
        } else {
            assert!(names_a_device(Path::new("/dev/sr0")));
            assert!(!names_a_device(Path::new("D:")));
        }
    }

    #[test]
    fn layout_follows_the_table_of_contents() {
        let (fake, _) = drive(mixed_toc());
        let (cd, tracks, total) =
            HostCd::with_device("fake", Box::new(fake), no_reopen(), false).unwrap();
        assert_eq!(total, 100);
        let kinds: Vec<_> = tracks
            .iter()
            .map(|t| (t.kind, t.start_sector, t.sector_count))
            .collect();
        assert_eq!(
            kinds,
            vec![
                (TrackKind::Mode1_2048, 0, 40),
                (TrackKind::Audio, 40, 30),
                (TrackKind::Audio, 70, 30),
            ]
        );
        assert_eq!(cd.sector_kind(39), Some(TrackKind::Mode1_2048));
        assert_eq!(cd.sector_kind(40), Some(TrackKind::Audio));
        assert_eq!(cd.sector_kind(100), None);
    }

    #[test]
    fn a_hidden_pregap_reads_as_the_first_track() {
        let mut toc = mixed_toc();
        toc.tracks[0].start = 10;
        let (fake, _) = drive(toc);
        let (cd, tracks, _) =
            HostCd::with_device("fake", Box::new(fake), no_reopen(), false).unwrap();
        assert_eq!((tracks[0].start_sector, tracks[0].sector_count), (10, 30));
        let mut buf = [0u8; DATA_SECTOR_BYTES];
        cd.read_payload(3, &mut buf).unwrap();
        assert_eq!(buf[0], 3);
    }

    #[test]
    fn reads_come_back_by_sector_and_area() {
        let (fake, reads) = drive(mixed_toc());
        let (cd, _, _) = HostCd::with_device("fake", Box::new(fake), no_reopen(), false).unwrap();
        let mut data = [0u8; DATA_SECTOR_BYTES];
        let mut audio = [0u8; RAW_SECTOR_BYTES];
        for sector in 0..40 {
            cd.read_payload(sector, &mut data).unwrap();
            assert_eq!((data[0], data[1]), (sector as u8, 0x10));
        }
        for sector in 40..100 {
            cd.read_payload(sector, &mut audio).unwrap();
            assert_eq!((audio[0], audio[1]), (sector as u8, 0x30));
        }
        // The volume descriptor read for the fingerprint as the disc went
        // in, then 0..40 as three runs (0-15, 16-31, 32-39); the audio
        // 40-47, 48-63, 64-69, 70-79, 80-95, 96-99 six more.
        assert_eq!(reads.load(Ordering::SeqCst), 10);
        // Wrong-sized buffers and sectors off the disc are refused.
        assert!(cd.read_payload(0, &mut audio).is_err());
        assert!(cd.read_payload(100, &mut audio).is_err());
        assert_eq!(reads.load(Ordering::SeqCst), 10);
    }

    #[test]
    fn one_bad_sector_costs_only_itself() {
        let (mut fake, _) = drive(mixed_toc());
        fake.bad_sector = Some(5);
        let (cd, _, _) = HostCd::with_device("fake", Box::new(fake), no_reopen(), false).unwrap();
        let mut data = [0u8; DATA_SECTOR_BYTES];
        assert!(cd.read_payload(5, &mut data).is_err());
        cd.read_payload(4, &mut data).unwrap();
        assert_eq!(data[0], 4);
        cd.read_payload(16, &mut data).unwrap();
        assert_eq!(data[0], 16);
    }

    #[test]
    fn xa_tracks_read_as_mode2_unless_the_drive_refuses() {
        let mut toc = mixed_toc();
        toc.tracks[0].xa = true;
        let (fake, _) = drive(toc.clone());
        let (cd, tracks, _) =
            HostCd::with_device("fake", Box::new(fake), no_reopen(), false).unwrap();
        assert_eq!(tracks[0].kind, TrackKind::Mode2_2336);
        let mut mode2 = [0u8; MODE2_SECTOR_BYTES];
        cd.read_payload(7, &mut mode2).unwrap();
        assert_eq!((mode2[0], mode2[1]), (7, 0x20));

        let (mut fake, _) = drive(toc);
        fake.refuse_mode2 = true;
        let (_, tracks, _) =
            HostCd::with_device("fake", Box::new(fake), no_reopen(), false).unwrap();
        assert_eq!(tracks[0].kind, TrackKind::Mode1_2048);
    }

    #[test]
    fn read_ahead_serves_the_same_bytes() {
        let (fake, _) = drive(mixed_toc());
        let (cd, _, _) = HostCd::with_device("fake", Box::new(fake), no_reopen(), true).unwrap();
        let mut audio = [0u8; RAW_SECTOR_BYTES];
        for _ in 0..3 {
            for sector in 40..100 {
                cd.read_payload(sector, &mut audio).unwrap();
                assert_eq!((audio[0], audio[1]), (sector as u8, 0x30));
            }
        }
        drop(cd);
    }

    #[test]
    fn a_released_drive_reopens_only_on_the_same_disc() {
        let (fake, _) = drive(mixed_toc());
        let disc = Arc::new(Mutex::new((mixed_toc(), 0u8)));
        let (cd, _, _) =
            HostCd::with_device("fake", Box::new(fake), reopening(&disc), false).unwrap();
        let mut data = [0u8; DATA_SECTOR_BYTES];
        cd.read_payload(1, &mut data).unwrap();
        cd.release();
        assert!(cd.is_released());
        cd.read_payload(2, &mut data).unwrap();
        assert_eq!(data[0], 2, "the same disc reads again");
        cd.release();
        lock(&disc).0.leadout = 90;
        let error = cd.read_payload(3, &mut data).unwrap_err();
        assert!(format!("{error:#}").contains("not the one the machine has"));
    }

    pub(crate) fn unreadable_descriptor_image() -> super::super::CdImage {
        let (mut fake, _) = drive(mixed_toc());
        fake.bad_sector = Some(16);
        let (cd, tracks, total_sectors) =
            HostCd::with_device("fake", Box::new(fake), no_reopen(), true).unwrap();
        super::super::CdImage {
            tracks,
            total_sectors,
            backend: super::super::Backend::Host(Arc::new(cd)),
            fault: Box::default(),
        }
    }

    #[test]
    fn snapshot_mount_is_local_and_expires_on_media_change() {
        let (mut fake, _) = drive(mixed_toc());
        fake.bad_sector = Some(16);
        let changed = Arc::clone(&fake.changed);
        let (cd, _, _) = HostCd::with_device("fake", Box::new(fake), no_reopen(), false).unwrap();
        let cd = Arc::new(cd);
        let mounts = SnapshotDrives::default();
        let id = mounts.scope(|| cd.snapshot_id().unwrap());
        assert!(cd.snapshot_id().is_none());
        assert!(SnapshotDrives::default()
            .scope(|| SnapshotDrives::held(id))
            .is_err());
        mounts.scope(|| {
            assert_eq!(cd.snapshot_id(), Some(id));
            assert!(Arc::ptr_eq(&cd, &SnapshotDrives::held(id).unwrap()));
            changed.store(true, Ordering::SeqCst);
            assert!(SnapshotDrives::held(id).is_err());
            assert!(cd.is_released());
        });
    }

    #[test]
    fn unreadable_descriptor_keeps_the_mount_but_prevents_reopen_and_restore() {
        let (mut fake, reads) = drive(mixed_toc());
        fake.bad_sector = Some(16);
        let other = Arc::new(Mutex::new((mixed_toc(), 0x55u8)));
        let (cd, tracks, total) =
            HostCd::with_device("fake", Box::new(fake), reopening(&other), false).unwrap();
        assert_eq!(reads.load(Ordering::SeqCst), 2, "retry the descriptor");
        assert!(cd.fingerprint().is_none());
        let mut data = [0u8; DATA_SECTOR_BYTES];
        cd.read_payload(3, &mut data).unwrap();
        assert_eq!(&data[..2], &[3, 0x10]);
        cd.release();
        assert!(cd.read_payload(3, &mut data).is_err());
        assert!(HostCd::restore_with(
            "fake",
            cd.toc().clone(),
            None,
            &tracks,
            total,
            false,
            reopening(&other),
            false
        )
        .is_err());
    }

    #[test]
    fn audio_only_disc_can_reopen_by_layout() {
        let mut toc = mixed_toc();
        toc.tracks[0].data = false;
        let (fake, reads) = drive(toc.clone());
        let same = Arc::new(Mutex::new((toc, 0u8)));
        let (cd, _, _) =
            HostCd::with_device("fake", Box::new(fake), reopening(&same), false).unwrap();
        assert!(cd.fingerprint().is_none());
        assert_eq!(reads.load(Ordering::SeqCst), 0);
        cd.release();
        cd.read_payload(3, &mut [0u8; RAW_SECTOR_BYTES]).unwrap();
    }

    #[test]
    fn discs_sharing_a_table_of_contents_are_told_apart() {
        // Two pressings of a one-track data disc with the same length:
        // only the volume descriptor differs.
        let (fake, _) = drive(mixed_toc());
        let disc = Arc::new(Mutex::new((mixed_toc(), 0x55u8)));
        let (cd, _, _) =
            HostCd::with_device("fake", Box::new(fake), reopening(&disc), false).unwrap();
        assert!(cd.fingerprint().is_some());
        cd.release();
        let mut data = [0u8; DATA_SECTOR_BYTES];
        let error = cd.read_payload(3, &mut data).unwrap_err();
        assert!(format!("{error:#}").contains("not the one the machine has"));
        lock(&disc).1 = 0;
        cd.read_payload(3, &mut data).unwrap();
        assert_eq!(data[0], 3, "the original disc back in reads again");
    }

    #[test]
    fn a_disc_swapped_under_the_machine_is_noticed() {
        let (fake, _) = drive(mixed_toc());
        let changed = Arc::clone(&fake.changed);
        let disc = Arc::new(Mutex::new((mixed_toc(), 0x55u8)));
        let (mut cd, _, _) =
            HostCd::with_device("fake", Box::new(fake), reopening(&disc), false).unwrap();
        // Every read asks, so a hit on the cached run asks too.
        cd.check_every = std::time::Duration::ZERO;
        let mut data = [0u8; DATA_SECTOR_BYTES];
        cd.read_payload(1, &mut data).unwrap();
        changed.store(true, Ordering::SeqCst);
        let error = cd.read_payload(2, &mut data).unwrap_err();
        assert!(
            format!("{error:#}").contains("not the one the machine has"),
            "neither the cached run nor the new disc is served: {error:#}"
        );
        assert!(cd.is_released());
    }

    #[test]
    fn a_state_with_the_tray_open_resumes_without_the_disc() {
        let (fake, _) = drive(mixed_toc());
        let (cd, tracks, total) =
            HostCd::with_device("fake", Box::new(fake), no_reopen(), false).unwrap();
        let toc = cd.toc().clone();
        let fingerprint = cd.fingerprint().map(str::to_string);
        // Released: nothing is opened, so a drive with no disc is no error.
        let restored = HostCd::restore_with(
            "fake",
            toc.clone(),
            fingerprint.clone(),
            &tracks,
            total,
            true,
            no_reopen(),
            false,
        )
        .unwrap();
        assert!(restored.is_released());
        assert_eq!(restored.sector_kind(45), Some(TrackKind::Audio));

        // Held: the drive is opened at once and must hold the same disc.
        let same = Arc::new(Mutex::new((mixed_toc(), 0u8)));
        let held = HostCd::restore_with(
            "fake",
            toc.clone(),
            fingerprint.clone(),
            &tracks,
            total,
            false,
            reopening(&same),
            false,
        )
        .unwrap();
        assert!(!held.is_released());
        let mut data = [0u8; DATA_SECTOR_BYTES];
        held.read_payload(7, &mut data).unwrap();
        assert_eq!(data[0], 7);
        let other = Arc::new(Mutex::new((mixed_toc(), 0x55u8)));
        assert!(HostCd::restore_with(
            "fake",
            toc,
            fingerprint,
            &tracks,
            total,
            false,
            reopening(&other),
            false,
        )
        .is_err());
    }

    #[test]
    fn a_saved_layout_rebuilds_the_extents_it_came_from() {
        let (fake, _) = drive(mixed_toc());
        let (cd, tracks, total) =
            HostCd::with_device("fake", Box::new(fake), no_reopen(), false).unwrap();
        let rebuilt = extents_of(&tracks, total).unwrap();
        assert_eq!(format!("{rebuilt:?}"), format!("{:?}", cd.extents));
        let mut gap = tracks.clone();
        gap[1].start_sector += 1;
        gap[1].sector_count -= 1;
        assert!(extents_of(&gap, total).is_err());
        assert!(extents_of(&tracks, total + 1).is_err());
    }

    #[test]
    fn mode2_by_form_rebuilds_the_form1_sectors_a_form2_read_refuses() {
        // Sectors 10 and 11 are Form 1, 12 and 13 Form 2: the run read
        // fails, and so does a single Form 2 read of either Form 1 sector.
        let form1 = [10u32, 11];
        let mut buf = vec![0u8; 4 * MODE2_SECTOR_BYTES];
        read_mode2_by_form(
            10,
            4,
            &mut buf,
            |lba, count, out| {
                ensure!(
                    (lba..lba + count).all(|s| !form1.contains(&s)),
                    "illegal mode for this track"
                );
                out.fill(0xF2);
                Ok(())
            },
            |lba, out| {
                out.fill(lba as u8);
                Ok(())
            },
        )
        .unwrap();
        let sectors: Vec<&[u8]> = buf.chunks(MODE2_SECTOR_BYTES).collect();
        for (i, sector) in sectors.iter().enumerate() {
            let lba = 10 + i as u32;
            if form1.contains(&lba) {
                assert_eq!(
                    *sector,
                    &super::super::mode2_form1_payload(&[lba as u8; DATA_SECTOR_BYTES])[..]
                );
            } else {
                assert!(sector.iter().all(|&b| b == 0xF2), "Form 2 read as is");
            }
        }
        // A sector neither read gives is an error.
        let mut one = vec![0u8; MODE2_SECTOR_BYTES];
        assert!(
            read_mode2_by_form(10, 1, &mut one, |_, _, _| bail!("no"), |_, _| bail!("no")).is_err()
        );
    }

    #[test]
    fn a_toc_length_short_of_its_header_is_an_error_not_a_panic() {
        for length in [0u8, 1] {
            let bytes = [0, length, 1, 1, 0, 0, 0, 0];
            assert!(parse_full_toc(&bytes).is_err());
            assert!(parse_formatted_toc(&bytes).is_err());
        }
    }

    #[test]
    fn the_same_disc_ignores_a_changed_xa_answer() {
        let toc = mixed_toc();
        let mut xa = toc.clone();
        xa.tracks[0].xa = true;
        assert!(toc.same_disc(&xa));
        let mut moved = toc.clone();
        moved.tracks[2].start += 1;
        assert!(!toc.same_disc(&moved));
    }

    #[test]
    fn plain_files_under_dev_keep_their_image_handling() {
        let file =
            std::env::temp_dir().join(format!("copperline-host-cd-{}.iso", std::process::id()));
        std::fs::write(&file, [0u8; 16]).unwrap();
        assert!(names_a_file(&file));
        std::fs::remove_file(&file).unwrap();
        assert!(names_a_file(&file), "a missing .iso is still a file");
        assert!(!names_a_file(Path::new("/dev/disk99")));
        if cfg!(unix) {
            assert!(!names_a_file(Path::new("/dev/null")), "a device node");
        }
        #[cfg(target_os = "linux")]
        if Path::new("/dev/shm").is_dir() {
            let shm = Path::new("/dev/shm").join(format!("copperline-{}.iso", std::process::id()));
            std::fs::write(&shm, [0u8; 16]).unwrap();
            assert!(!names_a_device(&shm));
            std::fs::remove_file(&shm).unwrap();
        }
    }

    #[test]
    fn a_host_disc_serves_every_cd_image_read() {
        let (fake, _) = drive(mixed_toc());
        let (cd, tracks, total) =
            HostCd::with_device("fake", Box::new(fake), no_reopen(), false).unwrap();
        let mut image = super::super::CdImage {
            tracks,
            total_sectors: total,
            backend: super::super::Backend::Host(Arc::new(cd)),
            fault: Box::default(),
        };
        assert_eq!(image.host_drive(), Some("fake"));
        assert!(!image.has_stored_subcode());

        let mut data = [0u8; DATA_SECTOR_BYTES];
        image.read_data_sector(5, &mut data).unwrap();
        assert_eq!((data[0], data[1]), (5, 0x10));
        // A raw frame is synthesized around the cooked data: sync, then the
        // BCD MSF header of LBA 5 (00:02:05) in Mode 1.
        let mut raw = [0u8; RAW_SECTOR_BYTES];
        image.read_raw_sector(5, &mut raw).unwrap();
        assert_eq!(raw[0], 0x00);
        assert!(raw[1..11].iter().all(|&b| b == 0xFF));
        assert_eq!(&raw[12..16], &[0x00, 0x02, 0x05, 0x01]);
        assert_eq!(&raw[16..16 + DATA_SECTOR_BYTES], &data[..]);

        image.read_audio_sector(45, &mut raw).unwrap();
        assert_eq!((raw[0], raw[1]), (45, 0x30));
        assert!(
            image.read_audio_sector(5, &mut raw).is_err(),
            "a data sector"
        );
        assert!(
            image.read_data_sector(45, &mut data).is_err(),
            "an audio sector"
        );
        // Q comes from the table of contents: track 2, inside its audio.
        let q = super::super::subcode::q_channel_of(&image.subcode_frame(45));
        assert_eq!(q[1], 0x02, "track number in BCD");

        // A state records the drive and the layout that proves the disc.
        let state = serde_json::to_value(&image).unwrap();
        let host = &state["Host"];
        assert_eq!(host["drive"], "fake");
        assert_eq!(host["total_sectors"], 100);
        assert_eq!(host["tracks"].as_array().map(Vec::len), Some(3));
        image.release_host_drive();
    }
}
