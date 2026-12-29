# WrtCtrl for Linux phones

[![Tests](https://github.com/VoidedKN0X/WrtCtrl-Linux/actions/workflows/ci.yml/badge.svg?branch=main&event=push)](https://github.com/VoidedKN0X/WrtCtrl-Linux/actions/workflows/ci.yml) [![Latest release](https://img.shields.io/github/v/release/VoidedKN0X/WrtCtrl-Linux?label=release)](https://github.com/VoidedKN0X/WrtCtrl-Linux/releases/latest) [![License: GPL-3.0](https://img.shields.io/badge/license-GPL--3.0-blue)](LICENSE)

A native GTK4/libadwaita version of [WrtCtrl](https://github.com/VoidedKN0X/WrtCtrl), the app that
manages your [OpenWrt](https://openwrt.org) router, for Linux phones (postmarketOS/Alpine, Phosh).
Written in Rust against the same ubus JSON-RPC API LuCI uses, with the Ctrl series look of the
Android app. No Android runtime, no emulation, no web view.

## Screenshots

<p><img src="data/screenshots/1-overview.png" width="200" alt="Your OpenWrt router at a glance"> <img src="data/screenshots/2-clients.png" width="200" alt="Clients on your network"> <img src="data/screenshots/3-network.png" width="200" alt="Network settings"></p>

## Features

Everything WrtCtrl for Android does, on a Linux phone:

- **Overview**: model, OpenWrt version, kernel, uptime, load, CPU, memory, temperature and storage;
  WAN status, public IP (read from the router itself), gateway, DNS and IPv6; a live WAN throughput
  ring and graph; the Wi-Fi radios; and an attention list for WAN down, a radio off, low memory,
  storage almost full, package updates and unapplied changes.
- **Clients**: every device on your network, from DHCP leases, host hints, the neighbour table and
  Wi-Fi, with vendor (from a list built into the app, no online lookup), connection type, signal and
  lease expiry; search, sort (name, IP, online, signal) and filter (online, wired, band). Each
  device's page has its signal and rate history, a **bandwidth graph** (data use per day or month with
  nlbwmon, or a live rate from the connection table without it), and actions: make its lease static,
  disconnect it from Wi-Fi, **block it from the internet** (Reject or Drop, all the time or on a
  schedule with start and stop times and weekdays, with undo, and a second confirmation before
  blocking the phone you're using), wake it (Wake-on-LAN with etherwake), your own nickname and
  notes, and **Open in AdCtrl** when AdCtrl is installed. **Blocked devices** lists every device
  WrtCtrl blocks, with Unblock; blocking only ever touches WrtCtrl's own firewall rules (named
  `WrtCtrl block …`).
- **Network**: Wi-Fi networks (on/off, name and password, and a **QR code** a visitor's phone scans to
  join: made on your phone, shown only when you ask for it) and a **guest network** switch, DHCP leases
  and static leases, **DHCP options** per address pool, **port forwards**, interfaces with their
  traffic counters and restart, the **firewall** (default policies, zones and what they forward to,
  and **traffic rules**: add, change, delete, and switch each on or off), **local hostnames** (add, edit, remove), and **ping
  and traceroute** run from the router.
- **What your router has, when it has it**: **Tailscale** (state, the devices of your tailnet, and the
  **exit node** the router uses), **WireGuard** (interfaces and peers with their last handshake and
  traffic, and a switch per peer), **dynamic DNS** status, **multi-WAN** status with mwan3, and
  **Open in AdCtrl** in a DNS section when AdGuard Home runs on the router and AdCtrl is on the phone.
- **System**: services (start, stop, restart, reload, enable, disable), package updates (with `apk`
  or `opkg`), a **firmware check** (the router asks OpenWrt's upgrade server; WrtCtrl never installs
  firmware), installing the optional packages it uses, the system log with search and filters,
  reboot (type the hostname) and **config backups** saved to a file you choose.
- **History** on the System tab, when `luci-app-statistics` runs on the router: graphs of the
  processor, load, memory, traffic per interface, temperature, connections and ping over the last
  hour to year.
- **Changes that could cut you off are undone automatically**: Wi-Fi, DHCP and firewall changes
  (port forwards, firewall rules, hostnames, DHCP options, WireGuard peers, blocking) are applied with
  OpenWrt's rollback and a 30-second countdown with **Undo now**. If WrtCtrl can't reach the router
  afterwards, the router puts the old settings back by itself. Restarting the LAN or WAN and
  rebooting ask you to type the name first.
- **Notifications**: router unreachable, WAN down or back up, a new device, and a daily
  package-update digest, from WrtCtrl's own background checks (every 15, 30, 60 or 120 minutes),
  woken at once by **push through your self-hosted ntfy** (from the router's hotplug scripts, see
  below).
- **App shortcuts** (long-press the icon in the app grid): Clients, Guest Wi-Fi and Reboot (it still
  asks for the hostname).
- **Several routers**, such as a main router and a dumb access point, with a list of what each login
  is allowed to do; anything it can't do is greyed out.
- **Export and import** of WrtCtrl's settings and your list of routers (names, addresses, usernames)
  in the Android app's file format. Passwords, the app lock, trusted certificates and device
  nicknames are never in the file; an import only adds routers you don't have yet, asks before
  adding an `http://` router, and never switches off the app lock or hiding.
- **Safe by design**: read-only mode per router that blocks every change at the connection level,
  certificate pinning, plain HTTP only for an address you accepted after a warning, redirects never
  followed, router passwords and sessions encrypted with a key in the keyring (gnome-keyring),
  device nicknames and notes and the background checks' list of devices encrypted at rest (never
  deleted or overwritten when they can't be opened: **Try again** or **Start empty**), and the **app
  lock** with its own PIN (600,000 rounds of PBKDF2), fingerprint unlock through fprintd, a wait after
  wrong PINs that survives restarts, "lock again" timing, **Confirm changes** before anything changes
  a router, **Background checks while locked**, and "Forgot PIN?",
  which asks for the phone's own password and erases everything WrtCtrl keeps here, the lock last.
- **Ctrl Tonal look**, as in WrtCtrl for Android: every screen built from deep tones of one colour
  family (soft light ones in light mode), cards and settings lists as solid rounded blocks one tone above
  the background with icons in small tiles, the WAN download speed in a glowing ring on Overview, and the
  floating pill tab bar (see-through in the bar tone over a blur of what scrolls under it; the selected tab on a soft accent block with its
  name). System, Light, Dark and Pure black themes; **Colour from wallpaper** (on by default) takes the
  tones from the phone's accent colour, otherwise from WrtCtrl's violet; **Reduce transparency** makes the
  tab bar solid. The system fonts only. A tablet layout, and
  English, Dutch, French and German following the phone's language.
- **Short vibrations** when you switch tabs, flip a switch or type your PIN; a firmer one after a wrong
  PIN. They follow the phone's own feedback setting (feedbackd): on silent nothing vibrates. The app has
  no switch of its own for them.
- **A hidden easter egg** on the Wi-Fi screen.

## Install on your phone (postmarketOS / Alpine, aarch64)

**With apk (recommended).** Add the [Ctrl apk repository](https://github.com/VoidedKN0X/ctrl-apk) to the phone once (three commands, in its README), then:

```sh
sudo apk add wrtctrl
```

It installs in `/usr` with everything it needs, and updates with the rest of the system (`sudo apk upgrade`, or GNOME Software's updates).

**Or by hand, from a release:**

Download `WrtCtrl-Linux-<version>-aarch64-alpine.tar.gz` from the
[latest release](https://github.com/VoidedKN0X/WrtCtrl-Linux/releases/latest), then on the phone:

```sh
sudo apk add gtk4.0 libadwaita gnome-keyring
tar xzf WrtCtrl-Linux-*-aarch64-alpine.tar.gz && cd WrtCtrl-Linux-*-aarch64-alpine
sh install.sh
```

Open WrtCtrl and enter your router's address, like `192.168.1.1` (without a scheme WrtCtrl uses
plain HTTP on port 80, how OpenWrt serves LuCI; it asks before the first unencrypted connection) or
`https://router.lan`. Sign in with the rpcd login (see below). With HTTPS and the router's
self-signed certificate, compare the fingerprint WrtCtrl shows with
`openssl x509 -in /etc/uhttpd.crt -noout -fingerprint -sha256` on the router, then tap **Trust**.

## Built by GitHub

**Built by GitHub, not on a personal computer.** Releases are built by [GitHub Actions](.github/workflows/ci.yml)
from the code in this repository, natively on aarch64 in Alpine edge, after the tests pass; the job that
builds has no secrets and the job that publishes runs none of the app's code.

**Check a download.** Compare `sha256sum WrtCtrl-Linux-<version>-aarch64-alpine.tar.gz` with the SHA-256 in
the release notes, and check where it was built with the [GitHub CLI](https://cli.github.com/):
`gh attestation verify WrtCtrl-Linux-<version>-aarch64-alpine.tar.gz -R VoidedKN0X/WrtCtrl-Linux --signer-workflow VoidedKN0X/ctrl-apk/.github/workflows/app-release.yml`
(the release workflow is shared by all Ctrl apps and lives in the Ctrl apk repository).

## Recommended router setup

WrtCtrl signs in to rpcd like LuCI does. Root works, but a dedicated login with only the permissions
WrtCtrl needs is safer. Copy this to the router as `/usr/share/rpcd/acl.d/wrtctrl.json` (the same file
as for the Android app; it holds a read-only profile and an operator profile):

```json
{
  "wrtctrl-read": {
    "description": "WrtCtrl: read-only access",
    "read": {
      "ubus": {
        "system": [
          "board",
          "info"
        ],
        "network.interface": [
          "dump"
        ],
        "network.device": [
          "status"
        ],
        "luci-rpc": [
          "getBoardJSON",
          "getHostHints",
          "getDHCPLeases",
          "getNetworkDevices",
          "getWirelessDevices"
        ],
        "luci": [
          "getVersion",
          "getMountPoints",
          "getInitList",
          "getConntrackList"
        ],
        "iwinfo": [
          "devices",
          "info",
          "assoclist"
        ],
        "rc": [
          "list"
        ],
        "log": [
          "read"
        ],
        "luci.wireguard": [
          "getWgInstances"
        ],
        "luci.ddns": [
          "get_services_status"
        ],
        "mwan3": [
          "status"
        ],
        "uci": [
          "get",
          "changes"
        ],
        "file": [
          "read",
          "stat",
          "list",
          "exec"
        ]
      },
      "uci": [
        "system",
        "network",
        "wireless",
        "dhcp",
        "firewall",
        "ddns",
        "luci_statistics"
      ],
      "file": {
        "/proc/stat": [
          "read"
        ],
        "/sys/class/thermal/thermal_zone*/temp": [
          "read"
        ],
        "/sys/class/thermal/thermal_zone*/type": [
          "read"
        ],
        "/usr/bin/apk": [
          "list"
        ],
        "/usr/sbin/nlbw": [
          "list"
        ],
        "/usr/bin/etherwake": [
          "list"
        ],
        "/usr/sbin/collectd": [
          "list"
        ],
        "/sbin/ip -4 -j neigh show": [
          "exec"
        ],
        "/sbin/ip -6 -j neigh show": [
          "exec"
        ],
        "/usr/bin/apk list --upgradable": [
          "exec"
        ],
        "/bin/opkg list-upgradable": [
          "exec"
        ],
        "/usr/bin/rrdtool": [
          "list"
        ],
        "/tmp/rrd": [
          "list"
        ],
        "/tmp/rrd/*": [
          "list"
        ],
        "/usr/bin/rrdtool fetch /tmp/rrd/* AVERAGE -r * -s *": [
          "exec"
        ],
        "/usr/sbin/nlbw -c json -g mac": [
          "exec"
        ],
        "/usr/sbin/nlbw -c list": [
          "exec"
        ],
        "/usr/sbin/nlbw -c json -g mac -t *": [
          "exec"
        ],
        "/usr/bin/AdGuardHome": [
          "list"
        ],
        "/opt/AdGuardHome/AdGuardHome": [
          "list"
        ],
        "/usr/sbin/tailscale status --json": [
          "exec"
        ],
        "/bin/uclient-fetch -q -T 15 -O - https://sysupgrade.openwrt.org/api/v1/overview": [
          "exec"
        ],
        "/bin/ping -4 -c 5 -W 1 *": [
          "exec"
        ],
        "/usr/bin/ping -4 -c 5 -W 1 *": [
          "exec"
        ],
        "/bin/ping6 -6 -c 5 *": [
          "exec"
        ],
        "/usr/bin/ping6 -6 -c 5 *": [
          "exec"
        ],
        "/usr/bin/traceroute -4 -q 1 -w 1 -n -m 20 *": [
          "exec"
        ],
        "/bin/traceroute -4 -q 1 -w 1 -n -m 20 *": [
          "exec"
        ],
        "/usr/bin/traceroute6 -q 1 -w 1 -n -m 20 *": [
          "exec"
        ],
        "/bin/traceroute6 -q 1 -w 1 -n -m 20 *": [
          "exec"
        ]
      }
    }
  },
  "wrtctrl-operator": {
    "description": "WrtCtrl: Wi-Fi, DHCP, port forwards, firewall rules, hostnames, blocking, interfaces, WireGuard peers, Tailscale exit node, services, packages, backup and reboot",
    "read": {
      "cgi-io": [
        "backup"
      ]
    },
    "write": {
      "ubus": {
        "system": [
          "reboot"
        ],
        "network.interface.*": [
          "up",
          "down"
        ],
        "hostapd.*": [
          "del_client"
        ],
        "rc": [
          "init"
        ],
        "uci": [
          "set",
          "add",
          "delete",
          "rename",
          "order",
          "apply",
          "confirm",
          "rollback",
          "revert"
        ],
        "file": [
          "exec"
        ]
      },
      "uci": [
        "wireless",
        "dhcp",
        "firewall",
        "network"
      ],
      "file": {
        "/usr/sbin/tailscale set --exit-node=*": [
          "exec"
        ],
        "/usr/libexec/package-manager-call update": [
          "exec"
        ],
        "/usr/libexec/package-manager-call upgrade *": [
          "exec"
        ],
        "/usr/libexec/package-manager-call install *": [
          "exec"
        ],
        "/usr/bin/etherwake -D -i * *": [
          "exec"
        ]
      }
    }
  }
}
```


Make a password hash on the router with `uhttpd -m 'a-long-random-password'` and add the login to
`/etc/config/rpcd`:

```
config login
	option username 'wrtctrl'
	option password '$1$...the hash...'
	list read 'wrtctrl-read'
	list write 'wrtctrl-operator'
```

Leave out the `list write` line for a read-only login, then run `/etc/init.d/rpcd restart`. If you
set this up before the History graphs came, copy the file again: they need its `rrdtool fetch` line.
That goes for signing in as root too: rpcd only runs the commands a permission file names, and the
one luci-app-statistics brings allows `rrdtool graph` only. The
[Android README](https://github.com/VoidedKN0X/WrtCtrl#recommended-router-setup) explains every
entry and the optional packages (nlbwmon, etherwake, luci-app-statistics, tailscale,
luci-proto-wireguard, luci-app-ddns, mwan3, AdGuard Home).

### Push through ntfy

Under Settings › Notifications, turn on **Check in the background** and **Check when ntfy pushes**,
and enter your ntfy server. WrtCtrl makes its own secret topic, listens on it, and shows the **push
address** (tap to copy; treat it like a password). Put it in the router's hotplug scripts, for the
WAN as `/etc/hotplug.d/iface/99-wrtctrl`:

```sh
#!/bin/sh
PUSH='https://ntfy.example.com/upAbC123?up=1'
[ "$INTERFACE" = wan ] || exit 0
case "$ACTION" in
  ifup|ifdown) uclient-fetch -q -O /dev/null --post-data="wan $ACTION" "$PUSH" ;;
esac
```

and for new DHCP leases as `/etc/hotplug.d/dhcp/99-wrtctrl`:

```sh
#!/bin/sh
PUSH='https://ntfy.example.com/upAbC123?up=1'
[ "$ACTION" = add ] || exit 0
uclient-fetch -q -O /dev/null --post-data="lease" "$PUSH"
```

A push is only a wake-up call: WrtCtrl ignores what it says and checks your routers, at most once a
minute. With notifications on, WrtCtrl keeps running with its window closed and starts when you log
in (an autostart entry with `--background`). Turn **Run in the background** off (Notifications) and WrtCtrl ends with its window and doesn't start at login (notifications only while it's open). With [NtfyCtrl](https://github.com/VoidedKN0X/NtfyCtrl-Linux) installed and switched on, WrtCtrl doesn't keep running for the checks: NtfyCtrl's small service wakes it for each push or check.

## Privacy

WrtCtrl has no server of its own and no analytics. It only talks to:

- **the OpenWrt routers you add**; the firmware check is done by the router itself
- **your ntfy server**, only when you turn on push

The links on the You page and the links you tap open in your browser.

## Security

Found a security problem? Please don't open a public issue: [report it privately](https://github.com/VoidedKN0X/WrtCtrl-Linux/security/advisories/new). [SECURITY.md](SECURITY.md) says what counts, which versions get fixes and how releases are built and protected.

## Not possible on Phosh

**Hide in screenshots**, **Hide in recent apps** and keeping the sign-in,
Wi-Fi password, PIN and push address screens out of screenshots (apps can't hide themselves from
screenshots or the app switcher there; the two switches are still kept in exported settings files),
hiding other apps' floating windows over confirmations (Phosh has none), marking a copied push address
as sensitive for clipboard previews, the Android battery-optimisation rows and the ntfy app's battery
note (Linux has no per-app battery limits; WrtCtrl keeps running in the background and starts at login
while background checks are on), the notification permission prompt and notification channels, hiding
notification text on the lock screen (that's Phosh's own setting), Android's
app shortcuts menu (the desktop file's actions take their place), and the Android Keystore (secrets and keys live in the keyring instead). On Android the ntfy app receives pushes; here WrtCtrl
subscribes to your ntfy server itself. **Colour from wallpaper**: Phosh offers apps no wallpaper colours
(Material You), so WrtCtrl works its tones out from the accent colour chosen in the phone's settings
(libadwaita's system accent) the same way Android does from its own colour.
**The app icon** is the Android one on its dark tile: a desktop icon can't switch between the light and
dark tile with the theme, and Phosh has no themed (monochrome) icons.

## Development

Building from source and testing: [DEVELOPMENT.md](DEVELOPMENT.md).

## Support the project

WrtCtrl is free and open source. If it's useful to you, you can support development on [GitHub Sponsors](https://github.com/sponsors/VoidedKN0X). Bugs and ideas are welcome in the [issue tracker](https://github.com/VoidedKN0X/WrtCtrl-Linux/issues). Starring the repo helps too.

## The Ctrl series

Native apps for self-hosted services and everyday tools, all with the same design. Most of them exist for Android and for Linux phones (postmarketOS / Phosh). The Android apps install from their Releases page or the [CtrlF-Droid](https://github.com/VoidedKN0X/CtrlF-Droid) F-Droid repo, the Linux apps with apk from the [Ctrl apk repository](https://github.com/VoidedKN0X/ctrl-apk).

| App | What it's for | Android | Linux |
| --- | --- | --- | --- |
| AdCtrl | Control your AdGuard Home DNS server | [AdCtrl](https://github.com/VoidedKN0X/AdCtrl) | [AdCtrl-Linux](https://github.com/VoidedKN0X/AdCtrl-Linux) |
| ArrCtrl | Radarr, Sonarr, Prowlarr, Bazarr, qBittorrent, autobrr and Cleanuparr in one app | [ArrCtrl](https://github.com/VoidedKN0X/ArrCtrl) | [ArrCtrl-Linux](https://github.com/VoidedKN0X/ArrCtrl-Linux) |
| AskCtrl | Chat with Claude, OpenAI and your own AI servers, with your own keys | [AskCtrl](https://github.com/VoidedKN0X/AskCtrl) | [AskCtrl-Linux](https://github.com/VoidedKN0X/AskCtrl-Linux) |
| AuthCtrl | Offline two-factor authenticator with an encrypted vault | [AuthCtrl](https://github.com/VoidedKN0X/AuthCtrl) | [AuthCtrl-Linux](https://github.com/VoidedKN0X/AuthCtrl-Linux) |
| BeamCtrl | TV remote for phones with an IR blaster | [BeamCtrl](https://github.com/VoidedKN0X/BeamCtrl) | – |
| BinCtrl | Waste collection calendar for Belgium, with reminders | [BinCtrl](https://github.com/VoidedKN0X/BinCtrl) | [BinCtrl-Linux](https://github.com/VoidedKN0X/BinCtrl-Linux) |
| CallCtrl | Phone app: dialer, call history and in-call screen | [CallCtrl](https://github.com/VoidedKN0X/CallCtrl) | – |
| CameraCtrl | Private camera with RAW (DNG) on every lens | [CameraCtrl](https://github.com/VoidedKN0X/CameraCtrl) | [CameraCtrl-Linux](https://github.com/VoidedKN0X/CameraCtrl-Linux) |
| ChatCtrl | Matrix chat client for matrix.org and self-hosted Synapse | [ChatCtrl](https://github.com/VoidedKN0X/ChatCtrl) | [ChatCtrl-Linux](https://github.com/VoidedKN0X/ChatCtrl-Linux) |
| ClockCtrl | Alarms, timers, stopwatch and world clock | [ClockCtrl](https://github.com/VoidedKN0X/ClockCtrl) | [ClockCtrl-Linux](https://github.com/VoidedKN0X/ClockCtrl-Linux) |
| ContactCtrl | Contacts: browse, edit, import and export | [ContactCtrl](https://github.com/VoidedKN0X/ContactCtrl) | – |
| CordCtrl | Unofficial, native Discord client | [CordCtrl](https://github.com/VoidedKN0X/CordCtrl) | [CordCtrl-Linux](https://github.com/VoidedKN0X/CordCtrl-Linux) |
| CraftyCtrl | Manage Minecraft servers on Crafty Controller | [CraftyCtrl](https://github.com/VoidedKN0X/CraftyCtrl) | [CraftyCtrl-Linux](https://github.com/VoidedKN0X/CraftyCtrl-Linux) |
| DateCtrl | Calendar for the calendars on your phone and your accounts | [DateCtrl](https://github.com/VoidedKN0X/DateCtrl) | [DateCtrl-Linux](https://github.com/VoidedKN0X/DateCtrl-Linux) |
| DiagCtrl | Offline phone tests and reports | [DiagCtrl](https://github.com/VoidedKN0X/DiagCtrl) | – |
| DocCtrl | Private, offline viewer for PDFs, e-books and comics | [DocCtrl](https://github.com/VoidedKN0X/DocCtrl) | [DocCtrl-Linux](https://github.com/VoidedKN0X/DocCtrl-Linux) |
| FilesCtrl | File manager with NFS, SMB, SFTP, FTP and WebDAV | [FilesCtrl](https://github.com/VoidedKN0X/FilesCtrl) | [FilesCtrl-Linux](https://github.com/VoidedKN0X/FilesCtrl-Linux) |
| FluxCtrl | Native Fluxer chat client with voice and video calls | [FluxCtrl](https://github.com/VoidedKN0X/FluxCtrl) | [FluxCtrl-Linux](https://github.com/VoidedKN0X/FluxCtrl-Linux) |
| FrigateCtrl | Watch and review your Frigate NVR cameras | [FrigateCtrl](https://github.com/VoidedKN0X/FrigateCtrl) | [FrigateCtrl-Linux](https://github.com/VoidedKN0X/FrigateCtrl-Linux) |
| GalleryCtrl | Private, offline gallery with an encrypted vault | [GalleryCtrl](https://github.com/VoidedKN0X/GalleryCtrl) | [GalleryCtrl-Linux](https://github.com/VoidedKN0X/GalleryCtrl-Linux) |
| HomeCtrl | Native app for your Home Assistant | [HomeCtrl](https://github.com/VoidedKN0X/HomeCtrl) | [HomeCtrl-Linux](https://github.com/VoidedKN0X/HomeCtrl-Linux) |
| ImmichCtrl | Photos and backup for your Immich server | [ImmichCtrl](https://github.com/VoidedKN0X/ImmichCtrl) | [ImmichCtrl-Linux](https://github.com/VoidedKN0X/ImmichCtrl-Linux) |
| JellyCtrl | Movies, shows, music and Live TV from Jellyfin | [JellyCtrl](https://github.com/VoidedKN0X/JellyCtrl) | [JellyCtrl-Linux](https://github.com/VoidedKN0X/JellyCtrl-Linux) |
| LijnCtrl | Live De Lijn bus and tram departures | [LijnCtrl](https://github.com/VoidedKN0X/LijnCtrl) | [LijnCtrl-Linux](https://github.com/VoidedKN0X/LijnCtrl-Linux) |
| LinkCtrl | Connect your phone and computer (KDE Connect) | [LinkCtrl](https://github.com/VoidedKN0X/LinkCtrl) | [LinkCtrl-Linux](https://github.com/VoidedKN0X/LinkCtrl-Linux) |
| LumenCtrl | Private, offline photo and video editor | [LumenCtrl](https://github.com/VoidedKN0X/LumenCtrl) | [LumenCtrl-Linux](https://github.com/VoidedKN0X/LumenCtrl-Linux) |
| MailCtrl | Email for Gmail and Proton Mail | [MailCtrl](https://github.com/VoidedKN0X/MailCtrl) | [MailCtrl-Linux](https://github.com/VoidedKN0X/MailCtrl-Linux) |
| MapsCtrl | Private, offline maps and navigation | [MapsCtrl](https://github.com/VoidedKN0X/MapsCtrl) | [MapsCtrl-Linux](https://github.com/VoidedKN0X/MapsCtrl-Linux) |
| MemoCtrl | Notes on your Memos server | [MemoCtrl](https://github.com/VoidedKN0X/MemoCtrl) | [MemoCtrl-Linux](https://github.com/VoidedKN0X/MemoCtrl-Linux) |
| NaviCtrl | Music player for Navidrome servers | [NaviCtrl](https://github.com/VoidedKN0X/NaviCtrl) | [NaviCtrl-Linux](https://github.com/VoidedKN0X/NaviCtrl-Linux) |
| NtfyCtrl | Shared ntfy push service for the Ctrl apps, with topics and history | – | [NtfyCtrl-Linux](https://github.com/VoidedKN0X/NtfyCtrl-Linux) |
| PaperCtrl | Scan and browse documents on Paperless-ngx | [PaperCtrl](https://github.com/VoidedKN0X/PaperCtrl) | [PaperCtrl-Linux](https://github.com/VoidedKN0X/PaperCtrl-Linux) |
| PrintCtrl | Bambu Lab printers through Bambuddy, and Spoolman spools | [PrintCtrl](https://github.com/VoidedKN0X/PrintCtrl) | [PrintCtrl-Linux](https://github.com/VoidedKN0X/PrintCtrl-Linux) |
| ProxCtrl | Manage your Proxmox VE server | [ProxCtrl](https://github.com/VoidedKN0X/ProxCtrl) | [ProxCtrl-Linux](https://github.com/VoidedKN0X/ProxCtrl-Linux) |
| RecorderCtrl | Private, offline voice recorder | [RecorderCtrl](https://github.com/VoidedKN0X/RecorderCtrl) | [RecorderCtrl-Linux](https://github.com/VoidedKN0X/RecorderCtrl-Linux) |
| ReelCtrl | Video and music player for the files on your phone and network streams | [ReelCtrl](https://github.com/VoidedKN0X/ReelCtrl) | [ReelCtrl-Linux](https://github.com/VoidedKN0X/ReelCtrl-Linux) |
| RideCtrl | Offline maintenance, fuel and mod log for your vehicles | [RideCtrl](https://github.com/VoidedKN0X/RideCtrl) | [RideCtrl-Linux](https://github.com/VoidedKN0X/RideCtrl-Linux) |
| SeerrCtrl | Request movies and shows on Seerr / Jellyseerr | [SeerrCtrl](https://github.com/VoidedKN0X/SeerrCtrl) | [SeerrCtrl-Linux](https://github.com/VoidedKN0X/SeerrCtrl-Linux) |
| SendCtrl | Send files and text to nearby devices with LocalSend | [SendCtrl](https://github.com/VoidedKN0X/SendCtrl) | [SendCtrl-Linux](https://github.com/VoidedKN0X/SendCtrl-Linux) |
| ShutterCtrl | Remote control and photo transfer for Canon cameras | [ShutterCtrl](https://github.com/VoidedKN0X/ShutterCtrl) | – |
| SkyCtrl | Weather, air quality, pollen and warnings for your places | [SkyCtrl](https://github.com/VoidedKN0X/SkyCtrl) | [SkyCtrl-Linux](https://github.com/VoidedKN0X/SkyCtrl-Linux) |
| SoundCtrl | JBL headphones and speakers, without the account | [SoundCtrl](https://github.com/VoidedKN0X/SoundCtrl) | – |
| SumCtrl | Offline calculator, unit converter and work tools | [SumCtrl](https://github.com/VoidedKN0X/SumCtrl) | [SumCtrl-Linux](https://github.com/VoidedKN0X/SumCtrl-Linux) |
| SynapseCtrl | Administer your Matrix Synapse server | [SynapseCtrl](https://github.com/VoidedKN0X/SynapseCtrl) | [SynapseCtrl-Linux](https://github.com/VoidedKN0X/SynapseCtrl-Linux) |
| TalkCtrl | Cardo intercom settings, radio and updates | [TalkCtrl](https://github.com/VoidedKN0X/TalkCtrl) | – |
| TapoCtrl | Tapo plugs, bulbs and cameras on your home network | [TapoCtrl](https://github.com/VoidedKN0X/TapoCtrl) | [TapoCtrl-Linux](https://github.com/VoidedKN0X/TapoCtrl-Linux) |
| TextCtrl | Private SMS and MMS messaging | [TextCtrl](https://github.com/VoidedKN0X/TextCtrl) | – |
| TrueCtrl | Monitor and manage your TrueNAS server | [TrueCtrl](https://github.com/VoidedKN0X/TrueCtrl) | [TrueCtrl-Linux](https://github.com/VoidedKN0X/TrueCtrl-Linux) |
| TubeCtrl | YouTube without ads, with SponsorBlock, Return YouTube Dislike and DeArrow | [TubeCtrl](https://github.com/VoidedKN0X/TubeCtrl) | [TubeCtrl-Linux](https://github.com/VoidedKN0X/TubeCtrl-Linux) |
| VaultCtrl | Bitwarden and Vaultwarden password manager | [VaultCtrl](https://github.com/VoidedKN0X/VaultCtrl) | [VaultCtrl-Linux](https://github.com/VoidedKN0X/VaultCtrl-Linux) |
| WakeCtrl | Keep the screen awake, per app or while charging | [WakeCtrl](https://github.com/VoidedKN0X/WakeCtrl) | – |
| **WrtCtrl** (this app) | Manage your OpenWrt router | [WrtCtrl](https://github.com/VoidedKN0X/WrtCtrl) | [WrtCtrl-Linux](https://github.com/VoidedKN0X/WrtCtrl-Linux) |

## License

GPL-3.0-only, like WrtCtrl. The bundled vendor list is from
[oui-data](https://github.com/silverwind/oui-data) (BSD-2-Clause, see `data/oui/LICENSE-oui-data.txt`).
WrtCtrl is an independent app and isn't made by or affiliated with the OpenWrt project.
