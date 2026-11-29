// SPDX-License-Identifier: GPL-3.0-or-later

//! The functional-Zorro-board boundary.
//!
//! A [`ZorroDevice`] is an expansion board that *does something* beyond
//! presenting RAM: it answers register reads/writes in its configured window,
//! advances on the colour clock, may assert an interrupt line, and may bus-
//! master DMA into Amiga memory. The in-tree A2091 SCSI controller and CDTV
//! DMAC implement it, and the WASM plugin host (`src/wasmboard.rs`) implements
//! it over a guest module so functional boards can be authored out of tree.
//!
//! [`DeviceHost`] is the narrow host-services view a device is handed on every
//! call. Today it exposes guest memory for DMA; capability hooks (CD audio,
//! networking) are added alongside the devices that need them. It also owns the
//! single DMA address decode (chip / slow / motherboard / accelerator /
//! Zorro-board RAM) that the A2091 and CDTV bus masters previously each
//! open-coded. Zorro II masters only drive the low 24 bits; a Zorro III master
//! like the A4091 reaches the 32-bit motherboard and accelerator banks too.

use crate::chipset::paula::{CdAudioRing, MhiAudioRing, ToccataAudioRing};
use crate::memory::{Memory, ACCEL_RAM_BASE, SLOW_RAM_BASE};

/// Read a big-endian word when both lanes select the same bank.
pub(crate) fn dma_read_word(mem: &Memory, addr: u32) -> Option<u16> {
    let word = dma_ram_bytes(mem, addr, 2)?;
    Some(u16::from_be_bytes([word[0], word[1]]))
}

pub(crate) fn dma_write_word(mem: &mut Memory, addr: u32, w: u16) -> bool {
    let Some(word) = dma_ram_bytes_mut(mem, addr, 2) else {
        return false;
    };
    word.copy_from_slice(&w.to_be_bytes());
    true
}

/// Which RAM bank a DMA range resolved to (see [`dma_ram_range`]).
#[derive(Clone, Copy)]
enum DmaBank {
    Chip,
    Slow,
    Motherboard,
    Accelerator,
    Zorro(usize),
}

/// The bank and offset holding the whole DMA range `[addr, addr + len)`, or
/// `None` when no single RAM bank holds all of it (it straddles two banks,
/// or touches unmapped space). All DMA access sizes share this decode.
///
/// Those accesses wrap at the top of the 32-bit address space, so a range
/// that runs past it is no single bank's either, even where a board's
/// window (one a guest configured at the very top) reaches beyond it. The
/// bounds are worked in `u64` so this also holds on 32-bit hosts.
fn dma_ram_range(mem: &Memory, addr: u32, len: usize) -> Option<(DmaBank, usize)> {
    let a = u64::from(addr);
    let end = a.checked_add(u64::try_from(len).ok()?)?;
    if end > 1 << 32 {
        return None;
    }
    if let Some((idx, off)) = mem.zorro.override_ram(addr, len) {
        return Some((DmaBank::Zorro(idx), off));
    }
    let fits = |base: u64, bank_len: usize| a >= base && end - base <= bank_len as u64;
    if fits(0, mem.chip_ram.len()) {
        return Some((DmaBank::Chip, a as usize));
    }
    if fits(SLOW_RAM_BASE, mem.slow_ram.len()) {
        return Some((DmaBank::Slow, (a - SLOW_RAM_BASE) as usize));
    }
    let mb = mem.mb_ram_base();
    if fits(mb, mem.mb_ram.len()) {
        return Some((DmaBank::Motherboard, (a - mb) as usize));
    }
    if fits(ACCEL_RAM_BASE, mem.accel_ram.len()) {
        return Some((DmaBank::Accelerator, (a - ACCEL_RAM_BASE) as usize));
    }
    mem.zorro
        .region_at(addr, len)
        .map(|(board, off)| (DmaBank::Zorro(board), off))
}

fn dma_ram_bytes(mem: &Memory, addr: u32, len: usize) -> Option<&[u8]> {
    let (bank, off) = dma_ram_range(mem, addr, len)?;
    let ram: &[u8] = match bank {
        DmaBank::Chip => &mem.chip_ram,
        DmaBank::Slow => &mem.slow_ram,
        DmaBank::Motherboard => &mem.mb_ram,
        DmaBank::Accelerator => &mem.accel_ram,
        DmaBank::Zorro(board) => mem.zorro.board_ram(board),
    };
    Some(&ram[off..off + len])
}

fn dma_ram_bytes_mut(mem: &mut Memory, addr: u32, len: usize) -> Option<&mut [u8]> {
    let (bank, off) = dma_ram_range(mem, addr, len)?;
    let ram: &mut [u8] = match bank {
        DmaBank::Chip => &mut mem.chip_ram,
        DmaBank::Slow => &mut mem.slow_ram,
        DmaBank::Motherboard => &mut mem.mb_ram,
        DmaBank::Accelerator => &mut mem.accel_ram,
        DmaBank::Zorro(board) => mem.zorro.board_ram_mut(board),
    };
    Some(&mut ram[off..off + len])
}

pub(crate) fn dma_read_byte(mem: &Memory, addr: u32) -> Option<u8> {
    Some(dma_ram_bytes(mem, addr, 1)?[0])
}

pub(crate) fn dma_write_byte(mem: &mut Memory, addr: u32, b: u8) -> bool {
    let Some(byte) = dma_ram_bytes_mut(mem, addr, 1) else {
        return false;
    };
    byte[0] = b;
    true
}

/// When a timed device next changes, on its own, something the CPU or another
/// bus master can observe without accessing the device: an interrupt line it
/// drives, guest memory it writes by DMA, or a request for the bus.
///
/// Everything else a device does between accesses -- a status bit settling,
/// a counter advancing -- needs no deadline: every CPU access to a device
/// first brings it up to date, and a device tick is linear in the colour
/// clocks it is handed, so one long tick up to the deadline leaves the
/// device exactly where a run of short ticks would.
///
/// The CPU's event horizon (`Bus::cpu_event_horizon`) is the earliest of
/// these across every device. A halted CPU's `STOP` fast-forward naps to it,
/// and a `[cpu] jit` batch runs up to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceDeadline {
    /// Nothing is scheduled: the device changes none of those until the CPU
    /// accesses it.
    Idle,
    /// The earliest such change is this many colour clocks from now (at
    /// least 1). It is a lower bound: nothing may happen before it, and it
    /// may pass with nothing happening.
    In(u32),
    /// The device cannot say: it has no deadline model, or what it does is
    /// driven by the host (a network frame, a plugin's own code). The
    /// horizon then treats it as due within a short fail-safe cap, and an
    /// optimisation that must be exact may not rely on the horizon at all.
    Unknown,
}

