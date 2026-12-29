// SPDX-License-Identifier: GPL-3.0-or-later

//! Where a disc image's bytes come from.
//!
//! On a desktop host an image is files, and every backend in the parent
//! module reads them synchronously, a sector at a time, as the drive gets
//! to them. A browser has the same random access to a file the visitor
//! picked, but only asynchronously: nothing the emulated machine can wait
//! for in the middle of a frame. [`PagedMedia`] bridges the two. The
//! frontend names the files it can read and their lengths, and hands over
//! 64 KiB blocks as they are asked for; [`MediaFile`] reads through the
//! blocks it has and, where one is missing, notes which and fails with
//! `WouldBlock`. A bounded least-recently-used cache keeps the blocks, so
//! a 700 MB disc costs a few megabytes of memory however long it plays.
//!
//! The frontend's side of the bargain:
//!
//! - Opening an image reads its headers, so [`super::CdImage::load`] in a
//!   [`PagedMedia::scope`] may fail for want of blocks. While
//!   [`PagedMedia::is_waiting`] says so, fetch what
//!   [`PagedMedia::take_requests`] lists, [`PagedMedia::supply`] it, and
//!   load again.
//! - Before stepping a frame, ask the machine whether the sectors that
//!   frame can reach are in ([`crate::bus::Bus::cd_media_ready`], which
//!   also asks for what lies ahead). If they are not, do not step: the
//!   guest's clock stands still while the host fetches, so what the guest
//!   sees does not depend on how fast the host's storage is.

use std::any::Any;
use std::collections::{BTreeSet, HashMap};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

/// The unit blocks are asked for, supplied and evicted in: 27 or 32
/// sectors, a fifth to two fifths of a second of disc.
pub const BLOCK_BYTES: usize = 64 * 1024;

/// Blocks held at once, over every file of the set: 16 MiB, several times
/// the drive's read-ahead, so what was fetched for it is still there when
/// the drive arrives, and a guest looping over a level's data finds it.
const MAX_BLOCKS: usize = 256;

/// The longest run of blocks one request covers.
const MAX_REQUEST_BLOCKS: u64 = 16;

/// The largest cue sheet read from paged media. A cue sheet for a full
/// disc is a few kilobytes; a disc image mistaken for one is not paged in
/// whole to find that out.
const MAX_CUE_BYTES: u64 = 1024 * 1024;

/// Bytes a [`PagedMedia`] wants from one of its files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaRequest {
    /// The id [`PagedMedia::add_file`] gave the file.
    pub file: u32,
    pub offset: u64,
    pub len: usize,
}

/// A set of files whose bytes the frontend supplies in blocks.
///
/// A handle: clones share the set, and an open image holds one.
#[derive(Clone, Default)]
pub struct PagedMedia(Arc<Mutex<Shelf>>);

#[derive(Default)]
struct Shelf {
    files: Vec<PagedEntry>,
    blocks: HashMap<BlockId, Block>,
    /// Blocks a read or a read-ahead found missing, not yet handed to the
    /// frontend.
    wanted: BTreeSet<BlockId>,
    /// Blocks the frontend is fetching.
    asked: BTreeSet<BlockId>,
    /// Counts uses, to age blocks by.
    clock: u64,
}

/// A file's id and the index of a block in it.
type BlockId = (u32, u64);

struct PagedEntry {
    /// The components of its path.
    path: Vec<String>,
    len: u64,
    /// See [`Pager::keep`].
    kept: Option<Box<dyn Any + Send>>,
}

struct Block {
    bytes: Box<[u8]>,
    used: u64,
}

thread_local! {
    static CURRENT: std::cell::RefCell<Option<PagedMedia>> = const { std::cell::RefCell::new(None) };
}

