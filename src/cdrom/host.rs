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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
#[derive(Debug, Clone, PartialEq, Eq)]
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
    ensure!(bytes.len() >= 4, "a {}-byte full TOC", bytes.len());
    let length = usize::from(u16::from_be_bytes([bytes[0], bytes[1]])) + 2;
    let end = length.min(bytes.len());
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

/// Parse an MMC READ TOC response in format 0000b with LBA addresses (the
/// MSF bit clear). It says nothing of the disc type, so no track is XA.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn parse_formatted_toc(bytes: &[u8]) -> Result<Toc> {
    ensure!(bytes.len() >= 4, "a {}-byte TOC", bytes.len());
    let length = usize::from(u16::from_be_bytes([bytes[0], bytes[1]])) + 2;
    let end = length.min(bytes.len());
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
        text.starts_with("/dev/")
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
/// device is `None` once [`HostCd::release`] has let the drive go.
struct Shared {
    device: Mutex<Option<Box<dyn CdDevice>>>,
    cache: Mutex<Cache>,
    wake: Condvar,
}

/// How a released drive is opened again.
type Opener = dyn Fn() -> Result<Box<dyn CdDevice>> + Send + Sync;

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

/// The worker: fetch whatever the last read said comes next, until the
/// drive is closed.
fn fetch_ahead(shared: &Shared) {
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
        let mut device = lock(&shared.device);
        // A released drive is reopened by the guest's next read, not here.
        let Some(device) = device.as_mut() else {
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

/// The disc in a host optical drive, as a [`super::CdImage`] backend.
pub(crate) struct HostCd {
    name: String,
    /// The disc's table of contents as it went in: what a reopened drive
    /// must still hold.
    toc: Toc,
    extents: Vec<Extent>,
    total_sectors: u32,
    shared: Arc<Shared>,
    worker: Option<std::thread::JoinHandle<()>>,
    opener: Box<Opener>,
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

impl HostCd {
    /// Open the host drive called `name` ([`drive_name`]'s answer) and
    /// read its disc's layout.
    pub(crate) fn open(name: &str) -> Result<(Self, Vec<CdTrack>, u32)> {
        let device = platform::open(name)?;
        let reopen = name.to_string();
        Self::with_device(
            name,
            device,
            Box::new(move || platform::open(&reopen)),
            true,
        )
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
        let shared = Arc::new(Shared {
            device: Mutex::new(Some(device)),
            cache: Mutex::new(Cache::default()),
            wake: Condvar::new(),
        });
        let worker = if read_ahead {
            let shared = Arc::clone(&shared);
            Some(
                std::thread::Builder::new()
                    .name("cd-read-ahead".into())
                    .spawn(move || fetch_ahead(&shared))
                    .context("starting the CD read-ahead thread")?,
            )
        } else {
            None
        };
        crate::hostbind::opened(crate::hostbind::Kind::Cd, Path::new(name));
        Ok((
            Self {
                name: name.to_string(),
                total_sectors: toc.leadout,
                toc,
                extents,
                shared,
                worker,
                opener,
            },
            tracks,
            total,
        ))
    }

    /// Let go of the drive, so the host can eject the disc: an emulated
    /// drive whose tray has opened holds nothing. What was read ahead goes
    /// too, since the disc may be changed before it is read again. The next
    /// read opens the drive again, and fails unless the same disc is in it.
    pub(crate) fn release(&self) {
        let released = lock(&self.shared.device).take().is_some();
        let mut cache = lock(&self.shared.cache);
        cache.ahead.clear();
        cache.runs.clear();
        cache.order.clear();
        if released {
            log::info!("cd: {} released to the host", self.name);
        }
    }

    /// The drive, opened again if [`Self::release`] let it go.
    fn device<'a>(
        &self,
        slot: &'a mut Option<Box<dyn CdDevice>>,
    ) -> Result<&'a mut Box<dyn CdDevice>> {
        if slot.is_none() {
            let mut device = (self.opener)()?;
            let toc = device
                .read_toc()
                .with_context(|| format!("{}: reading the disc's table of contents", self.name))?;
            ensure!(
                toc == self.toc,
                "{}: the disc has changed since it went in; put the new one in from \
                 the CD Drive menu",
                self.name
            );
            log::info!("cd: {} opened again", self.name);
            *slot = Some(device);
        }
        Ok(slot.as_mut().expect("just filled"))
    }

    /// The drive's name, as it was opened.
    pub(crate) fn name(&self) -> &str {
        &self.name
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
    pub(crate) fn read_payload(&mut self, sector: u32, buf: &mut [u8]) -> Result<()> {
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
        let data = match self.cached(span) {
            Some(data) => data,
            None => {
                let mut slot = lock(&self.shared.device);
                let device = self.device(&mut slot)?;
                // The worker may have fetched it while this waited.
                match self.cached(span) {
                    Some(data) => data,
                    None => match read_span(&mut **device, span) {
                        Ok(data) => {
                            lock(&self.shared.cache).insert(span, Arc::clone(&data));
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

/// Fail unless `found` is the layout a save state recorded for the disc it
/// is resuming: a host drive is reopened by name, and whatever disc is in
/// it now must be the same one.
pub(crate) fn check_same_disc(
    name: &str,
    saved: (&[CdTrack], u32),
    found: (&[CdTrack], u32),
) -> Result<()> {
    if saved != found {
        bail!(
            "the disc in {name} is not the one the state was saved with \
             (it had {} tracks and {} sectors, this one has {} and {})",
            saved.0.len(),
            saved.1,
            found.0.len(),
            found.1
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A disc in memory: each sector's bytes are its LBA's low byte, then
    /// its area's tag, repeated.
    struct FakeDrive {
        toc: Toc,
        refuse_mode2: bool,
        bad_sector: Option<u32>,
        reads: Arc<AtomicUsize>,
    }

    fn fill(lba: u32, area: Area, out: &mut [u8]) {
        let tag = match area {
            Area::Cooked => 0x10,
            Area::Mode2 => 0x20,
            Area::Audio => 0x30,
        };
        for (i, byte) in out.iter_mut().enumerate() {
            *byte = if i % 2 == 0 { lba as u8 } else { tag };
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
                fill(lba + i as u32, area, sector);
            }
            Ok(())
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
                refuse_mode2: false,
                bad_sector: None,
                reads: Arc::clone(&reads),
            },
            reads,
        )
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
        let (mut cd, tracks, _) =
            HostCd::with_device("fake", Box::new(fake), no_reopen(), false).unwrap();
        assert_eq!((tracks[0].start_sector, tracks[0].sector_count), (10, 30));
        let mut buf = [0u8; DATA_SECTOR_BYTES];
        cd.read_payload(3, &mut buf).unwrap();
        assert_eq!(buf[0], 3);
    }

    #[test]
    fn reads_come_back_by_sector_and_area() {
        let (fake, reads) = drive(mixed_toc());
        let (mut cd, _, _) =
            HostCd::with_device("fake", Box::new(fake), no_reopen(), false).unwrap();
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
        // 0..40 is three runs (0-15, 16-31, 32-39); the audio 40-47,
        // 48-63, 64-69, 70-79, 80-95, 96-99 six more.
        assert_eq!(reads.load(Ordering::SeqCst), 9);
        // Wrong-sized buffers and sectors off the disc are refused.
        assert!(cd.read_payload(0, &mut audio).is_err());
        assert!(cd.read_payload(100, &mut audio).is_err());
        assert_eq!(reads.load(Ordering::SeqCst), 9);
    }

    #[test]
    fn one_bad_sector_costs_only_itself() {
        let (mut fake, _) = drive(mixed_toc());
        fake.bad_sector = Some(5);
        let (mut cd, _, _) =
            HostCd::with_device("fake", Box::new(fake), no_reopen(), false).unwrap();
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
        let (mut cd, tracks, _) =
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
        let (mut cd, _, _) =
            HostCd::with_device("fake", Box::new(fake), no_reopen(), true).unwrap();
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
        let next_toc = Arc::new(Mutex::new(mixed_toc()));
        let reopened = Arc::clone(&next_toc);
        let opener: Box<Opener> = Box::new(move || {
            let (fake, _) = drive(lock(&reopened).clone());
            Ok(Box::new(fake) as Box<dyn CdDevice>)
        });
        let (mut cd, _, _) = HostCd::with_device("fake", Box::new(fake), opener, false).unwrap();
        let mut data = [0u8; DATA_SECTOR_BYTES];
        cd.read_payload(1, &mut data).unwrap();
        cd.release();
        assert!(lock(&cd.shared.device).is_none());
        cd.read_payload(2, &mut data).unwrap();
        assert_eq!(data[0], 2, "the same disc reads again");
        cd.release();
        lock(&next_toc).leadout = 90;
        let error = cd.read_payload(3, &mut data).unwrap_err();
        assert!(format!("{error:#}").contains("the disc has changed"));
    }

    #[test]
    fn a_host_disc_serves_every_cd_image_read() {
        let (fake, _) = drive(mixed_toc());
        let (cd, tracks, total) =
            HostCd::with_device("fake", Box::new(fake), no_reopen(), false).unwrap();
        let mut image = super::super::CdImage {
            tracks,
            total_sectors: total,
            backend: super::super::Backend::Host(Box::new(cd)),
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

    #[test]
    fn a_state_resumes_only_on_the_same_disc() {
        let track = |count| CdTrack {
            number: 1,
            kind: TrackKind::Mode1_2048,
            start_sector: 0,
            sector_count: count,
        };
        let saved = [track(100)];
        assert!(check_same_disc("D:", (&saved, 100), (&saved, 100)).is_ok());
        let other = [track(90)];
        let error = check_same_disc("D:", (&saved, 100), (&other, 90)).unwrap_err();
        assert!(error
            .to_string()
            .contains("not the one the state was saved with"));
    }
}
