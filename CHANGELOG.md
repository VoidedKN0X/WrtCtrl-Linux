# Changelog

What changed in each release of WrtCtrl for Linux, newest first. Every release on the [Releases page](https://github.com/VoidedKN0X/WrtCtrl-Linux/releases) has the same notes, with the download and its SHA-256.

This file follows the release list in the app's AppStream metadata (`data/com.vknxworks.WrtCtrl.metainfo.xml`), which is what GNOME Software shows.

## v1.0.39 (2027-01-02)

**Fixed**

- With the phone on its side and the keyboard open there is only a low strip left for the app. The field you type in now stays in sight there in more cases, also with very large text
- When an ntfy server sends the app on to another server, that one is no longer told the address the app came from
- A newer library for the connection with the phone's keyring, where the app keeps its keys

Tested on a PC with the phone's system and a made-up router: the Wi-Fi networks renamed and given a new password, their QR codes; 400 starts with and without a PIN. On a Fairphone 6: the update from 1.0.38 with a PIN, the sign-in kept, a wrong and the right PIN, five starts while locked. Not tried: a real router.

## v1.0.38 (2027-01-01)

**Fixed:** **The QR code of an old WEP network.** A router keeps up to four WEP keys and says which one is in use. WrtCtrl put that number in the code instead of the key, so a phone couldn't join. Now the code has the key itself.

- A network that can't have a code, such as WPA Enterprise, now says why instead of showing nothing.

Tested on a PC in the phone's system against a stand-in that follows OpenWrt 24.10's own Wi-Fi scripts, not with a real router or a real old WEP device. The codes were read back from the screen and had the right password.

## v1.0.37 (2027-01-01)

**Fixed:** **Changing the name of a Wi-Fi network.** The name of a network where everybody signs in with a login of their own (WPA Enterprise), or of one with a ready-made key of 64 characters, couldn't be changed: the app insisted on a password of 8 to 63 characters. Now the password is only checked and sent when you change it. The password field is only there where the network has one password for everybody, so not with WPA Enterprise or WEP. For WPA2 a key of 64 hexadecimal digits can be entered as well.

- Long messages are no longer cut off in a narrow window or with very large text, also the one with "Undo".

Tested on a PC in the phone's system against a stand-in that follows OpenWrt 24.10's own Wi-Fi script, not on a real router.

## v1.0.36 (2027-01-01)

**Fixed:** **The ntfy connection can't fill the memory any more.** A server that keeps sending without ever ending a line made the app keep everything. Now it's thrown away past 1 MB.

Tested on a PC with the phone's system: the app's own tests and all pages in German with large text. On a Fairphone 6: the update from 1.0.35 with a PIN, a wrong and the right PIN, and locking again. Not tried: an ntfy server that sends such a line.

## v1.0.35 (2027-01-01)

**Fixed:** **In read-only mode the app says so.** A change you tried there was answered with a text about your login having no rights for it. Now it says that read-only mode is on.

- When you turn push off or change its address, the connection to your ntfy server closes at once; it stayed open until the next message.
- Long German words break where a syllable ends.
- A file read at the very moment it is saved for the first time no longer counts as damaged.

Tested on a PC with the phone's system and a made-up router: changes refused in read-only mode on the network, system, port forward and Wi-Fi pages; all pages in German with large text; a missing and a damaged lock file. The ntfy connection only in an automatic test. On a Fairphone 6: the update from 1.0.34 with a PIN, a wrong and the right PIN, and locking again. Not tried: a real router.

## v1.0.34 (2026-12-31)

**Fixed:** **The settings page shows what was read from a file.** After "Import settings" it went on showing the choices from before until you left it; now it shows the new ones at once and stays where you were. After a window to save a file, the app could now and then close by itself; that is fixed. Tested on a PC with the phone's system and made-up data: settings saved to a file, every choice changed and the file read back, with the page compared before and after and after a restart; 400 starts with and without a PIN. On a Fairphone 6: the update from 1.0.33 with a PIN, a wrong and the right PIN. Not tried: a real server.

## v1.0.33 (2026-12-31)

**Fixed:** **The panel with the Wi-Fi QR code can be used with the phone on its side.** It was higher than the screen there, and its last part stood below the edge with no way to it. Now its content scrolls; with the phone upright it looks as before. The fingerprint of a router's certificate stands in groups of four pairs, so that a line never ends inside one and it is easier to compare, and "5 GHz" is written that way also where the rest is in capitals. In very large text a message at the bottom no longer breaks a word where the whole word has room. After turning the phone back upright the window no longer stays wider than the screen because of a large number. Tested on a PC with the phone's system and a made-up router: all pages at 360 pixels wide in German and French, in normal and larger text, and the panel and the fingerprint also on its side and in very large text. On a Fairphone 6: the panel in English and German, and the update from 1.0.32 with a PIN, a wrong and the right one, and the lock when the app is covered. Not tried: a real router.

## v1.0.32 (2026-12-30)

"Forgot PIN?" now erases only once your phone's keyring is open. The keyring can ask for its password first, and that question can stay up for two minutes; before, your routers and settings were already deleted while it waited (found by reading). Close the question, leave it unanswered or answer the phone's own question with no, and nothing is touched: the page says the lock is still on. Checked on a Fairphone 6 with made-up data and a test build of the same code: updated from 1.0.31 with a PIN, a wrong PIN refused, the right one opens, five locked starts in a row, and "Forgot PIN?" to its end. On a PC with the phone's system: every file compared before and after for each of those answers, and the pages in German and French on a window 360 px wide.

## v1.0.31 (2026-12-30)

With large text, the grey hint in an empty field stays whole: its letters get smaller or its text is shorter; before, its end was cut off. An empty log or list of services says so, and so does a search that finds nothing; the device list no longer says No devices when the router gave no answer; and one radio is no longer 1 radios. Checked on a Fairphone 6 with made-up data and a test build of the same code: updated from 1.0.30 with a PIN, PIN changed, after a restart the old one is refused and the new one opens, and a hint seen in an empty field. On a PC with the phone's system: every page in German and French at twice the text size, and 100 starts with and without a PIN. Not tried: turning the phone itself, a real finger.

## v1.0.30 (2026-12-30)

Turning the app lock off can no longer lose a login: when a router's session was renewed in just that moment, the login was still stored with the lock's key, which was then gone, and WrtCtrl said "Wrong username or password." until you signed in again. Seen on a PC with the phone's system in 1.0.29, with the turning off slowed down; with this version the login stays readable, and when the lock came on meanwhile and stays on, it is sealed again at the next unlock. Checked on a Fairphone 6 with made-up data and a test build of the same code: updated from 1.0.29 with a PIN, PIN changed, after a restart the old one is refused and the new one opens, the lock turned off and the router still opens. On the PC also 100 starts with and without a PIN. Not tried: a real router, a real finger.

## v1.0.29 (2026-12-30)

With the phone on its side, the page for your PIN goes back to its top after a wrong PIN, so you see "Wrong PIN" or how long to wait. Before, that text stayed out of sight when you had scrolled down to the lower digits. When the phone asks for the keyring's password while the app is locked, you can type your PIN meanwhile: the page says that it waits and opens by itself once you've answered. When the login of a router is missing from the phone's keyring, WrtCtrl now says so and offers "Sign in again"; before, it only said that the keyring couldn't be opened. The app lock can be turned off then too. A keyring that doesn't answer no longer counts as a router that can't be reached. While the keyring hasn't answered, your nicknames and notes wait and come by themselves; "Start empty" is no longer offered then. "Try again" asks the keyring again. After notes couldn't be opened, removing a router while the keyring asked for its password made the app stand still for a few seconds; it no longer does. Switching "Background checks while locked" can't do that any more either (found by reading the code). Until there is a first answer, the overview says "Connecting…" and not "Offline". With very large text, page titles, headings, values and what you have to type before a restart stay whole, and the log starts without an empty space above it. Checked on a Fairphone 6 with made-up data and a test build of the same code: updated from 1.0.28 with a PIN, a wrong PIN refused, PIN changed, after a restart the old one is refused and the new one opens. On a PC with the phone's system: the lock page on its side at two text sizes with wrong PINs, the wait and the right PIN, two routers with their logins missing, a keyring that answers late, the pages in very large text, the PIN typed while the keyring's question is up, a note saved while another router is removed and the keyring is shut. Not tried: turning the phone itself, a real finger.

## v1.0.28 (2026-12-30)

A router with a very long name no longer makes the main pages wider than the screen, and at twice the text size a device's long name stays inside its page. The lock page stays at its top when the phone is turned on its side. With a real keyboard, Enter on the lock page gives your PIN instead of typing a digit once more. "Forgot PIN?" says what it waits for, and erases nothing when WrtCtrl was opened or locked again in the meantime.

## v1.0.27 (2026-12-29)

**Fixed: a finger can move along the graphs in "History" to read the values.** Until now a drag to the right closed the page. A swipe that starts at the left edge of the screen still goes back. The output of "Ping and traceroute" and of package updates now scrolls when your finger is on the text; before, the page stood still and the text was marked instead. With a mouse you can still mark the output and copy it, and in very large text the page no longer jumps to the end when you click in it. Tested on a PC with the phone's system, a finger on its screen and a made-up router, in normal and in very large text. On a Fairphone 6, with a pointer: the update from 1.0.26 with a PIN, a graph, and a long ping output. Not tried: a real router, and a real finger on the phone.

## v1.0.26 (2026-12-29)

**Better:** Typing with the phone on its side: when the keyboard leaves only a low strip of the window, the search in Clients and in the log keeps its field and the cursor in sight; the tab bar and the log's filters step aside meanwhile. A long note about a device follows the line you type. With large text, notices, the log and the search are shown whole.

The overview no longer keeps every old chart in memory while it is open.

Found by testing on a PC with the phone's system, and checked there with a made-up router: typing in windows as low as the keyboard leaves, at normal and twice the text size, a note of 40 lines, all pages upright and sideways, and 100 starts in a row. Checked on a Fairphone 6, also with a made-up router: the update from 1.0.25 with an app PIN and a stand-in for the fingerprint reader, a wrong PIN, and changing the PIN. Not tried: a real router, a real finger, and turning the phone itself.

## v1.0.25 (2026-12-28)

**Better:** The PIN of the app lock and your routers' saved sign-ins are kept more carefully. When the phone's storage is full or its keyring doesn't take a new PIN, WrtCtrl says so and your old PIN keeps working. Your PIN and sign-ins also stay when the phone's keyring service, gnome-keyring, is replaced by its successor oo7. A rare case in which the app wouldn't have opened is gone; it was found by reading the code and never seen in WrtCtrl.

With large text, the answers of a question, long lines and "Undo now" are shown whole, and so is an empty page when you hold the phone sideways. A device's long note keeps its last lines after you turn the phone.

Found by testing on a PC with the phone's system, and checked there: a full storage, the change of keyring service with a saved router, "Forgot PIN?", 100 starts in a row, undoing a change the router didn't confirm, and the pages at twice the text size, upright and sideways. Checked on a Fairphone 6 with a stand-in router: the update from 1.0.24 with an app PIN and a stand-in for the fingerprint reader, a wrong PIN, and changing the PIN. Not tried: a real finger, a real router.

## v1.0.24 (2026-12-27)

OpenWrt gives a rule, port forward, static lease, host name, Wi-Fi network or WireGuard peer without a name of its own a name by its place in the list. When somebody deleted an entry above it while the page was open, that name belonged to the next one: a switch, an edit or a delete in WrtCtrl could then change the wrong entry, going by the code. WrtCtrl now reads the router again just before every change, and writes only when the entry is still the one on the screen. Otherwise nothing is changed and it says why.

- Only the options you change are sent. Before, saving a port forward or a static lease wrote the whole entry again: other zones, a second device of the same lease, or an option that somebody else changed meanwhile could be lost, going by the code.
- Allowing the internet again for one device of a rule that blocks several keeps the others blocked, and "Undo" puts the rule back as it was, with its hours.
- When the leases or rules can't be read, that is no longer taken for "there are none".
- Notifications stays where it is after you save your ntfy server. In 1.0.23 the page jumped to the top. Other pages that are built again while you use them got the same repair.
- A long message fits its bubble with very large text.

Tried with a stand-in router, never with a real one: on a PC with the phone's system and on a Fairphone 6, also the update from 1.0.23 with an app PIN and a stand-in fingerprint reader. Not tried with a real finger.

## v1.0.23 (2026-12-27)

**Better:** - When the router refuses your sign-in, WrtCtrl tells you once and stops sending it, also in the background. It tries again after "Retry", a new sign-in or when you open the app again. A page of a Wi-Fi network or a proxy in between doesn't count as a refusal: then it just goes on trying.
- A setting that can't be saved, for example because the storage is full, is said instead of being lost without a word.
- Pages and buttons no longer run off the screen with very large text in German and French, and longer descriptions aren't cut off after a few lines.
- Short dates are in the language of the phone.
- The dots of a long PIN stay on the screen.
- A screen reader reads the delete key of the PIN pad and the account button by their names.
- The corners of a long message no longer cut into its words.
- Files you save are written whole: when that fails, the file from before stays. (Found by reading the code.)

Security: stricter checks when you change the PIN, turn on the fingerprint or turn off the app lock. The PIN page opened from Settings has a back button. Leaving Settings while it waits for your finger ends that question.

Tried on a Fairphone 6 with a stand-in router and a stand-in fingerprint reader, with the update from 1.0.22; the PIN, the sign-in and the settings stay. The refused sign-in, French, and the names for a screen reader on a PC with the phone's system. Not tried with a real router or a real finger.

## v1.0.22 (2026-12-26)

"Confirm changes" with the app lock on: "Saving changes…" lay over the keypad, so a PIN couldn't confirm the change. The keypad is free now, and the PIN or a fingerprint confirms it.

A change confirmed just before the app locked was still sent to the router. When the lock comes on while the PIN is being checked, nothing is sent any more, and WrtCtrl asks again after the unlock.

Fingerprint:

- Turning on "Unlock with fingerprint" asks for your PIN first now, so that nobody else can add a finger as a way in.
- The fingerprint reader is given back when you leave WrtCtrl, and the question comes back by itself when you return. A reader that another app is using is tried once more, without a red message.

Notes that can't be opened are set aside under a new name each time you choose "Start empty". A second time no longer replaces the copy from the first. If setting them aside doesn't work, nothing changes and WrtCtrl says so.

A setting that can't be saved is said, once, and not over the lock.

The page that asks for your PIN in Settings has a back button now. Leaving it while the PIN is being checked turns nothing on or off afterwards.

In large text, the message with "Undo" shows its whole text and the whole button, and a long button like "Block from the internet" takes a second line in Dutch and French instead of being cut off.

Tried on a Fairphone 6 with a made-up router and a stand-in fingerprint reader. The lock coming on in the middle of a PIN check was tried on a PC with the phone's system. Not tried: a real finger, and what the phone's own lock screen does with the reader.

## v1.0.21 (2026-12-25)

What the background check already told is remembered while this phone's keyring doesn't answer, so the same notification doesn't come at every check, and it is never written as an ordinary file; something told only during that time can come once more after WrtCtrl was closed. Notes about devices saved during that time are an ordinary file until the keyring answers; they are now encrypted as soon as it does, instead of at the next start. The keys of the PIN page stay in place while its text changes; at large text, taps could miss. New: short vibrations on tabs, switches and PIN keys, and a firmer one for a wrong PIN, in the same places as on Android. They follow the phone's own feedback setting. Fingerprint not tried.

## v1.0.20 (2026-12-25)

With the app lock on, WrtCtrl no longer stays away for a long time when the phone's keyring doesn't answer: the PIN page shows at once, and says when the keyring is what it is waiting for. A damaged file on this phone (settings, saved routers or device notes) no longer makes WrtCtrl start over without a word: what can still be read stays, the damaged file is kept as a copy, and you are told once; routers from a damaged list are read-only until you change that. **Security:** when the app lock's own file is damaged or gone, WrtCtrl stays locked with your PIN, or waits for the phone's keyring.

## v1.0.19 (2026-12-25)

Security: while WrtCtrl is locked, open menus and windows are hidden too.

## v1.0.18 (2026-12-24)

If your phone's keyring doesn't answer while you turn off the app lock, the lock stays on and your router logins stay as they were. If the key your PIN is checked with is lost, WrtCtrl says so and no longer calls your PIN wrong. After wrong PINs, a wait that is over no longer starts again when you open WrtCtrl again.

## v1.0.17 (2026-12-23)

"Forgot PIN?" now erases everything WrtCtrl keeps on this phone (routers, names and notes, settings) and says exactly what goes, as on Android; cut off halfway, it finishes at the next start.

## v1.0.16 (2026-12-23)

The app lock's settings now say correctly that your phone checks the fingerprint.

## v1.0.15 (2026-12-23)

Forgot PIN? now removes your routers and logins before the app lock goes off, and finishes a reset that was interrupted. Client signal, tiles and long titles fit with large text, and a tap is no longer lost when the list refreshes at that moment.

## v1.0.14 (2026-12-22)

When the router doesn't let your login read the History graphs, the page now says what to do: copy the permission file from the README to the router again. Signing in as root needs that file too.

## v1.0.13 (2026-12-22)

The History icon shows a chart line instead of two wedges.

## v1.0.12 (2026-12-22)

**New:** History on the System tab: graphs of the processor, load, memory, interfaces, temperature, connections and ping over the last hour to year, from what luci-app-statistics recorded on the router. Firewall traffic rules can be added, changed and deleted, applied with rollback. For the graphs the router's access file needs the new rrdtool lines from the README.

## v1.0.11 (2026-12-22)

**New:** A QR code for every Wi-Fi network that is on: a visitor points their phone's camera at it to join (made on your phone, shown only when you ask). The Overview's ring now costs far less battery when traffic jumps up and down, and moves to a new value in half a second.

## v1.0.10 (2026-12-22)

Watching the Overview takes about 40 % less processor time: the page now updates in place at each reading instead of being built again, and the ring sweeps only for big changes.

## v1.0.9 (2026-12-22)

Tapping the tab you are already on scrolls its list back to the top. Messages at the bottom of the screen now wrap instead of being cut off.

## v1.0.8 (2026-12-16)

App lock hardening: the lock survives a deleted lock file, "Forgot PIN?" asks for the phone password, and the app locks when the screen locks. Plain HTTP is only accepted for new servers on your own network.

## v1.0.7 (2026-12-16)

Final review on a real phone: layout and text fixes (labels no longer cut off, in all four languages), lower idle CPU use where found, and screenshots for GNOME Software. Details in the commits.

## v1.0.6 (2026-12-15)

The floating tab bar sits lower: 12 px above the bottom edge instead of higher up, with lists, mini player, buttons and toasts moved along.

## v1.0.5 (2026-12-15)

Full review: memory leaks fixed, lower idle battery use, smoother scrolling with the Android blur, text grows with the system text size, no keyboard popping up on page open, a "Run in the background" switch where the app can run in the background, translations and dates in your language, and many smaller look and stability fixes.

## v1.0.4 (2026-12-14)

Can hand its notifications to NtfyCtrl, the shared ntfy service: one small background process for all Ctrl apps instead of each app staying resident. Notifications look exactly the same. Without NtfyCtrl the app works on its own as before.

## v1.0.3 (2026-12-14)

Screens line up with the Android app: content and top bars 20 px from both edges, no doubled top bar padding.

## v1.0.2 (2026-12-14)

The Ctrl Tonal look of the Android app: colours from one tone (colour from the system accent by default), floating tab bar, download ring on Overview, new cards and top bars, new app icon, system fonts.

## v1.0.1 (2026-12-14)

Missing icons bundled or replaced; short values like a DHCP pool size no longer break over lines; Source code and Report a bug link to this repo.

## v1.0.0 (2026-12-14)

First release.