impl DeviceDeadline {
    /// A deadline from a device-internal "colour clocks until the next
    /// event, `None` when nothing is scheduled" answer.
    pub fn from_cck(cck: Option<u32>) -> Self {
        cck.map_or(Self::Idle, |cck| Self::In(cck.max(1)))
    }
}

/// Where the video beam is, for a board that keeps time by the field (the
/// Video Flyer's field clock). Only the bus's device tick knows it; a host
/// built for a CPU access carries none.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HostBeam {
    /// The line the beam is on.
    pub vpos: u32,
    /// Long-frame flag of the field the beam is in (LOF).
    pub long_frame: bool,
    /// Emulated field counter: it steps when the beam wraps to line 0.
    pub frame: u64,
}

/// The host-services view handed to a [`ZorroDevice`] on every call. Wraps the
/// guest [`Memory`] so a board can DMA, and is the place capability hooks are
/// added (CD audio injection, networking) as the boards that need them land.
pub struct DeviceHost<'a> {
    mem: &'a mut Memory,
    /// Paula's CD-audio ring, available only on a host built for the CDTV tick.
    cd_audio: Option<&'a mut CdAudioRing>,
    /// Paula's Toccata-board audio ring, available only on the bus's
    /// generic Zorro-board tick host (see `for_slot_with_audio`).
    toccata_audio: Option<&'a mut ToccataAudioRing>,
    /// Paula's MHI-board audio ring, available only on the bus's generic
    /// Zorro-board tick host (see `for_slot_with_audio`).
    mhi_audio: Option<&'a mut MhiAudioRing>,
    /// The device slot this host was built for, so a bus-mastering board
    /// can recognize DMA addresses inside its own configured window (the
    /// A4091 self-test DMAs its own registers) without re-entering itself.
    self_slot: Option<usize>,
    /// Whether the device reached into guest memory through this host. The
    /// CPU bus checks this after a device access and invalidates its data
    /// cache: host-side writes land behind the CPU's cache model, so a
    /// cached line over DMA'd RAM would otherwise read back stale.
    touched_memory: bool,
    /// Whether the device actually WROTE guest memory through this host's
    /// DMA write helpers (`dma_write_word`/`dma_write`, or a board's own
    /// free-function write path reported via `note_wrote_memory`). Unlike
    /// `touched_memory` -- which `memory_mut` sets on ANY access, reads
    /// included -- this only latches on real writes, so the bus tick loop
    /// can drop the CPU's data-cache model exactly when DMA landed instead
    /// of on every tick of a board that merely borrows memory (the A2091
    /// ticks `memory_mut` unconditionally; latching on that would disable
    /// the data cache outright on such machines).
    wrote_memory: bool,
    /// The beam position, on the bus's device tick (see [`HostBeam`]).
    beam: Option<HostBeam>,
}

impl<'a> DeviceHost<'a> {
    pub fn new(mem: &'a mut Memory) -> Self {
        Self {
            mem,
            cd_audio: None,
            toccata_audio: None,
            mhi_audio: None,
            self_slot: None,
            touched_memory: false,
            wrote_memory: false,
            beam: None,
        }
    }

    /// A host view that knows which device slot it serves. See `self_slot`.
    pub fn for_slot(mem: &'a mut Memory, slot: usize) -> Self {
        Self {
            mem,
            cd_audio: None,
            toccata_audio: None,
            mhi_audio: None,
            self_slot: Some(slot),
            touched_memory: false,
            wrote_memory: false,
            beam: None,
        }
    }

    /// The window offset when `addr` falls inside the calling device's own
    /// configured board window, `None` otherwise (or when the host was not
    /// built with a slot).
    pub fn own_window_offset(&self, addr: u32) -> Option<u32> {
        let slot = self.self_slot?;
        match self.mem.zorro.device_region_at(addr, 1) {
            Some((crate::zorro::BoardBacking::Device(s), off)) if s == slot => Some(off),
            _ => None,
        }
    }

    /// A host view that also exposes Paula's CD-audio ring, for the CDTV DMAC
    /// tick (which streams CD audio rather than touching guest memory).
    pub fn with_cd_audio(mem: &'a mut Memory, cd_audio: &'a mut CdAudioRing) -> Self {
        Self {
            mem,
            cd_audio: Some(cd_audio),
            toccata_audio: None,
            mhi_audio: None,
            self_slot: None,
            touched_memory: false,
            wrote_memory: false,
            beam: None,
        }
    }

    /// A slot-aware host that also exposes Paula's CD-audio, Toccata, and
    /// MHI rings: the bus's generic Zorro-board tick loop, where a SCSI
    /// board's CD-ROM target streams CD-DA and a fitted Toccata/MHI streams
    /// its own resampled output. Each ring is `None` for a run without that
    /// hardware; a board that never asks for a ring it wasn't given never
    /// notices the difference.
    pub fn for_slot_with_audio(
        mem: &'a mut Memory,
        slot: usize,
        cd_audio: &'a mut CdAudioRing,
        toccata_audio: &'a mut ToccataAudioRing,
        mhi_audio: &'a mut MhiAudioRing,
    ) -> Self {
        Self {
            mem,
            cd_audio: Some(cd_audio),
            toccata_audio: Some(toccata_audio),
            mhi_audio: Some(mhi_audio),
            self_slot: Some(slot),
            touched_memory: false,
            wrote_memory: false,
            beam: None,
        }
    }

    /// The same host, carrying the beam position (the bus's device tick).
    pub fn with_beam(mut self, beam: HostBeam) -> Self {
        self.beam = Some(beam);
        self
    }

    /// Where the beam is, when the host was built with it.
    pub fn beam(&self) -> Option<HostBeam> {
        self.beam
    }

    /// The guest memory the board DMAs into.
    pub fn memory_mut(&mut self) -> &mut Memory {
        self.touched_memory = true;
        self.mem
    }

    /// Whether the device reached into guest memory through this host (see
    /// `touched_memory`). Read by the CPU bus after an access to decide if
    /// its data cache must be invalidated.
    pub fn touched_memory(&self) -> bool {
        self.touched_memory
    }

