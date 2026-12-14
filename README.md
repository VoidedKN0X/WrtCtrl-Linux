# WrtCtrl for Linux phones

A native GTK4/libadwaita version of [WrtCtrl](https://github.com/VoidedKN0X/WrtCtrl), the app that
manages your [OpenWrt](https://openwrt.org) router, for Linux phones (postmarketOS/Alpine, Phosh).
Written in Rust against the same ubus JSON-RPC API LuCI uses, with the Ctrl series look of the
Android app. No Android runtime, no emulation, no web view.

## Install on your phone (postmarketOS / Alpine, aarch64)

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
  WrtCtrl blocks, with Unblock; WrtCtrl only ever touches its own firewall rules (named
  `WrtCtrl block …`).
- **Network**: Wi-Fi networks (on/off, name and password) and a **guest network** switch, DHCP leases
  and static leases, **DHCP options** per address pool, **port forwards**, interfaces with their
  traffic counters and restart, the **firewall** (default policies, zones and what they forward to,
  and traffic rules with an on/off switch each), **local hostnames** (add, edit, remove), and **ping
  and traceroute** run from the router.
- **What your router has, when it has it**: **Tailscale** (state, the devices of your tailnet, and the
  **exit node** the router uses), **WireGuard** (interfaces and peers with their last handshake and
  traffic, and a switch per peer), **dynamic DNS** status, **multi-WAN** status with mwan3, and
  **Open in AdCtrl** in a DNS section when AdGuard Home runs on the router and AdCtrl is on the phone.
- **System**: services (start, stop, restart, reload, enable, disable), package updates (with `apk`
  or `opkg`), a **firmware check** (the router asks OpenWrt's upgrade server; WrtCtrl never installs
  firmware), installing the optional packages it uses, the system log with search and filters,
  reboot (type the hostname) and **config backups** saved to a file you choose.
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
  a router, **Background checks while locked**, and "Forgot PIN?".
- **Ctrl Tonal look**, as in WrtCtrl 1.14 for Android: every screen built from deep tones of one colour
  family (soft light ones in light mode), cards and settings lists as solid rounded blocks one tone above
  the background with icons in small tiles, the WAN download speed in a glowing ring on Overview, and the
  floating pill tab bar (see-through in the bar tone over a blur of what scrolls under it; the selected tab on a soft accent block with its
  name). System, Light, Dark and Pure black themes; **Colour from wallpaper** (on by default) takes the
  tones from the phone's accent colour, otherwise from WrtCtrl's violet; **Reduce transparency** makes the
  tab bar solid. Switches and tabs tick through feedbackd. The system fonts only. A tablet layout, and
  English, Dutch, French and German following the phone's language.
- **A hidden easter egg** on the Wi-Fi screen.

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
          "exec"
        ]
      },
      "uci": [
        "system",
        "network",
        "wireless",
        "dhcp",
        "firewall",
        "ddns"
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

Leave out the `list write` line for a read-only login, then run `/etc/init.d/rpcd restart`. The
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
in (an autostart entry with `--background`).

## Build

```sh
scripts/make-sysroot.sh                          # once: the phone's libraries (Alpine aarch64)
scripts/build-phone.sh --release                 # cross-build for the phone
PHONE=user@172.16.42.1 scripts/install-phone.sh  # build and install into the phone's ~/.local
scripts/make-release.sh                          # the release tarball
cargo build && cargo test                        # quick check on a computer
```

For checking screens on a device: `WRTCTRL_TAB=clients`, `WRTCTRL_PAGE=you|settings|client/<mac>|wifi|…`,
`WRTCTRL_TEST_SETUP=address,username,password`, `WRTCTRL_TEST_PIN=<pin>` (types the PIN on the pad), and
`WRTCTRL_TEST_LOOPBACK=1`, which refuses every connection that isn't to 127.0.0.x, so tests against a
local mock of the ubus API can never reach a real router, and `WRTCTRL_TEST=1`, which runs WrtCtrl under
its own app id (`com.vknxworks.WrtCtrl.Test`) with its own keyring items, so a test instance never talks
to a running WrtCtrl. `WRTCTRL_TEST_FRAMES=<seconds>` scrolls the open tab's list for 4 s after that many seconds and prints the frame times; `CTRL_BLUR=0` turns the blur off and `CTRL_BLUR_RADIUS=<px>` changes its radius (15 by default).

Translations come from the Android app's strings: `python3 -I scripts/i18n.py table . <WrtCtrl>/app/src/main/res`
(with `data/i18n/manual-*.json` for the Linux-only wording).

License: GPL-3.0-only, like WrtCtrl. The bundled vendor list is from
[oui-data](https://github.com/silverwind/oui-data) (BSD-2-Clause, see `data/oui/LICENSE-oui-data.txt`).
WrtCtrl is an independent app and isn't made by or affiliated with the OpenWrt project.

Not possible on Phosh: **Hide in screenshots**, **Hide in recent apps** and keeping the sign-in,
Wi-Fi password, PIN and push address screens out of screenshots (apps can't hide themselves from
screenshots or the app switcher there; the two switches are still kept in exported settings files),
hiding other apps' floating windows over confirmations (Phosh has none), marking a copied push address
as sensitive for clipboard previews, the Android battery-optimisation rows and the ntfy app's battery
note (Linux has no per-app battery limits; WrtCtrl keeps running in the background and starts at login
while background checks are on), the notification permission prompt and notification channels, hiding
notification text on the lock screen (that's Phosh's own setting), confirming "Forgot PIN?" with the
phone's screen lock (no such prompt for apps; with a fingerprint enrolled it asks for that), Android's
app shortcuts menu (the desktop file's actions take their place), and the Android Keystore/StrongBox
(secrets and keys live in the keyring instead). On Android the ntfy app receives pushes; here WrtCtrl
subscribes to your ntfy server itself. **Colour from wallpaper**: Phosh offers apps no wallpaper colours
(Material You), so WrtCtrl works its tones out from the accent colour chosen in the phone's settings
(libadwaita's system accent) the same way Android does from its own colour.
**The app icon** is the Android one on its dark tile: a desktop icon can't switch between the light and
dark tile with the theme, and Phosh has no themed (monochrome) icons. **The ring's glow** is drawn as soft
wide strokes, as GTK has no blur for drawn shapes.