impl PagedMedia {
    /// Add a file the frontend can read, `len` bytes long, and return the
    /// id its blocks are asked for and supplied by. `name` may have
    /// directories, separated by `/`, and needs them where files in
    /// different ones share a name (see [`Self::scope`]). Of two with one
    /// path the newer is found, and an image already open keeps the one it
    /// opened.
    pub fn add_file(&self, name: &str, len: u64) -> u32 {
        let mut shelf = self.shelf();
        shelf.files.push(PagedEntry {
            path: components(name).into_iter().map(str::to_string).collect(),
            len,
            kept: None,
        });
        (shelf.files.len() - 1) as u32
    }

    /// Run `operation` with every disc image it opens -- by loading one, or
    /// by restoring a machine state that names one -- read from this set.
    ///
    /// A path finds the file whose own path agrees with it for the most
    /// components from the end, and the last one has to: a cue sheet's
    /// `FILE "disc\track01.bin"` and the path a save state recorded on
    /// another machine both find `track01.bin`, but of `a/track.bin` and
    /// `b/track.bin` only the one in the right directory will do. Letter case
    /// is a tie-break, not a requirement, as it is on the file systems most
    /// cue sheets were written on. A path that matches no file of the set, or
    /// several equally well, is an error rather than a host path to try.
    ///
    /// The scope is confined to this thread and ends even on panic.
    pub fn scope<T>(&self, operation: impl FnOnce() -> T) -> T {
        struct Restore(Option<PagedMedia>);
        impl Drop for Restore {
            fn drop(&mut self) {
                CURRENT.with(|slot| *slot.borrow_mut() = self.0.take());
            }
        }
        let _restore = Restore(CURRENT.with(|slot| slot.replace(Some(self.clone()))));
        operation()
    }

    /// Whether a block has been found missing and not supplied yet.
    pub fn is_waiting(&self) -> bool {
        let shelf = self.shelf();
        !shelf.wanted.is_empty() || !shelf.asked.is_empty()
    }

    /// The blocks found missing since the last call, neighbours joined into
    /// one request. Each is listed once: the frontend is expected to
    /// [`supply`](Self::supply) it.
    pub fn take_requests(&self) -> Vec<MediaRequest> {
        let mut shelf = self.shelf();
        let wanted = std::mem::take(&mut shelf.wanted);
        let mut requests: Vec<MediaRequest> = Vec::new();
        for &(file, block) in &wanted {
            let offset = block * BLOCK_BYTES as u64;
            let len = shelf.block_len(file, block);
            match requests.last_mut() {
                Some(last)
                    if last.file == file
                        && last.offset + last.len as u64 == offset
                        && (last.len as u64) < MAX_REQUEST_BLOCKS * BLOCK_BYTES as u64 =>
                {
                    last.len += len;
                }
                _ => requests.push(MediaRequest { file, offset, len }),
            }
        }
        shelf.asked.extend(wanted);
        requests
    }