    /// Whether the device actually wrote guest memory through this host
    /// (see `wrote_memory`). The bus tick loop drains this into
    /// `Bus::devices_wrote_memory` so tick-path DMA drops the CPU's
    /// modelled data cache.
    pub fn wrote_memory(&self) -> bool {
        self.wrote_memory
    }

    /// Report a guest-memory write performed outside this host's own DMA
    /// helpers (a board pumping DMA through the free `dma_write_*`
    /// functions against `memory_mut`, like the A2091/CDTV).
    pub fn note_wrote_memory(&mut self) {
        self.wrote_memory = true;
    }

    /// Paula's CD-audio ring. Only present on a host built via
    /// [`DeviceHost::with_cd_audio`] (the CDTV tick path); requesting it
    /// elsewhere is a wiring bug.
    pub fn cd_audio(&mut self) -> &mut CdAudioRing {
        self.cd_audio
            .as_deref_mut()
            .expect("DeviceHost::cd_audio requested without a CD-audio ring")
    }

    /// Paula's CD-audio ring when this host carries one. The bus tick loop
    /// provides it; hosts built for memory-access dispatch do not.
    pub fn cd_audio_opt(&mut self) -> Option<&mut CdAudioRing> {
        self.cd_audio.as_deref_mut()
    }

    /// Paula's Toccata-audio ring. Only present on a host built via
    /// [`DeviceHost::for_slot_with_audio`] (the bus tick loop); requesting
    /// it elsewhere is a wiring bug.
    pub fn toccata_audio(&mut self) -> &mut ToccataAudioRing {
        self.toccata_audio
            .as_deref_mut()
            .expect("DeviceHost::toccata_audio requested without a Toccata-audio ring")
    }

    /// Paula's MHI-audio ring. Only present on a host built via
    /// [`DeviceHost::for_slot_with_audio`] (the bus tick loop); requesting
    /// it elsewhere is a wiring bug.
    pub fn mhi_audio(&mut self) -> &mut MhiAudioRing {
        self.mhi_audio
            .as_deref_mut()
            .expect("DeviceHost::mhi_audio requested without an MHI-audio ring")
    }

    // These wrap the shared decode for boards that hold a `DeviceHost` rather
    // than a bare `&Memory`. The in-tree A2091/CDTV call the free functions
    // directly; the WASM plugin host routes its DMA imports here.
    /// 24-bit DMA word read; `None` when the address is unmapped.
    pub fn dma_read_word(&self, addr: u32) -> Option<u16> {
        dma_read_word(self.mem, addr)
    }

    /// 24-bit DMA word write; `false` when the target is unmapped.
    pub fn dma_write_word(&mut self, addr: u32, w: u16) -> bool {
        self.touched_memory = true;
        self.wrote_memory = true;
        dma_write_word(self.mem, addr, w)
    }

    /// 24-bit DMA byte read; `None` when the address is unmapped.
    pub fn dma_read_byte(&self, addr: u32) -> Option<u8> {
        dma_read_byte(self.mem, addr)
    }

    /// The guest RAM behind the whole range `[addr, addr + len)`, when one
    /// RAM bank (chip, slow, motherboard, accelerator, or a Zorro board's)
    /// holds all of it; `None` otherwise. Lets a bus master move a buffer in
    /// one copy, with word or byte accesses left for a range that straddles
    /// banks or touches unmapped space.
    pub fn dma_ram(&self, addr: u32, len: usize) -> Option<&[u8]> {
        dma_ram_bytes(self.mem, addr, len)
    }

    /// Writable [`Self::dma_ram`]. A range that resolves counts as a DMA
    /// write for the CPU data-cache invalidation (`wrote_memory`).
    pub fn dma_ram_mut(&mut self, addr: u32, len: usize) -> Option<&mut [u8]> {
        let data = dma_ram_bytes_mut(self.mem, addr, len)?;
        self.touched_memory = true;
        self.wrote_memory = true;
        Some(data)
    }

    /// Bulk DMA read into `buf` starting at Amiga `addr` (byte-granular 24-bit
    /// decode; unmapped bytes read as 0xFF). The WASM plugin host's `dma_read`
    /// import routes here.
    pub fn dma_read(&self, addr: u32, buf: &mut [u8]) {
        if let Some(ram) = self.dma_ram(addr, buf.len()) {
            buf.copy_from_slice(ram);
            return;
        }
        for (i, b) in buf.iter_mut().enumerate() {
            *b = dma_read_byte(self.mem, addr.wrapping_add(i as u32)).unwrap_or(0xFF);
        }
    }

    /// Bulk DMA write of `buf` to Amiga `addr` (byte-granular 24-bit decode;
    /// unmapped bytes dropped). The WASM plugin host's `dma_write` import
    /// routes here.
    pub fn dma_write(&mut self, addr: u32, buf: &[u8]) {
        self.touched_memory = true;
        self.wrote_memory = true;
        if let Some(ram) = self.dma_ram_mut(addr, buf.len()) {
            ram.copy_from_slice(buf);
            return;
        }
        for (i, b) in buf.iter().enumerate() {
            dma_write_byte(self.mem, addr.wrapping_add(i as u32), *b);
        }
    }
}

/// A functional Zorro expansion board.
///
/// Implementors handle register access in their configured window
/// (`read`/`write`, offset-relative), advance on the colour clock (`tick`), and
/// expose level-sensitive interrupt lines the bus polls. DMA goes through the
/// [`DeviceHost`]; the bus owns interrupt latching and recognition latency, so a
/// device only reports its line state and never pulses INTREQ.
pub trait ZorroDevice {
    /// Read `size` bytes at window offset `off`.
    fn read(&mut self, off: u32, size: usize, host: &mut DeviceHost) -> u32;

    /// Write `size` bytes of `value` at window offset `off`.
    fn write(&mut self, off: u32, size: usize, value: u32, host: &mut DeviceHost);

    /// Side-effect-free debugger peek of the word at window offset `off`:
    /// what a read would return where that is knowable without disturbing
    /// device state (e.g. boot ROM), None elsewhere (live registers).
    fn peek_word(&self, off: u32) -> Option<u16> {
        let _ = off;
        None
    }

