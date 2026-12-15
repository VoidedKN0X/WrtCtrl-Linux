# WrtCtrl for Linux phones: development

Building, testing and the test hooks. What the app does and how to install it: [README.md](README.md).

Test hooks (every `*_TEST*` variable, screen hooks, test-only options, frame measurements,
`CTRL_BLUR*`) exist only in builds with the `testhooks` cargo feature, which is off by default and
never used by `scripts/build-phone.sh --release` or `scripts/make-release.sh`:
`scripts/build-phone.sh --profile phonetest --features testhooks`, `cargo test --features testhooks`.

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
to a running WrtCtrl. In builds with the `testhooks` feature, `WRTCTRL_TEST_FRAMES=<seconds>` scrolls the open tab's list for 4 s after that many seconds and prints the frame times; `CTRL_BLUR=0` turns the blur off and `CTRL_BLUR_RADIUS=<dp>` changes its radius (44 dp, as on Android).

Translations come from the Android app's strings: `python3 -I scripts/i18n.py table . <WrtCtrl>/app/src/main/res`
(with `data/i18n/manual-*.json` for the Linux-only wording).

`CTRL_FONT_SCALE=1.25` (testhooks) scales every text like the phone's text size setting, to check layouts.

### Long runs and large text (test builds)

`WRTCTRL_TEST_SOAK=5` goes back to the first screen and opens the next screen every 5 s, round and round
(`WRTCTRL_TEST_SOAK_ONLY=a,b` only those steps; `blank` is a plain page to compare with), to watch memory,
threads and file descriptors over 10 minutes. `WRTCTRL_TEST_FONT=1.25` or `CTRL_FONT_SCALE=1.25` scales text
like the system's text size and prints `TEST overflow` lines for anything wider than the window.
`CTRL_TEST_RELEASE=1` reports whether closed screens are freed (release.rs; `=0` keeps their handlers).
`WRTCTRL_TEST_CLOSE=<secs>` closes the window after that long (to measure the app hidden or quitting).
Run these in a private headless phoc (WLR_BACKENDS=headless, temp HOME/XDG, private D-Bus, throwaway keyring).

## Releases

Releases are built by GitHub Actions, not on the PC (`.github/workflows/ci.yml`): bump `version` in
`Cargo.toml`, write the release note as the commit message's body, push to main. The tests run first;
then `scripts/make-release.sh` builds the tarball natively on aarch64 in Alpine edge, and the release is
published with the tarball, its SHA-256 and a build attestation.