    /// Hand over the bytes of a request. Blocks past the cache's size push
    /// out the ones longest unused. Fails, taking nothing, when the bytes
    /// are not whole blocks of the file.
    pub fn supply(&self, file: u32, offset: u64, bytes: &[u8]) -> io::Result<()> {
        let mut shelf = self.shelf();
        let first = offset / BLOCK_BYTES as u64;
        let count = bytes.len().div_ceil(BLOCK_BYTES) as u64;
        let whole_blocks = offset.is_multiple_of(BLOCK_BYTES as u64)
            && count > 0
            && (first..first + count)
                .map(|block| shelf.block_len(file, block))
                .sum::<usize>()
                == bytes.len();
        if !whole_blocks {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "{} bytes at {offset} are not whole blocks of media file {file}",
                    bytes.len()
                ),
            ));
        }
        for (block, bytes) in (first..).zip(bytes.chunks(BLOCK_BYTES)) {
            let id = (file, block);
            shelf.wanted.remove(&id);
            shelf.asked.remove(&id);
            shelf.clock += 1;
            let used = shelf.clock;
            shelf.blocks.insert(
                id,
                Block {
                    bytes: bytes.into(),
                    used,
                },
            );
        }
        while shelf.blocks.len() > MAX_BLOCKS {
            let oldest = shelf
                .blocks
                .iter()
                .min_by_key(|(_, block)| block.used)
                .map(|(&id, _)| id);
            if let Some(id) = oldest {
                shelf.blocks.remove(&id);
            }
        }
        Ok(())
    }

    /// Bytes held in the block cache.
    pub fn cached_bytes(&self) -> usize {
        self.shelf().blocks.values().map(|b| b.bytes.len()).sum()
    }

    fn shelf(&self) -> MutexGuard<'_, Shelf> {
        // Nothing below leaves the shelf half-changed, so one a panic
        // unwound through is still good.
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The file `path` finds, by the rules of [`Self::scope`], and how well
    /// it matches.
    fn find(&self, path: &Path) -> io::Result<(PagedFile, Match)> {
        let path = path.to_string_lossy();
        let wanted = components(&path);
        let shelf = self.shelf();
        let candidates = || {
            let matches = shelf
                .files
                .iter()
                .map(|file| Match::of(&file.path, &wanted));
            matches
                .enumerate()
                .filter(|(_, found)| found.components > 0)
        };
        // Of equals the last, which is the newest.
        let (id, best) = candidates()
            .max_by_key(|&(_, found)| found)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "not among the files supplied for the disc",
                )
            })?;
        if candidates()
            .any(|(other, found)| found == best && shelf.files[other].path != shelf.files[id].path)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "several of the files supplied for the disc have that name",
            ));
        }
        let file = PagedFile {
            media: self.clone(),
            id: id as u32,
            len: shelf.files[id].len,
            pos: 0,
        };
        Ok((file, best))
    }
}

/// How well a file's path agrees with the one looked for.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Match {
    /// Components in common, from the end, whatever their letter case.
    components: usize,
    /// How many of those are the same to the letter.
    exact: usize,
}

impl Match {
    fn of(file: &[String], wanted: &[&str]) -> Self {
        let common = || {
            let pairs = file.iter().rev().zip(wanted.iter().rev());
            pairs.take_while(|(a, b)| a.eq_ignore_ascii_case(b))
        };
        Self {
            components: common().count(),
            exact: common().filter(|(a, b)| a == b).count(),
        }
    }
}

/// The components of a path in either separator convention.
fn components(path: &str) -> Vec<&str> {
    let mut names = Vec::new();
    for name in path.split(['/', '\\']) {
        match name {
            "" | "." => {}
            ".." => {
                names.pop();
            }
            name => names.push(name),
        }
    }
    names
}

impl Shelf {
    /// Length of a block: whole, but for the file's last. Zero past its end.
    fn block_len(&self, file: u32, block: u64) -> usize {
        let len = self.files.get(file as usize).map_or(0, |file| file.len);
        len.saturating_sub(block.saturating_mul(BLOCK_BYTES as u64))
            .min(BLOCK_BYTES as u64) as usize
    }

    /// Mark the blocks under `len` bytes at `offset` used, and want those
    /// that are missing. True when none is. The range is cut at the end of
    /// the file.
    fn request(&mut self, file: u32, offset: u64, len: u64) -> bool {
        let file_len = self.files.get(file as usize).map_or(0, |file| file.len);
        let end = offset.saturating_add(len).min(file_len);
        if offset >= end {
            return true;
        }
        self.clock += 1;
        let mut ready = true;
        for block in offset / BLOCK_BYTES as u64..=(end - 1) / BLOCK_BYTES as u64 {
            let id = (file, block);
            if let Some(held) = self.blocks.get_mut(&id) {
                held.used = self.clock;
            } else {
                ready = false;
                if !self.asked.contains(&id) {
                    self.wanted.insert(id);
                }
            }
        }
        ready
    }

    /// Copy what is held of `buf.len()` bytes at `offset`, up to the first
    /// missing block, and return how much that was.
    fn copy(&mut self, file: u32, offset: u64, buf: &mut [u8]) -> usize {
        self.request(file, offset, buf.len() as u64);
        let mut done = 0;
        while done < buf.len() {
            let at = offset + done as u64;
            let Some(block) = self.blocks.get(&(file, at / BLOCK_BYTES as u64)) else {
                break;
            };
            let from = (at % BLOCK_BYTES as u64) as usize;
            let n = block.bytes.len().saturating_sub(from).min(buf.len() - done);
            if n == 0 {
                break;
            }
            buf[done..done + n].copy_from_slice(&block.bytes[from..from + n]);
            done += n;
        }
        done
    }
}