    /// The board's boot ROM as (window offset, bytes), when the CPU may read
    /// it as plain memory: reads there have no side effects and observe no
    /// device state, and the bytes change only through a guest write to the
    /// window. The batch CPU path (`[cpu] jit`) maps such a ROM directly,
    /// the way it maps Kickstart, so a driver that executes in place from
    /// the board window stops paying a device access for every opcode word.
    /// `None` (the default) keeps every access on the device path.
    ///
    /// The bytes must stay at one address for as long as the board exists.
    /// The batch path hands the core that address and the core keeps it
    /// until its batch returns, and a batch can hold the access that makes
    /// the board reset or rebuild itself. A board that renews its ROM
    /// writes the new bytes into the same storage; it never swaps the
    /// storage for another.
    fn plain_rom(&self) -> Option<(u32, &[u8])> {
        None
    }

    /// Advance the device by the elapsed `cck` colour clocks. The bus calls
    /// every installed board at each timed-device boundary, then samples its
    /// interrupt lines. Boards own their internal idle fast paths.
    fn tick(&mut self, cck: u32, host: &mut DeviceHost);

    /// When the board next asserts an interrupt line, writes guest memory or
    /// requests the bus on its own (see [`DeviceDeadline`]). The default is
    /// [`DeviceDeadline::Unknown`]: a board that declares no deadline fails
    /// safe, bounding the CPU's event horizon instead of being taken as idle.
    fn next_deadline(&self) -> DeviceDeadline {
        DeviceDeadline::Unknown
    }

    /// Whether the board is feeding host audio (a CD drive playing CD-DA,
    /// a sound card playing) into one of Paula's mixer rings. Its tick
    /// fills the ring before Paula drains it for the same span, so how the
    /// time is cut into ticks changes what the mixer plays; the wait-loop
    /// skip, which batches device time, waits while a board streams. A
    /// board that streams audio must say so.
    fn streams_audio(&self) -> bool {
        false
    }

    /// INT2 (PORTS) line state. Level-sensitive: held true while asserted.
    fn int2_line(&self) -> bool {
        false
    }

    /// INT6 (EXTER) line state. Level-sensitive: held true while asserted.
    fn int6_line(&self) -> bool {
        false
    }

    /// Drain and report board activity for the HDD/status LED.
    fn take_activity(&mut self) -> bool {
        false
    }

    /// Return the board to its power-on state (keeps attached media/ROM).
    fn reset(&mut self);

    /// A stable identifier for logging and snapshot matching.
    fn kind(&self) -> &'static str;
}

mod builtin_rom;
mod state;
pub use builtin_rom::BuiltinRom;
pub use state::BoardDevice;

impl ZorroDevice for BoardDevice {
    fn read(&mut self, off: u32, size: usize, host: &mut DeviceHost) -> u32 {
        match self {
            BoardDevice::A2091(d) => ZorroDevice::read(d, off, size, host),
            BoardDevice::A4091(d) => ZorroDevice::read(d, off, size, host),
            BoardDevice::A2065(d) => ZorroDevice::read(d, off, size, host),
            #[cfg(feature = "wasm-boards")]
            BoardDevice::Wasm(d) => ZorroDevice::read(d, off, size, host),
            BoardDevice::Filesys(d) => ZorroDevice::read(d, off, size, host),
            BoardDevice::Z3660(d) => ZorroDevice::read(d, off, size, host),
            BoardDevice::Picasso2(d) => ZorroDevice::read(d.as_mut(), off, size, host),
            BoardDevice::IdeZorro(d) => ZorroDevice::read(d, off, size, host),
            BoardDevice::GraffityZ2(d) => ZorroDevice::read(d.as_mut(), off, size, host),
            BoardDevice::GraffityZ3(d) => ZorroDevice::read(d.as_mut(), off, size, host),
            BoardDevice::Toccata(d) => ZorroDevice::read(d.as_mut(), off, size, host),
            #[cfg(feature = "mhi")]
            BoardDevice::Mhi(d) => ZorroDevice::read(d.as_mut(), off, size, host),
            #[cfg(feature = "cd32-fmv")]
            BoardDevice::Cd32Fmv(d) => ZorroDevice::read(d.as_mut(), off, size, host),
            BoardDevice::Copperhf(d) => ZorroDevice::read(d, off, size, host),
            BoardDevice::Sf2000Sd(d) => ZorroDevice::read(d, off, size, host),
            BoardDevice::Flyer(d) => ZorroDevice::read(d.as_mut(), off, size, host),
        }
    }

    fn write(&mut self, off: u32, size: usize, value: u32, host: &mut DeviceHost) {
        match self {
            BoardDevice::A2091(d) => ZorroDevice::write(d, off, size, value, host),
            BoardDevice::A4091(d) => ZorroDevice::write(d, off, size, value, host),
            BoardDevice::A2065(d) => ZorroDevice::write(d, off, size, value, host),
            #[cfg(feature = "wasm-boards")]
            BoardDevice::Wasm(d) => ZorroDevice::write(d, off, size, value, host),
            BoardDevice::Filesys(d) => ZorroDevice::write(d, off, size, value, host),
            BoardDevice::Z3660(d) => ZorroDevice::write(d, off, size, value, host),
            BoardDevice::Picasso2(d) => ZorroDevice::write(d.as_mut(), off, size, value, host),
            BoardDevice::IdeZorro(d) => ZorroDevice::write(d, off, size, value, host),
            BoardDevice::GraffityZ2(d) => ZorroDevice::write(d.as_mut(), off, size, value, host),
            BoardDevice::GraffityZ3(d) => ZorroDevice::write(d.as_mut(), off, size, value, host),
            BoardDevice::Toccata(d) => ZorroDevice::write(d.as_mut(), off, size, value, host),
            #[cfg(feature = "mhi")]
            BoardDevice::Mhi(d) => ZorroDevice::write(d.as_mut(), off, size, value, host),
            #[cfg(feature = "cd32-fmv")]
            BoardDevice::Cd32Fmv(d) => ZorroDevice::write(d.as_mut(), off, size, value, host),
            BoardDevice::Copperhf(d) => ZorroDevice::write(d, off, size, value, host),
            BoardDevice::Sf2000Sd(d) => ZorroDevice::write(d, off, size, value, host),
            BoardDevice::Flyer(d) => ZorroDevice::write(d.as_mut(), off, size, value, host),
        }
    }

    fn plain_rom(&self) -> Option<(u32, &[u8])> {
        match self {
            BoardDevice::Filesys(d) => ZorroDevice::plain_rom(d),
            BoardDevice::Copperhf(d) => ZorroDevice::plain_rom(d),
            _ => None,
        }
    }

