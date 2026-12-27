# Networking

Copperline gives emulated Amigas three ways to talk over a network. Pick the
one that matches what you want to run:

| Option | Config section | Guest software needed | Best for |
|---|---|---|---|
| **HostSocket** | `[hostsocket]` | None (`bsdsocket.library` autoboots from ROM) | Everyday internet access: Aminet tools, browsers, IRC, FTP, MQTT, online games |
| **A2065 Ethernet** | `[a2065]` | Guest TCP/IP stack (AmiTCP, Miami, Roadshow) + `a2065.device` | Testing real SANA-II drivers, Amiga TCP/IP stacks, LAN/IPv6/multicast |
| **Hayes AT Modem** | `[serial] mode = "modem"` | Serial terminal (Term, NComm, JRComm) | Dialing telnet BBSes over TCP (see [Modem](modem.md)) |

```{warning}
Host networking (`nat`, `bridge`, and `host` backends) is **non-deterministic**:
inbound packets arrive on the host's schedule rather than the emulated clock,
so active network traffic breaks byte-identical replay and save-state
reproducibility. Use `net = "loopback"` or `net = "none"` for deterministic
automated tests.
```

## HostSocket (`[hostsocket]`) — zero-setup `bsdsocket.library`

`[hostsocket]` fits Copperline's bundled HostSocket board, providing
`bsdsocket.library` directly from an autoboot ROM on Kickstart 1.3 through 3.x
and on the bundled AROS ROM. You do not need to install or configure AmiTCP or
Roadshow inside the Amiga.

```toml
[hostsocket]
net = "nat"                   # "nat", "host", "bridge", "loopback", or "none"
# interface = "en0"           # required for "bridge"
# address = "192.168.1.50/24" # static LAN IP/prefix; only for "bridge"
# gateway = "192.168.1.1"     # LAN default gateway; only for "bridge"
# resolver = "host"           # "host" (default) or "dns"
# dns_server = "10.0.2.3"     # used when resolver = "dns" or for PTR lookups
# hostname = "amiga"          # cosmetic gethostname() value
```

Command-line override: `--hostsocket-net BACKEND`. In the launcher, open
**I/O Ports -> Networking**.

```{warning}
Do not enable `[hostsocket]` at the same time as a guest TCP/IP stack (AmiTCP,
Roadshow, Miami): both register `bsdsocket.library`, leaving which one
applications open undefined.
```

### Choosing a HostSocket backend

- **`nat` (easiest outbound internet):** Runs an embedded TCP/IP stack behind a
  virtual NAT gateway with no host privileges or IP setup required. Outbound
  IPv4 TCP/UDP and `gethostbyname()` work out of the box. Connections to the
  gateway `10.0.2.2` reach the host's `127.0.0.1`.
