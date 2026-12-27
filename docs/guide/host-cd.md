# Host CD and DVD drives

A disc in one of the host's own CD or DVD drives can be the disc in the
emulated machine's CD drive, so original CD32, CDTV and Amiga CD-ROM discs
play without being copied to an image first. Anywhere Copperline takes a CD
image, it takes a host drive instead:

- the CD32's or CDTV's own drive (`[cd] image`, or a positional argument);
- a CD-ROM drive on a SCSI controller (`[scsi]`), on the built-in IDE port
  (`[ide]`), or on a Zorro IDE board such as the RIPPLE (`[lide]`);
- a disc change during the session: `--insert-cd-after`, the **CD Drive**
  menu, or the control protocol's `media.cd.insert`.

## Listing drives

```sh
copperline --list-cd-drives
```

Example output:

```text
Host CD/DVD drives (name one as [cd] image, a [scsi]/[ide]/[lide] CD slot, or --insert-cd-after):
  D:         HL-DT-ST DVDRAM GH24NSD1 (disc in)
  E:         ASUS BW-16D1HT (no disc)
```

Listing opens no drive, so it spins nothing up and needs no privileges. On
Linux it does not say whether a disc is in, since the system cannot tell
without opening the drive.

## Naming a drive

A drive is named the way the host names it:

| Host | Name | Notes |
|---|---|---|
| Windows | `D:` | `D:\` and `\\.\D:` work too. |
| Linux | `/dev/sr0` | A link to it, such as `/dev/cdrom`, works too. |
| macOS | `/dev/disk4` | The name belongs to the disc, not the drive: macOS creates it when a disc goes in, so an empty drive has none. List the drives after inserting the disc. |

On Windows a drive letter counts as a CD drive only when Windows says it is
one. A letter that names a hard disk or a USB stick in a drive slot still
mounts that drive's folders as a host directory, as before.

```{note}
**macOS device numbers:** On macOS, `/dev/diskN` exists only while a disc is
inserted and can receive a different number when you swap discs. Insert the
disc first, then run `copperline --list-cd-drives` to confirm its current name.
```

## Examples

A CD32 playing the disc in drive D:

```sh
copperline --model CD32 CD32.ROM D:
```

```toml
[machine]
profile = "CD32"

[cd]
image = "D:"
```

An A500 with a RIPPLE IDE board, its hard disk on channel 0 and the host's
drive as the ATAPI CD-ROM drive beside it:

```toml
[machine]
profile = "A500"

[lide]
board = "ripple"
drive0 = "workbench.hdf"
drive1 = "D:"
```

As on a real RIPPLE, the guest needs a CD filesystem to read the disc: the
one in the board's second ROM bank (`[lide] rom_bank2`, bundled by default),
or one installed on the Workbench disk.

A CD-ROM drive on an A2091, reading a Linux host's drive:

```toml
[scsi]
controller = "a2091"
unit0 = "workbench.hdf"
unit2 = "/dev/sr0"
```

## In the launcher and the menu

- **Launcher:** on the **Storage -> CD** page of a CDTV or CD32, the **Host
  CD drive** row steps through *Off* and the host's drives, and picking one
  puts it in place of the CD image. The drive rows of the SCSI, IDE and
  Lide pages pick image files only; to put a host drive on one of those
  buses, write its name into the configuration file as shown above.
- **During a session:** on a machine with a CD drive, the main menu's **CD
  Drive** category lists the host's drives. Picking one ejects the current
  disc and puts the host drive's disc in, and **Eject Disc** takes it out.
  The status bar's CD button still loads image files.

## Changing discs

While its disc is in the emulated drive, Copperline holds the host drive
open, and Linux and macOS will not eject a disc from their own menus while
another program has it open. To change discs:

1. Eject the disc in Copperline: the status bar's CD eject button, or **CD
   Drive -> Eject Disc**. This lets the host drive go.
2. Eject and change the disc on the host.
3. Pick the drive again from **CD Drive**.

If the guest reads the drive again after an eject while the same disc is
still in it, Copperline opens the drive again. If a different disc is in it,
the reads fail until the disc is put in through the menu.

A drive's own eject button can still change the disc behind Copperline's
back on Windows and Linux. Copperline notices on the guest's next reads,
forgets everything it had read from the old disc, and fails the reads until
the new disc is put in from **CD Drive**. Putting the old disc back makes
it readable again. Two discs with the same tracks, such as two releases of
the same data disc, are told apart by their volume descriptors.
If Copperline cannot read the descriptor when you insert a data disc,
you can still use its readable sectors while the drive stays open.
Rewind, run-ahead and reverse debugging can use that same open drive.
Copperline cannot verify that disc after eject or when loading a save
state. Insert it again from **CD Drive** for a new session. Audio-only
discs are matched by their track layout.

## Permissions

- **Windows:** no administrator rights are needed. The CD-ROM driver lets
  any logged-in user read a disc.
- **Linux:** desktop distributions give the logged-in user access to the
  drive. Otherwise add your user to the group that owns the device (see
  `ls -l /dev/sr0`, usually `cdrom` or `optical`) and log in again.
- **macOS:** the first time a disc is opened, the system's `authopen`
  prompt asks for permission, as it does for a [host disk](host-disks.md).
  The volume macOS mounted from the disc stays mounted beside the guest.

## What is read

- **Data tracks** are read as their 2048 bytes of user data, which every drive
  supports. On a CD-ROM XA disc, such as a Video CD for the CD32's FMV
  module, the sectors are read in Mode 2 so that Form 2 data arrives whole.
  A drive that will not read Mode 2 falls back to plain user data. That is
  enough for the disc's files but not for its Form 2 video.
- **Audio tracks** are read as CD-DA, for the guest to play.
- **Sector headers and error correction** that the guest asks for are
  generated, as they are for a cooked image. The subcode Q channel (the
  playback position) is regenerated from the table of contents. The R-W
  channels are not read, so a CD+G disc's graphics need an image that
  stored them (see [`[cd]`](configuration.md#cd-config)).
- **DVDs** read as one data track of 2048-byte sectors.

Reads go through a cache that a background thread keeps filled ahead of the
guest, so streaming data or audio does not wait on the drive. A seek still
waits for it, typically a few hundred milliseconds, and a drive that has to
spin up first can pause the emulation for a second or two. Emulated timing
is unaffected: the guest sees exactly what an image of the same disc gives
it.

## Save states and netplay

A save state records the drive's name, the disc's layout and its volume
descriptor. Loading the state opens the drive again, and fails rather than
resuming if the disc in it is not the one the state was saved with. A state
saved with the emulated drive's tray open (the disc ejected in Copperline,
or a swap under way) does not need the old disc: the drive is opened only
if the guest reads that disc again.

Netplay refuses host CD drives, as it refuses CD images.