    fn peek_word(&self, off: u32) -> Option<u16> {
        match self {
            BoardDevice::A2091(d) => ZorroDevice::peek_word(d, off),
            BoardDevice::A4091(d) => ZorroDevice::peek_word(d, off),
            BoardDevice::A2065(d) => ZorroDevice::peek_word(d, off),
            #[cfg(feature = "wasm-boards")]
            BoardDevice::Wasm(d) => ZorroDevice::peek_word(d, off),
            BoardDevice::Filesys(d) => ZorroDevice::peek_word(d, off),
            BoardDevice::Z3660(d) => ZorroDevice::peek_word(d, off),
            BoardDevice::Picasso2(d) => ZorroDevice::peek_word(d.as_ref(), off),
            BoardDevice::IdeZorro(d) => ZorroDevice::peek_word(d, off),
            BoardDevice::GraffityZ2(d) => ZorroDevice::peek_word(d.as_ref(), off),
            BoardDevice::GraffityZ3(d) => ZorroDevice::peek_word(d.as_ref(), off),
            BoardDevice::Toccata(d) => ZorroDevice::peek_word(d.as_ref(), off),
            #[cfg(feature = "mhi")]
            BoardDevice::Mhi(d) => ZorroDevice::peek_word(d.as_ref(), off),
            #[cfg(feature = "cd32-fmv")]
            BoardDevice::Cd32Fmv(d) => ZorroDevice::peek_word(d.as_ref(), off),
            BoardDevice::Copperhf(d) => ZorroDevice::peek_word(d, off),
            BoardDevice::Sf2000Sd(d) => ZorroDevice::peek_word(d, off),
            BoardDevice::Flyer(d) => ZorroDevice::peek_word(d.as_ref(), off),
        }
    }

    fn tick(&mut self, cck: u32, host: &mut DeviceHost) {
        match self {
            BoardDevice::A2091(d) => ZorroDevice::tick(d, cck, host),
            BoardDevice::A4091(d) => ZorroDevice::tick(d, cck, host),
            BoardDevice::A2065(d) => ZorroDevice::tick(d, cck, host),
            #[cfg(feature = "wasm-boards")]
            BoardDevice::Wasm(d) => ZorroDevice::tick(d, cck, host),
            BoardDevice::Filesys(d) => ZorroDevice::tick(d, cck, host),
            BoardDevice::Z3660(d) => ZorroDevice::tick(d, cck, host),
            BoardDevice::Picasso2(d) => ZorroDevice::tick(d.as_mut(), cck, host),
            BoardDevice::IdeZorro(d) => ZorroDevice::tick(d, cck, host),
            BoardDevice::GraffityZ2(d) => ZorroDevice::tick(d.as_mut(), cck, host),
            BoardDevice::GraffityZ3(d) => ZorroDevice::tick(d.as_mut(), cck, host),
            BoardDevice::Toccata(d) => ZorroDevice::tick(d.as_mut(), cck, host),
            #[cfg(feature = "mhi")]
            BoardDevice::Mhi(d) => ZorroDevice::tick(d.as_mut(), cck, host),
            #[cfg(feature = "cd32-fmv")]
            BoardDevice::Cd32Fmv(d) => ZorroDevice::tick(d.as_mut(), cck, host),
            BoardDevice::Copperhf(d) => ZorroDevice::tick(d, cck, host),
            BoardDevice::Sf2000Sd(d) => ZorroDevice::tick(d, cck, host),
            BoardDevice::Flyer(d) => ZorroDevice::tick(d.as_mut(), cck, host),
        }
    }

    fn next_deadline(&self) -> DeviceDeadline {
        match self {
            BoardDevice::A2091(d) => ZorroDevice::next_deadline(d),
            BoardDevice::A4091(d) => ZorroDevice::next_deadline(d),
            BoardDevice::A2065(d) => ZorroDevice::next_deadline(d),
            #[cfg(feature = "wasm-boards")]
            BoardDevice::Wasm(d) => ZorroDevice::next_deadline(d),
            BoardDevice::Filesys(d) => ZorroDevice::next_deadline(d),
            BoardDevice::Z3660(d) => ZorroDevice::next_deadline(d),
            BoardDevice::Picasso2(d) => ZorroDevice::next_deadline(d.as_ref()),
            BoardDevice::IdeZorro(d) => ZorroDevice::next_deadline(d),
            BoardDevice::GraffityZ2(d) => ZorroDevice::next_deadline(d.as_ref()),
            BoardDevice::GraffityZ3(d) => ZorroDevice::next_deadline(d.as_ref()),
            BoardDevice::Toccata(d) => ZorroDevice::next_deadline(d.as_ref()),
            #[cfg(feature = "mhi")]
            BoardDevice::Mhi(d) => ZorroDevice::next_deadline(d.as_ref()),
            #[cfg(feature = "cd32-fmv")]
            BoardDevice::Cd32Fmv(d) => ZorroDevice::next_deadline(d.as_ref()),
            BoardDevice::Copperhf(d) => ZorroDevice::next_deadline(d),
            BoardDevice::Sf2000Sd(d) => ZorroDevice::next_deadline(d),
            BoardDevice::Flyer(d) => ZorroDevice::next_deadline(d.as_ref()),
        }
    }

    fn streams_audio(&self) -> bool {
        match self {
            BoardDevice::A2091(d) => ZorroDevice::streams_audio(d),
            BoardDevice::A4091(d) => ZorroDevice::streams_audio(d),
            BoardDevice::IdeZorro(d) => ZorroDevice::streams_audio(d),
            BoardDevice::Toccata(d) => ZorroDevice::streams_audio(d.as_ref()),
            #[cfg(feature = "mhi")]
            BoardDevice::Mhi(d) => ZorroDevice::streams_audio(d.as_ref()),
            #[cfg(feature = "cd32-fmv")]
            BoardDevice::Cd32Fmv(d) => ZorroDevice::streams_audio(d.as_ref()),
            #[cfg(feature = "wasm-boards")]
            BoardDevice::Wasm(d) => ZorroDevice::streams_audio(d),
            _ => false,
        }
    }