- **`host` (share the host's network, including inbound servers):** Maps each
  guest TCP/UDP socket directly to a real host OS socket (as WinUAE and
  Amiberry do). Outbound connections work with zero setup, and a guest calling
  `bind()`/`listen()`/`accept()` binds a real host port without needing bridge
  privileges. `interface`, `address`, and `gateway` are rejected under
  `"host"`. Raw ICMP (ping) stays on the board's internal loopback interface.
  Because sockets are the host's own, guest code can reach `127.0.0.1` and a
  wildcard server listens on all host interfaces.
- **`bridge` (real LAN IP address):** Attaches Ethernet frames directly to a
  host network adapter (see [Bridge setup by operating system](#bridge-setup-by-operating-system)).
  There is no DHCP client, so set static `address` and `gateway` matching your
  LAN (leaving them at the `10.0.2.15/24` / `10.0.2.2` defaults will not route
  on a physical LAN).
- **`loopback` (deterministic testing):** The guest talks only to `127.0.0.1`
  with byte-identical replay. Host DNS is rejected under `"loopback"`.
- **`none`:** Board fitted with a disconnected wire.

### DNS resolution (`resolver` and `dns_server`)

By default under `"nat"`, `"bridge"`, and `"host"`, `resolver = "host"` answers
`gethostbyname()` via the host OS's resolver with no `dns_server` needed. Set
`resolver = "dns"` to send real DNS queries from the embedded stack to
`dns_server` (useful for a private DNS server on a bridged LAN; ineffective
under `net = "host"`). Reverse lookups (`gethostbyaddr()`) always send a PTR
query to `dns_server`.

Save states preserve board state and socket tables, but live external TCP/UDP
connections drop on restore (under `"host"`, restored sockets come back closed).

## A2065 Ethernet (`[a2065]`) — hardware LANCE NIC

`[a2065]` fits a Commodore A2065 Zorro II Ethernet board (Am7990 LANCE) driven
by AmigaOS SANA-II `a2065.device`. Use this when you want to run a real Amiga
TCP/IP stack (AmiTCP, Miami, Roadshow) or test SANA-II/multicast/IPv6 drivers.

```toml
[a2065]
net = "nat"          # "nat", "bridge", "loopback", or "none"
# interface = "en0"  # required for "bridge"
```

Command-line overrides: `--a2065-net BACKEND`, `--a2065-interface NAME`
(implies `bridge`), and `--list-net-interfaces` to print valid adapter names.

### A2065 backends and guest IP settings

- **`nat`:** Zero-privilege userspace NAT gateway. Configure your guest TCP/IP
  stack via BOOTP/DHCP or statically:

  | Setting | Value |
  |---|---|
  | IP address | `10.0.2.15` |
  | Netmask | `255.255.255.0` |
  | Gateway | `10.0.2.2` |
  | DNS server | `10.0.2.3` |

  Limitations: outbound IPv4 only (no inbound port forwards or IP
  fragmentation); TCP/UDP to `10.0.2.2` reaches the host's `127.0.0.1`; ICMP
  echo is answered locally by the gateway for any destination (a ping reply
  proves NAT is up, not that the remote host is reachable).
- **`bridge`:** Direct Layer-2 Ethernet frames on `interface`. LAN DHCP, ARP,
  IPv4, and IPv6 work like a physical Amiga on the LAN. Reaching the host's own
  IP through the same adapter is OS/driver-dependent; Wi-Fi adapters are
  best-effort because many access points drop frames from a second source MAC.
- **`loopback`:** Echoes transmitted frames back (including multicast, which
  can trigger IPv6 duplicate-address detection; use `none` for isolated address
  tests).
- **`none`:** Card fitted, cable unplugged.

The LANCE receiver filters by station MAC, broadcast, and the 64-bit reflected
CRC multicast hash unless `MODE.PROM` is enabled (polling at most 128 inbound
frames per tick so busy LANs cannot stall the emulator).

(bridge-setup-by-operating-system)=
## Bridge setup by operating system

Bridged mode (`net = "bridge"`) sends raw Layer-2 frames on a host adapter.
Startup and save-state loads fail cleanly rather than silently falling back to
NAT if the adapter cannot be opened. Run `copperline --list-net-interfaces` to
see the exact adapter names to pass in `interface`.

### Windows

Install [Npcap](https://npcap.com/). Copperline loads Npcap from the Windows
system directory only when bridge mode is selected; NAT and HostSocket `host`
mode do not require it.

### macOS

Copperline uses macOS's built-in `/dev/bpf` packet-capture interface. Your user
account must have read/write permission on `/dev/bpf*` (for example via the
standard `access_bpf` group setup used by Wireshark).

### Linux

Copperline tries `AF_PACKET` directly first. For unprivileged desktop users,
install the small companion helper that holds only `CAP_NET_RAW`, opens and
filters the socket, and passes the file descriptor back to Copperline:

```sh
copperline --install-net-helper
```

Log out and back in once so membership in the `copperline-net` group takes
effect. Use `copperline --net-helper-status` to verify the helper and
`copperline --uninstall-net-helper` to remove it. The helper never runs as root
and never pumps packet data.

For implementation details and Zorro autoconfig identities of the built-in
network boards, see [Zorro internals](../internals/zorro.md).