/// A file of a disc image: a host file, or one of a [`PagedMedia`] set.
pub(super) enum MediaFile {
    Host(File),
    Paged(PagedFile),
}

pub(super) struct PagedFile {
    media: PagedMedia,
    id: u32,
    len: u64,
    pos: u64,
}

impl std::fmt::Debug for MediaFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MediaFile::Host(file) => file.fmt(f),
            MediaFile::Paged(file) => f
                .debug_struct("PagedFile")
                .field("id", &file.id)
                .field("len", &file.len)
                .finish_non_exhaustive(),
        }
    }
}

/// The paged set in scope, if any.
fn current() -> Option<PagedMedia> {
    CURRENT.with(|slot| slot.borrow().clone())
}

impl MediaFile {
    pub(super) fn open(path: &Path) -> io::Result<Self> {
        match current() {
            Some(media) => media.find(path).map(|(file, _)| Self::Paged(file)),
            None => File::open(path).map(Self::Host),
        }
    }

    pub(super) fn len(&self) -> io::Result<u64> {
        match self {
            Self::Host(file) => Ok(file.metadata()?.len()),
            Self::Paged(file) => Ok(file.len),
        }
    }

    /// Have `len` bytes at `offset` ready to read, as far as they lie
    /// inside the file. True when they are, which a host file's always are;
    /// otherwise the missing blocks are now wanted.
    pub(super) fn request(&self, offset: u64, len: u64) -> bool {
        self.pager().is_none_or(|pager| pager.request(offset, len))
    }

    /// A handle to ask for this file's blocks by, for a backend that gives
    /// the file itself to a decoder. `None` for a host file, which is
    /// always ready.
    pub(super) fn pager(&self) -> Option<Pager> {
        match self {
            Self::Host(_) => None,
            Self::Paged(file) => Some(Pager {
                media: file.media.clone(),
                id: file.id,
            }),
        }
    }
}

/// See [`MediaFile::pager`].
pub(super) struct Pager {
    media: PagedMedia,
    id: u32,
}

impl Pager {
    /// As [`MediaFile::request`].
    pub(super) fn request(&self, offset: u64, len: u64) -> bool {
        self.media.shelf().request(self.id, offset, len)
    }

    /// Keep something worked out about the file with it, for as long as
    /// the set lasts. A load that runs out of blocks starts over once they
    /// are there, so a backend that has to go through a whole file keeps
    /// how far it got.
    #[cfg_attr(not(feature = "cd-mp3"), allow(dead_code))]
    pub(super) fn keep<T: Any + Send>(&self, value: T) {
        if let Some(file) = self.media.shelf().files.get_mut(self.id as usize) {
            file.kept = Some(Box::new(value));
        }
    }

    /// Take back what [`Self::keep`] kept.
    #[cfg_attr(not(feature = "cd-mp3"), allow(dead_code))]
    pub(super) fn take_kept<T: Any + Send>(&self) -> Option<T> {
        let mut shelf = self.media.shelf();
        let kept = shelf.files.get_mut(self.id as usize)?.kept.take()?;
        kept.downcast().ok().map(|value| *value)
    }
}

impl Read for MediaFile {
    /// A paged read gives as much as is held from the current position on:
    /// a caller that buffers past what it needs is not refused for the sake
    /// of the excess.
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Host(file) => file.read(buf),
            Self::Paged(file) => {
                let left = file.len.saturating_sub(file.pos);
                let want = left.min(buf.len() as u64) as usize;
                if want == 0 {
                    return Ok(0);
                }
                let done = file.media.shelf().copy(file.id, file.pos, &mut buf[..want]);
                if done == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "disc data not fetched yet",
                    ));
                }
                file.pos += done as u64;
                Ok(done)
            }
        }
    }
}