    fn int2_line(&self) -> bool {
        match self {
            BoardDevice::A2091(d) => ZorroDevice::int2_line(d),
            BoardDevice::A4091(d) => ZorroDevice::int2_line(d),
            BoardDevice::A2065(d) => ZorroDevice::int2_line(d),
            #[cfg(feature = "wasm-boards")]
            BoardDevice::Wasm(d) => ZorroDevice::int2_line(d),
            BoardDevice::Filesys(d) => ZorroDevice::int2_line(d),
            BoardDevice::Z3660(d) => ZorroDevice::int2_line(d),
            BoardDevice::Picasso2(d) => ZorroDevice::int2_line(d.as_ref()),
            BoardDevice::IdeZorro(d) => ZorroDevice::int2_line(d),
            BoardDevice::GraffityZ2(d) => ZorroDevice::int2_line(d.as_ref()),
            BoardDevice::GraffityZ3(d) => ZorroDevice::int2_line(d.as_ref()),
            BoardDevice::Toccata(d) => ZorroDevice::int2_line(d.as_ref()),
            #[cfg(feature = "mhi")]
            BoardDevice::Mhi(d) => ZorroDevice::int2_line(d.as_ref()),
            #[cfg(feature = "cd32-fmv")]
            BoardDevice::Cd32Fmv(d) => ZorroDevice::int2_line(d.as_ref()),
            BoardDevice::Copperhf(d) => ZorroDevice::int2_line(d),
            BoardDevice::Sf2000Sd(d) => ZorroDevice::int2_line(d),
            BoardDevice::Flyer(d) => ZorroDevice::int2_line(d.as_ref()),
        }
    }

    fn int6_line(&self) -> bool {
        match self {
            BoardDevice::A2091(d) => ZorroDevice::int6_line(d),
            BoardDevice::A4091(d) => ZorroDevice::int6_line(d),
            BoardDevice::A2065(d) => ZorroDevice::int6_line(d),
            #[cfg(feature = "wasm-boards")]
            BoardDevice::Wasm(d) => ZorroDevice::int6_line(d),
            BoardDevice::Filesys(d) => ZorroDevice::int6_line(d),
            BoardDevice::Z3660(d) => ZorroDevice::int6_line(d),
            BoardDevice::Picasso2(d) => ZorroDevice::int6_line(d.as_ref()),
            BoardDevice::IdeZorro(d) => ZorroDevice::int6_line(d),
            BoardDevice::GraffityZ2(d) => ZorroDevice::int6_line(d.as_ref()),
            BoardDevice::GraffityZ3(d) => ZorroDevice::int6_line(d.as_ref()),
            BoardDevice::Toccata(d) => ZorroDevice::int6_line(d.as_ref()),
            #[cfg(feature = "mhi")]
            BoardDevice::Mhi(d) => ZorroDevice::int6_line(d.as_ref()),
            #[cfg(feature = "cd32-fmv")]
            BoardDevice::Cd32Fmv(d) => ZorroDevice::int6_line(d.as_ref()),
            BoardDevice::Copperhf(d) => ZorroDevice::int6_line(d),
            BoardDevice::Sf2000Sd(d) => ZorroDevice::int6_line(d),
            BoardDevice::Flyer(d) => ZorroDevice::int6_line(d.as_ref()),
        }
    }

    fn take_activity(&mut self) -> bool {
        match self {
            BoardDevice::A2091(d) => ZorroDevice::take_activity(d),
            BoardDevice::A4091(d) => ZorroDevice::take_activity(d),
            BoardDevice::A2065(d) => ZorroDevice::take_activity(d),
            #[cfg(feature = "wasm-boards")]
            BoardDevice::Wasm(d) => ZorroDevice::take_activity(d),
            BoardDevice::Filesys(d) => ZorroDevice::take_activity(d),
            BoardDevice::Z3660(d) => ZorroDevice::take_activity(d),
            BoardDevice::Picasso2(d) => ZorroDevice::take_activity(d.as_mut()),
            BoardDevice::IdeZorro(d) => ZorroDevice::take_activity(d),
            BoardDevice::GraffityZ2(d) => ZorroDevice::take_activity(d.as_mut()),
            BoardDevice::GraffityZ3(d) => ZorroDevice::take_activity(d.as_mut()),
            BoardDevice::Toccata(d) => ZorroDevice::take_activity(d.as_mut()),
            #[cfg(feature = "mhi")]
            BoardDevice::Mhi(d) => ZorroDevice::take_activity(d.as_mut()),
            #[cfg(feature = "cd32-fmv")]
            BoardDevice::Cd32Fmv(d) => ZorroDevice::take_activity(d.as_mut()),
            BoardDevice::Copperhf(d) => ZorroDevice::take_activity(d),
            BoardDevice::Sf2000Sd(d) => ZorroDevice::take_activity(d),
            BoardDevice::Flyer(d) => ZorroDevice::take_activity(d.as_mut()),
        }
    }

    fn reset(&mut self) {
        match self {
            BoardDevice::A2091(d) => ZorroDevice::reset(d),
            BoardDevice::A4091(d) => ZorroDevice::reset(d),
            BoardDevice::A2065(d) => ZorroDevice::reset(d),
            #[cfg(feature = "wasm-boards")]
            BoardDevice::Wasm(d) => ZorroDevice::reset(d),
            BoardDevice::Filesys(d) => ZorroDevice::reset(d),
            BoardDevice::Z3660(d) => ZorroDevice::reset(d),
            BoardDevice::Picasso2(d) => ZorroDevice::reset(d.as_mut()),
            BoardDevice::IdeZorro(d) => ZorroDevice::reset(d),
            BoardDevice::GraffityZ2(d) => ZorroDevice::reset(d.as_mut()),
            BoardDevice::GraffityZ3(d) => ZorroDevice::reset(d.as_mut()),
            BoardDevice::Toccata(d) => ZorroDevice::reset(d.as_mut()),
            #[cfg(feature = "mhi")]
            BoardDevice::Mhi(d) => ZorroDevice::reset(d.as_mut()),
            #[cfg(feature = "cd32-fmv")]
            BoardDevice::Cd32Fmv(d) => ZorroDevice::reset(d.as_mut()),
            BoardDevice::Copperhf(d) => ZorroDevice::reset(d),
            BoardDevice::Sf2000Sd(d) => ZorroDevice::reset(d),
            BoardDevice::Flyer(d) => ZorroDevice::reset(d.as_mut()),
        }
    }

    fn kind(&self) -> &'static str {
        match self {
            BoardDevice::A2091(d) => ZorroDevice::kind(d),
            BoardDevice::A4091(d) => ZorroDevice::kind(d),
            BoardDevice::A2065(d) => ZorroDevice::kind(d),
            #[cfg(feature = "wasm-boards")]
            BoardDevice::Wasm(d) => ZorroDevice::kind(d),
            BoardDevice::Filesys(d) => ZorroDevice::kind(d),
            BoardDevice::Z3660(d) => ZorroDevice::kind(d),
            BoardDevice::Picasso2(d) => ZorroDevice::kind(d.as_ref()),
            BoardDevice::IdeZorro(d) => ZorroDevice::kind(d),
            BoardDevice::GraffityZ2(d) => ZorroDevice::kind(d.as_ref()),
            BoardDevice::GraffityZ3(d) => ZorroDevice::kind(d.as_ref()),
            BoardDevice::Toccata(d) => ZorroDevice::kind(d.as_ref()),
            #[cfg(feature = "mhi")]
            BoardDevice::Mhi(d) => ZorroDevice::kind(d.as_ref()),
            #[cfg(feature = "cd32-fmv")]
            BoardDevice::Cd32Fmv(d) => ZorroDevice::kind(d.as_ref()),
            BoardDevice::Copperhf(d) => ZorroDevice::kind(d),
            BoardDevice::Sf2000Sd(d) => ZorroDevice::kind(d),
            BoardDevice::Flyer(d) => ZorroDevice::kind(d.as_ref()),
        }
    }
}