impl Seek for MediaFile {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        match self {
            Self::Host(file) => file.seek(to),
            Self::Paged(file) => {
                let pos = match to {
                    SeekFrom::Start(offset) => Some(offset),
                    SeekFrom::End(delta) => file.len.checked_add_signed(delta),
                    SeekFrom::Current(delta) => file.pos.checked_add_signed(delta),
                };
                file.pos = pos.ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "seek before the file's start")
                })?;
                Ok(file.pos)
            }
        }
    }
}

/// Whether disc images are being read from a [`PagedMedia`] set.
pub(super) fn is_paged() -> bool {
    CURRENT.with(|slot| slot.borrow().is_some())
}

/// Whether `path` names a file of the set in scope, or of the host.
pub(super) fn is_file(path: &Path) -> bool {
    match current() {
        Some(media) => media.find(path).is_ok(),
        None => path.is_file(),
    }
}

/// The first of `paths` that would open a file of the set in scope which is
/// really another of them. That happens when files in different directories
/// share a name and not all of them were supplied.
pub(super) fn mistaken_path(paths: &[PathBuf]) -> Option<&Path> {
    let media = current()?;
    let same = |a: &Path, b: &Path| {
        let (a, b) = (a.to_string_lossy(), b.to_string_lossy());
        let (a, b) = (components(&a), components(&b));
        a.len() == b.len() && a.iter().zip(&b).all(|(a, b)| a.eq_ignore_ascii_case(b))
    };
    let mut taken: HashMap<u32, (&Path, Match)> = HashMap::new();
    for path in paths {
        let Ok((file, found)) = media.find(path) else {
            continue; // opening it says what is wrong
        };
        match taken.get(&file.id) {
            Some((other, _)) if same(other, path) => {}
            Some((other, better)) if *better < found => return Some(other),
            Some(_) => return Some(path),
            None => {
                taken.insert(file.id, (path, found));
            }
        }
    }
    None
}

/// Read the cue sheet at `path`.
pub(super) fn read_cue(path: &Path) -> io::Result<String> {
    let mut file = MediaFile::open(path)?;
    if is_paged() && file.len()? > MAX_CUE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "too large to be a cue sheet",
        ));
    }
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    Ok(text)
}

#[cfg(test)]
pub(crate) mod testing {
    use super::super::CdImage;
    use super::*;

    /// The frontend's end: the files a page holds, read when asked.
    pub(crate) struct Page {
        pub(crate) media: PagedMedia,
        files: Vec<Vec<u8>>,
        pub(crate) fetched: usize,
    }

    impl Page {
        pub(crate) fn new(files: &[(&str, &[u8])]) -> Self {
            let media = PagedMedia::default();
            for (id, (name, bytes)) in files.iter().enumerate() {
                assert_eq!(media.add_file(name, bytes.len() as u64), id as u32);
            }
            Self {
                media,
                files: files.iter().map(|(_, bytes)| bytes.to_vec()).collect(),
                fetched: 0,
            }
        }

        pub(crate) fn fetch(&mut self) {
            for request in self.media.take_requests() {
                let start = request.offset as usize;
                let bytes = &self.files[request.file as usize][start..start + request.len];
                self.media
                    .supply(request.file, request.offset, bytes)
                    .unwrap();
                self.fetched += request.len;
            }
        }

        /// Empty the cache, as if the drive had long been elsewhere.
        pub(crate) fn forget(&self) {
            self.media.shelf().blocks.clear();
        }