impl BoardDevice {
    /// The firmware this board serves from the binary rather than from its
    /// own serialized state ([`BuiltinRom`]). Every board is listed so a new
    /// one has to decide: a board that keeps its ROM bytes in a serialized
    /// field (or maps none) has nothing here.
    pub fn builtin_roms(&self) -> Vec<BuiltinRom> {
        match self {
            BoardDevice::Copperhf(_) => vec![BuiltinRom::Copperhf],
            #[cfg(feature = "wasm-boards")]
            BoardDevice::Wasm(d) => d.builtin_roms(),
            BoardDevice::A2091(_)
            | BoardDevice::A4091(_)
            | BoardDevice::A2065(_)
            | BoardDevice::Filesys(_)
            | BoardDevice::Z3660(_)
            | BoardDevice::Picasso2(_)
            | BoardDevice::IdeZorro(_)
            | BoardDevice::GraffityZ2(_)
            | BoardDevice::GraffityZ3(_)
            | BoardDevice::Toccata(_)
            | BoardDevice::Sf2000Sd(_)
            | BoardDevice::Flyer(_) => Vec::new(),
            #[cfg(feature = "mhi")]
            BoardDevice::Mhi(_) => Vec::new(),
            #[cfg(feature = "cd32-fmv")]
            BoardDevice::Cd32Fmv(_) => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zorro::ZorroChain;

    fn mem_with(chip: usize, slow: usize) -> Memory {
        Memory {
            chip_ram: vec![0u8; chip],
            slow_ram: vec![0u8; slow],
            mb_ram: Vec::new(),
            accel_ram: Vec::new(),
            rom: Vec::new(),
            overlay: false,
            zorro: ZorroChain::default(),
            extended_rom: Vec::new(),
            extended_rom_base: 0,
            wcs: Vec::new(),
            wcs_write_protected: false,
        }
    }

    #[test]
    fn dma_word_round_trips_chip_and_slow_ram() {
        let mut mem = mem_with(0x100, 0x100);
        assert!(dma_write_word(&mut mem, 0x10, 0xBEEF));
        assert_eq!(dma_read_word(&mem, 0x10), Some(0xBEEF));
        assert_eq!(mem.chip_ram[0x10], 0xBE);
        assert_eq!(mem.chip_ram[0x11], 0xEF);

        let slow = SLOW_RAM_BASE as u32;
        assert!(dma_write_word(&mut mem, slow + 0x20, 0x1234));
        assert_eq!(dma_read_word(&mem, slow + 0x20), Some(0x1234));
        assert_eq!(mem.slow_ram[0x20], 0x12);
    }

    #[test]
    fn dma_round_trips_motherboard_and_accelerator_ram() {
        // A Zorro III bus master (the A4091) reaches the 32-bit motherboard and
        // accelerator fast-RAM banks. The A4000 profile fits its stock RAM
        // there, so a driver's DMA buffers land in these banks; a decode that
        // stopped at slow RAM read them back as 0xFF and dropped writes.
        let mut mem = mem_with(0x100, 0x100);
        mem.mb_ram = vec![0u8; 0x100];
        mem.accel_ram = vec![0u8; 0x100];

        let mb = mem.mb_ram_base() as u32;
        assert!(dma_write_word(&mut mem, mb + 0x40, 0xCAFE));
        assert_eq!(dma_read_word(&mem, mb + 0x40), Some(0xCAFE));
        assert!(dma_write_byte(&mut mem, mb + 0x42, 0x5A));
        assert_eq!(dma_read_byte(&mem, mb + 0x42), Some(0x5A));

        let accel = ACCEL_RAM_BASE as u32;
        assert!(dma_write_word(&mut mem, accel + 0x08, 0xF00D));
        assert_eq!(dma_read_word(&mem, accel + 0x08), Some(0xF00D));
        assert!(dma_write_byte(&mut mem, accel + 0x0A, 0xA5));
        assert_eq!(dma_read_byte(&mem, accel + 0x0A), Some(0xA5));
    }

    #[test]
    fn word_access_needs_both_bytes_in_range() {
        // chip_ram is 0x100 bytes: the last word starts at 0xFE (0xFE,0xFF in
        // range); a word at 0xFF would need byte 0x100, which is out of range,
        // and 0xFF is not in slow or Zorro space either, so it is unmapped.
        let mut mem = mem_with(0x100, 0x100);
        assert!(dma_write_word(&mut mem, 0xFE, 0xAA55));
        assert_eq!(dma_read_word(&mem, 0xFE), Some(0xAA55));
        assert_eq!(dma_read_word(&mem, 0xFF), None);
        assert!(!dma_write_word(&mut mem, 0xFF, 0x0000));
    }

    #[test]
    fn byte_read_includes_the_last_byte_a_word_cannot() {
        // The byte decode (CDTV peek) accepts the final byte 0xFF that the word
        // decode rejects -- the bounds genuinely differ.
        let mut mem = mem_with(0x100, 0x100);
        mem.chip_ram[0xFF] = 0x7E;
        assert_eq!(dma_read_byte(&mem, 0xFF), Some(0x7E));
        assert_eq!(dma_read_byte(&mem, 0x100), None);
    }

    #[test]
    fn unmapped_addresses_report_none() {
        let mut mem = mem_with(0x100, 0x100);
        // Between chip top and slow base: nothing backs it.
        assert_eq!(dma_read_word(&mem, 0x0040_0000), None);
        assert_eq!(dma_read_byte(&mem, 0x0040_0000), None);

        // The top of the 32-bit space is above the fitted banks; the offset
        // bound must reject it without overflowing `a + 1`.
        mem.mb_ram = vec![0u8; 0x100];
        mem.accel_ram = vec![0u8; 0x100];
        assert_eq!(dma_read_word(&mem, 0xFFFF_FFFF), None);
        assert_eq!(dma_read_byte(&mem, 0xFFFF_FFFF), None);
    }

    #[test]
    fn dma_ram_spans_one_bank_and_never_a_range_that_straddles_two() {
        let mut mem = mem_with(0x100, 0x100);
        mem.mb_ram = vec![0u8; 0x100];
        mem.accel_ram = vec![0u8; 0x100];
        for (i, b) in mem.chip_ram.iter_mut().enumerate() {
            *b = i as u8;
        }
        let slow = SLOW_RAM_BASE as u32;
        let mb = mem.mb_ram_base() as u32;
        let accel = ACCEL_RAM_BASE as u32;
        let host = DeviceHost::new(&mut mem);

        assert_eq!(host.dma_ram(0x10, 4), Some(&[0x10, 0x11, 0x12, 0x13][..]));
        // Exactly to the top of a bank is inside it; one byte more is not.
        assert_eq!(host.dma_ram(0xF0, 0x10).map(<[u8]>::len), Some(0x10));
        assert_eq!(host.dma_ram(0xF0, 0x11), None);
        assert!(host.dma_ram(slow + 0x80, 0x80).is_some());
        assert!(host.dma_ram(accel, 0x100).is_some());
        // The motherboard bank ends where the accelerator bank begins: a
        // range across the join is two banks, left to the word loop.
        assert!(host.dma_ram(mb + 0xF0, 0x10).is_some());
        assert_eq!(host.dma_ram(mb + 0xF0, 0x20), None);
        // Unmapped space, and a range that runs into it.
        assert_eq!(host.dma_ram(0x0040_0000, 2), None);
        assert_eq!(host.dma_ram(slow + 0xF0, 0x20), None);
        assert_eq!(host.dma_ram(0xFFFF_FFF0, 0x20), None);
    }

    #[test]
    fn dma_ram_stops_at_the_top_of_the_address_space() {
        // A guest may configure a Zorro III RAM board at the very top, so
        // its window reaches past 4 GB. DMA wraps to chip RAM there, so a
        // range across the top must take the wrapping byte/word path
        // rather than one copy out of the board.
        let mut mem = mem_with(0x100, 0);
        mem.zorro
            .add_board(crate::zorro::BoardSpec::z3_ram(128 * 1024))
            .unwrap();
        // er_Z3BaseAddress (offset 0x44): a word write assigns the base.
        mem.zorro
            .config_write(crate::zorro::AUTOCONFIG_BASE + 0x44, 2, 0xFFFF);
        assert_eq!(mem.zorro.region_at(0xFFFF_FFF0, 0x20), Some((0, 0xFFF0)));
        let data: Vec<u8> = (1..=0x20u8).collect();
        {
            let mut host = DeviceHost::new(&mut mem);
            assert_eq!(host.dma_ram(0xFFFF_FFE0, 0x20).map(<[u8]>::len), Some(0x20));
            assert_eq!(host.dma_ram(0xFFFF_FFF0, 0x20), None);
            assert!(host.dma_ram_mut(0xFFFF_FFF0, 0x20).is_none());
            host.dma_write(0xFFFF_FFF0, &data);
            let mut back = vec![0u8; data.len()];
            host.dma_read(0xFFFF_FFF0, &mut back);
            assert_eq!(back, data);
        }
        assert_eq!(mem.zorro.board_ram(0)[0xFFF0..0x1_0000], data[..0x10]);
        assert_eq!(mem.chip_ram[..0x10], data[0x10..]);
        assert!(mem.zorro.board_ram(0)[0x1_0000..].iter().all(|&b| b == 0));
    }

    #[test]
    fn dma_ram_mut_counts_as_a_dma_write_only_when_it_resolves() {
        let mut mem = mem_with(0x100, 0);
        let mut host = DeviceHost::new(&mut mem);
        assert!(host.dma_ram_mut(0xF0, 0x20).is_none());
        assert!(!host.wrote_memory());
        host.dma_ram_mut(0x20, 4)
            .unwrap()
            .copy_from_slice(&[1, 2, 3, 4]);
        assert!(host.wrote_memory() && host.touched_memory());
        assert_eq!(mem.chip_ram[0x20..0x24], [1, 2, 3, 4]);
    }

    #[test]
    fn bulk_byte_dma_matches_byte_at_a_time_inside_and_across_banks() {
        let mut mem = mem_with(0x100, 0x100);
        mem.mb_ram = vec![0u8; 0x100];
        mem.accel_ram = vec![0u8; 0x100];
        let mb = mem.mb_ram_base() as u32;
        let data: Vec<u8> = (0..0x40u8).map(|b| b ^ 0x5A).collect();
        {
            let mut host = DeviceHost::new(&mut mem);
            // Inside one bank (one copy) and across the motherboard/
            // accelerator join (byte at a time): both land every byte.
            host.dma_write(0x40, &data);
            host.dma_write(mb + 0xE0, &data);
            let mut back = vec![0u8; data.len()];
            host.dma_read(0x40, &mut back);
            assert_eq!(back, data);
            host.dma_read(mb + 0xE0, &mut back);
            assert_eq!(back, data);
            // Running off the top of chip RAM: the unmapped bytes read as
            // 0xFF, as they always have.
            let mut tail = vec![0u8; 0x20];
            host.dma_read(0xF0, &mut tail);
            assert_eq!(tail[..0x10], [0u8; 0x10]);
            assert_eq!(tail[0x10..], [0xFFu8; 0x10]);
        }
        assert_eq!(mem.chip_ram[0x40..0x80], data[..]);
        assert_eq!(mem.mb_ram[0xE0..], data[..0x20]);
        assert_eq!(mem.accel_ram[..0x20], data[0x20..]);
    }
}