        pub(crate) fn load(&mut self, name: &str) -> anyhow::Result<CdImage> {
            for _ in 0..64 {
                let image = self.media.scope(|| CdImage::load(Path::new(name)));
                if image.is_ok() || !self.media.is_waiting() {
                    return image;
                }
                self.fetch();
            }
            panic!("{name}: still asking for blocks after 64 rounds");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{CdImage, DATA_SECTOR_BYTES, RAW_SECTOR_BYTES};
    use super::testing::Page;
    use super::*;

    fn numbered_iso(sectors: u32) -> Vec<u8> {
        let mut iso = vec![0u8; sectors as usize * DATA_SECTOR_BYTES];
        for (n, sector) in iso.chunks_exact_mut(DATA_SECTOR_BYTES).enumerate() {
            sector[..4].copy_from_slice(&(n as u32).to_be_bytes());
            sector[DATA_SECTOR_BYTES - 4..].copy_from_slice(&(!(n as u32)).to_be_bytes());
        }
        iso
    }

    fn data_sector(image: &mut CdImage, sector: u32) -> anyhow::Result<[u8; DATA_SECTOR_BYTES]> {
        let mut buf = [0u8; DATA_SECTOR_BYTES];
        image.read_data_sector(sector, &mut buf)?;
        Ok(buf)
    }

    #[test]
    fn a_sector_is_read_once_its_block_is_supplied_and_only_that_block_is_fetched() {
        let iso = numbered_iso(4096);
        let mut page = Page::new(&[("game.iso", &iso)]);
        let mut image = page.load("game.iso").unwrap();
        assert_eq!(image.total_sectors(), 4096);
        assert_eq!(page.fetched, 0, "a bare image is laid out from its length");

        assert!(data_sector(&mut image, 3000).is_err());
        assert!(!image.request(3000, 1));
        page.fetch();
        assert!(image.request(3000, 1));
        assert_eq!(
            data_sector(&mut image, 3000).unwrap()[..4],
            3000u32.to_be_bytes()
        );
        assert_eq!(page.fetched, BLOCK_BYTES);
    }

    #[test]
    fn a_request_lists_every_missing_block_of_the_range_once_and_joined() {
        let iso = numbered_iso(4096);
        let mut page = Page::new(&[("game.iso", &iso)]);
        let image = page.load("game.iso").unwrap();
        // 32 cooked sectors to a block: sectors 40..104 lie in blocks 1..=3.
        assert!(!image.request(40, 64));
        assert_eq!(
            page.media.take_requests(),
            [MediaRequest {
                file: 0,
                offset: BLOCK_BYTES as u64,
                len: 3 * BLOCK_BYTES,
            }]
        );
        // Being fetched is not a reason to ask again.
        assert!(!image.request(40, 64));
        assert!(page.media.take_requests().is_empty());
        assert!(page.media.is_waiting());
        page.media
            .supply(
                0,
                BLOCK_BYTES as u64,
                &iso[BLOCK_BYTES..BLOCK_BYTES + 3 * BLOCK_BYTES],
            )
            .unwrap();
        assert!(!page.media.is_waiting());
        assert!(image.request(40, 64));
        // Past the end of the disc there is nothing to wait for.
        assert!(image.request(4096, 512));
    }

    #[test]
    fn the_cache_is_bounded_and_drops_the_blocks_longest_unused() {
        let blocks = MAX_BLOCKS as u32 + 8;
        let iso = numbered_iso(blocks * 32);
        let mut page = Page::new(&[("game.iso", &iso)]);
        let image = page.load("game.iso").unwrap();
        for block in 0..blocks {
            image.request(block * 32, 1);
            page.fetch();
            // Sector 0 stays in use throughout.
            assert!(image.request(0, 1));
        }
        assert_eq!(page.media.cached_bytes(), MAX_BLOCKS * BLOCK_BYTES);
        assert!(image.request(0, 1));
        assert!(image.request((blocks - 1) * 32, 1));
        assert!(!image.request(32, 1), "block 1 was the longest unused");
    }

    #[test]
    fn a_supply_that_is_not_whole_blocks_is_refused() {
        let media = PagedMedia::default();
        let id = media.add_file("a.iso", BLOCK_BYTES as u64 + 10);
        assert!(media.supply(id, 1, &[0; 9]).is_err());
        assert!(media.supply(id, 0, &[0; 9]).is_err());
        assert!(media.supply(id, 0, &[]).is_err());
        assert!(media.supply(id, BLOCK_BYTES as u64, &[0; 11]).is_err());
        assert!(media.supply(id + 1, 0, &[0; 10]).is_err());
        assert_eq!(media.cached_bytes(), 0);
        media.supply(id, BLOCK_BYTES as u64, &[0; 10]).unwrap();
        media.supply(id, 0, &vec![0; BLOCK_BYTES + 10]).unwrap();
        assert_eq!(media.cached_bytes(), BLOCK_BYTES + 10);
    }

    /// A cue sheet with a data BIN, a WAV track and a `.sub`-less layout,
    /// named the way sheets written elsewhere name them.
    #[test]
    fn a_cue_sheet_finds_its_files_by_name_in_any_directory_and_case() {
        let mut bin = Vec::new();
        for n in 0..200u32 {
            let mut raw = [0u8; RAW_SECTOR_BYTES];
            raw[16..20].copy_from_slice(&n.to_be_bytes());
            bin.extend_from_slice(&raw);
        }
        let mut wav = std::io::Cursor::new(Vec::new());
        {
            let spec = hound::WavSpec {
                channels: 2,
                sample_rate: 44_100,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            };
            let mut writer = hound::WavWriter::new(&mut wav, spec).unwrap();
            for n in 0..588 * 150i32 {
                writer.write_sample((n % 20_000) as i16).unwrap();
                writer.write_sample((-(n % 20_000)) as i16).unwrap();
            }
            writer.finalize().unwrap();
        }
        let wav = wav.into_inner();
        let cue = "FILE \"rips\\Data.BIN\" BINARY\n  TRACK 01 MODE1/2352\n    INDEX 01 00:00:00\n\
                   FILE \"music/Two.wav\" WAVE\n  TRACK 02 AUDIO\n    INDEX 01 00:00:00\n";
        let mut page = Page::new(&[
            ("game.cue", cue.as_bytes()),
            ("data.bin", &bin),
            ("two.WAV", &wav),
        ]);
        let mut image = page.load("game.cue").unwrap();
        assert_eq!(image.total_sectors(), 350);

        while !image.request(150, 1) {
            page.fetch();
        }
        assert_eq!(
            data_sector(&mut image, 150).unwrap()[..4],
            150u32.to_be_bytes()
        );
        // The last audio sector: 149 into the WAV. What `request` asks for
        // is all the decoder needs.
        let mut audio = [0u8; RAW_SECTOR_BYTES];
        while !image.request(349, 1) {
            assert!(image.read_audio_sector(349, &mut audio).is_err());
            page.fetch();
        }
        image.read_audio_sector(349, &mut audio).unwrap();
        let first = (149 * 588 % 20_000) as i16;
        assert_eq!(audio[..2], first.to_le_bytes());
        assert_eq!(audio[2..4], (-first).to_le_bytes());
    }

    /// Files in different directories may share a name, in a ZIP as on a
    /// disk. Each must be read from its own, and never one for the other.
    #[test]
    fn files_that_share_a_name_are_told_apart_by_directory() {
        let track = |marker: u8| vec![marker; 2 * RAW_SECTOR_BYTES];
        let (one, two) = (track(1), track(2));
        let sheet = |first: &str, second: &str| {
            let track = |n, name| {
                format!("FILE \"{name}\" BINARY\n  TRACK 0{n} AUDIO\n    INDEX 01 00:00:00\n")
            };
            track(1, first) + &track(2, second)
        };
        let load = |cue: &str, files: &[(&str, &[u8])]| {
            let mut all = vec![("Game/game.cue", cue.as_bytes())];
            all.extend_from_slice(files);
            let mut page = Page::new(&all);
            let mut image = page.load("Game/game.cue").map_err(|e| format!("{e:#}"))?;
            let mut markers = Vec::new();
            for sector in [0, 2] {
                let mut raw = [0u8; RAW_SECTOR_BYTES];
                while !image.request(sector, 1) {
                    page.fetch();
                }
                image.read_audio_sector(sector, &mut raw).unwrap();
                markers.push(raw[0]);
            }
            Ok::<_, String>(markers)
        };
        let (data, extra) = ("Game/data/track.bin", "Game/extra/track.bin");
        let cue = sheet("data\\track.bin", "extra/TRACK.bin");
        for files in [
            [(data, &one[..]), (extra, &two)],
            [(extra, &two), (data, &one)],
        ] {
            assert_eq!(load(&cue, &files).unwrap(), [1, 2]);
        }
        // Beside the sheet is as good a place as any other.
        let beside = [("Game/track.bin", &one[..]), (extra, &two)];
        let cue_beside = sheet("track.bin", "./audio/../extra/track.bin");
        assert_eq!(load(&cue_beside, &beside).unwrap(), [1, 2]);
        // A sheet may also list one file twice.
        let cue_twice = sheet("data/track.bin", "data/track.bin");
        assert_eq!(load(&cue_twice, &[(data, &one)]).unwrap(), [1, 1]);

        // With one missing the other does not stand in for it, whichever
        // the sheet lists first.
        for (first, second) in [("data", "extra"), ("extra", "data")] {
            let cue = sheet(
                &format!("{first}/track.bin"),
                &format!("{second}/track.bin"),
            );
            let error = load(&cue, &[(extra, &two)]).unwrap_err();
            assert!(
                error.ends_with("data/track.bin: not among the files supplied for the disc"),
                "{error}"
            );
        }
        // Nor is there a guess when the sheet does not say which.
        let error = load(&sheet("track.bin", "x.bin"), &[(data, &one), (extra, &two)]);
        assert!(error.unwrap_err().contains("several of the files"));
    }

    #[test]
    fn a_file_the_page_does_not_have_is_named_not_waited_for() {
        let cue = "FILE \"other.bin\" BINARY\n  TRACK 01 MODE1/2352\n    INDEX 01 00:00:00\n";
        let mut page = Page::new(&[("game.cue", cue.as_bytes())]);
        let error = format!("{:#}", page.load("game.cue").unwrap_err());
        assert!(error.contains("other.bin"), "{error}");
        assert!(!page.media.is_waiting());

        // The page tells the visitor which file to add, from these words.
        for (name, format) in [("a.bin", "BINARY"), ("b.wav", "WAVE"), ("c.mp3", "MP3")] {
            let cue =
                format!("FILE \"{name}\" {format}\n  TRACK 01 AUDIO\n    INDEX 01 00:00:00\n");
            let mut page = Page::new(&[("game.cue", cue.as_bytes())]);
            let error = format!("{:#}", page.load("game.cue").unwrap_err());
            assert!(
                error.ends_with(&format!(
                    "opening CD image {name}: not among the files supplied for the disc"
                )),
                "{error}"
            );
        }

        let big = vec![b' '; MAX_CUE_BYTES as usize + 1];
        let mut page = Page::new(&[("disc.bin", &big)]);
        let error = format!("{:#}", page.load("disc.bin").unwrap_err());
        assert!(error.contains("too large to be a cue sheet"), "{error}");
        assert_eq!(page.fetched, 0);
    }

    /// A machine state records the paths of the machine that saved it. The
    /// set answers for them by file name, and the disc carries on from
    /// where its blocks are.
    #[test]
    fn a_restored_disc_reopens_from_the_set_in_scope() {
        let iso = numbered_iso(256);
        let mut page = Page::new(&[("game.iso", &iso)]);
        let image = page.load("/home/someone/discs/game.iso").unwrap();
        assert_eq!(
            image.source_paths(),
            [PathBuf::from("/home/someone/discs/game.iso")]
        );
        let state = bincode::serialize(&image).unwrap();
        drop(image);

        let mut restored: CdImage = page.media.scope(|| bincode::deserialize(&state).unwrap());
        while !restored.request(200, 1) {
            page.fetch();
        }
        assert_eq!(
            data_sector(&mut restored, 200).unwrap()[..4],
            200u32.to_be_bytes()
        );
        assert!(
            PagedMedia::default()
                .scope(|| bincode::deserialize::<CdImage>(&state))
                .is_err(),
            "a page without the disc cannot resume it"
        );
    }
}
