<img src="https://raw.githubusercontent.com/abhinavy08/spool/main/assets/icon.png" width="96" alt="Spool icon" align="right">

# Spool

A scrolling tiling window manager for macOS, Windows and Linux (X11), in the
style of PaperWM, niri and Ribbon.

Windows sit side by side in one endless horizontal strip per display. Opening a
window never squeezes the others: the strip just grows. The screen is a
viewport that scrolls along it, and focusing a window scrolls it into view.

```
        ┌──────────── screen ────────────┐
 ┌─────┐│┌──────────┐ ┌──────────┐ ┌────┼─┐ ┌────────┐
 │ ... │││ terminal │ │ browser  │ │ editor │ │ notes  │   ← the strip
 └─────┘│└──────────┘ └──────────┘ └────┼─┘ └────────┘
        └────────────────────────────────┘
```

## Install

**Download** the file for your system from the
[latest release](https://github.com/abhinavy08/spool/releases/latest):

| System | File | Then |
| --- | --- | --- |
| macOS (Apple silicon and Intel) | `Spool-macos.zip` | unzip, move `Spool.app` to Applications |
| Windows 10/11 (x86_64) | `Spool-windows-x86_64.zip` | unzip, run `spool.exe` |
| Linux (x86_64, any distribution) | `Spool-linux-x86_64.tar.gz` | `tar -xzf` it, put `spool` on your `PATH` |

The downloads aren't signed by Apple or Microsoft, so the first start needs
one extra step:

- **macOS** says Spool "can't be opened" or "is damaged": run
  `xattr -dr com.apple.quarantine /Applications/Spool.app` once, or
  right-click Spool.app → Open → Open.
- **Windows** SmartScreen says it "protected your PC": click *More info* →
  *Run anyway*.

**Or build it** with Rust (install it from [rustup.rs](https://rustup.rs)):

```sh
cargo install spool-wm              # from crates.io; puts `spool` in ~/.cargo/bin
cargo install --path crates/spool   # or from a checkout of this repository
```

The package is `spool-wm` (the name `spool` was taken on crates.io); the
command it installs is `spool`. On macOS the downloaded `Spool.app` is the
better install: the Accessibility permission then belongs to Spool rather
than to your terminal.

### macOS 13+

- Run `spool`. Until it has the **Accessibility** permission (System Settings →
  Privacy & Security → Accessibility), it shows a panel explaining how to grant
  it and waits; it starts by itself once you switch it on.
- Started from a terminal, the permission goes to that terminal app. To give
  Spool its own entry, build an app bundle:

  ```sh
  scripts/macos-signing-cert.sh    # once per Mac
  scripts/bundle-macos.sh
  cp -R dist/Spool.app /Applications/
  open /Applications/Spool.app
  ```

  The bundle carries Spool's icon, so it looks right in Finder and the
  Accessibility list.
- **Keeping the permission across rebuilds.** macOS ties the Accessibility
  permission to the app's signature. `scripts/macos-signing-cert.sh` creates a
  self-signed "Spool Development" certificate in your login keychain, and
  `bundle-macos.sh` signs every build with it, so each build looks like the same
  app and the permission stays. Without it, the bundle is signed ad hoc, which
  is different on every build: macOS shows Spool as switched on but won't let it
  in, and you have to remove Spool from the list (−) and add it again.
  - The certificate only signs your own builds on this Mac and isn't trusted
    for anything else.
  - Remove it with `security delete-identity -c "Spool Development"`.
  - `SPOOL_SIGN_IDENTITY="Developer ID Application: …"` signs with another
    certificate instead.
- **Updating:** quit Spool (`ctrl+alt+shift+q`), then rerun the last three
  commands above, replacing the old app: `rm -rf /Applications/Spool.app`
  before the `cp`.
- Start at login: add `Spool.app` under System Settings → General → Login Items.

### Windows 10/11

- rustup will offer to install the Visual Studio Build Tools; accept, they're
  needed to build.
- Run `spool`. No permissions are needed. The icon is built into `spool.exe`
  (when built on Windows, which has the resource compiler).
- It can't move windows of apps running as administrator unless Spool runs as
  administrator too.
- Start at login: put a shortcut to `spool.exe` in `shell:startup`.

### Linux (X11)

- Run `spool`. No system libraries are needed.
- The tray icon needs a StatusNotifierItem host: KDE, Xfce, Cinnamon and MATE
  have one; GNOME needs the "AppIndicator and KStatusNotifierItem Support"
  extension. Without it everything still works from the keyboard.
- It runs alongside your window manager, not instead of it: any EWMH window
  manager works (KWin, Xfwm, Openbox, Mutter on Xorg, ...).
- Wayland is not supported, because Wayland doesn't let a program move other
  apps' windows. Spool detects a Wayland session and says so instead of
  half-working. For the same model there, use
  [niri](https://github.com/YaLTeR/niri).
- Start at login: add `spool` to your desktop's autostart.

## Usage

Every window becomes a column in one long row, and the screen shows part of
it. New windows open to the right of the focused one, and nothing gets
squeezed. Moving focus scrolls the row. Closing a window closes the gap.

**Ctrl-C** in the terminal, **`ctrl+alt+shift+q`**, or *Restore windows and
quit* in the menu puts every window back on screen and quits.

The first time it runs, Spool shows a welcome panel with the main shortcuts.
After that:

- **`ctrl+alt+/`** shows every shortcut, any time. Press it again, or **Esc**,
  to close.
- **The menu bar / tray icon** shows how many windows are tiled and which
  column you're on, and has Pause, Re-arrange, Show overview, Show shortcuts, Open config,
  Reload config and Restore-and-quit. Problems (a shortcut another app holds,
  a config error) are listed there too, marked ⚠.
- **The overview** (`ctrl+alt+o`) is a map of the whole strip at the bottom of
  the screen, drawn to scale on a dark, see-through panel: one tile per window
  (stacked windows share their column) with the app's icon, its name and, under
  it, the window's title: a browser's current tab, a terminal's folder, an
  editor's file. The focused window has an amber ring, what's on screen sits
  in a lit area, and off-screen windows are dimmed. The footer says which
  workspace you're on. Click a tile to jump to that window. It stays up while
  you move around and closes after a few seconds of nothing happening, when
  you press `ctrl+alt+o` again, or on **Esc**.

  ```
  ╭──────────────────────────────────────────────────────────────╮
  │                                                              │
  │ ┌─────────┐ ┏━━━━━━━━━━┓ ┌─────────┐ ┌─────────┐ ┌─────────┐ │
  │ │ Slack   │ ┃ Terminal ┃ │ Safari  │ │ Code    │ │ Mail    │ │
  │ │ general │ ┃ ~/codes  ┃ ├─────────┤ │ main.rs │ │ Inbox   │ │
  │ │         │ ┃          ┃ │ Notes   │ │         │ │         │ │
  │ │         │ ┃          ┃ │         │ │         │ │         │ │
  │ └─────────┘ ┗━━━━━━━━━━┛ └─────────┘ └─────────┘ └─────────┘ │
  │            ╰────────────────────────╯                        │
  │ Workspace 1 of 2         click a window to go · esc to close │
  ╰──────────────────────────────────────────────────────────────╯
  ```

- **After moving around** (left/right, up/down in a stack, or moving a
  window) a small pill flashes up at the top of the screen for a moment: one
  icon per window, sized by its column, a bar under what's on screen, and the
  focused window's name and title below. It never takes clicks. Turn it off
  with `show-position = false`.

  ```
  ╭────────────────────────────╮
  │  [S] [>_] [◎][N] [C] [M]   │
  │       ▔▔▔▔▔▔▔▔▔▔▔▔         │
  │  Terminal — ~/codes/spool  │
  ╰────────────────────────────╯
  ```

- **The shortcut sheet** (`ctrl+alt+/`) shows every key in three columns of
  sections, as keycaps, each section with its own colour. **Start typing** and
  it turns into a search over the commands ("wid" finds the four width
  commands); `↑` / `↓` choose, Enter runs the command, so you don't need to
  remember its key. Backspace back to empty shows every key again, Esc closes.
  The first time Spool runs it opens with a short welcome on top.

  ```
  ╭────────────────────────────────────────────────────────────────────╮
  │ Hold [⌃][⌥] and press                  type to search · esc to close │
  │                                                                    │
  │ ● Move around            ● Rearrange              ● Resize         │
  │ [H]  focus left          [⇧][H]  move left        [=]  wider       │
  │ [L]  focus right         [⇧][L]  move right       [-]  narrower    │
  │ …                        …                        ● Windows  …     │
  ╰────────────────────────────────────────────────────────────────────╯
  ```

- **The workspaces overview** (`ctrl+alt+shift+o`) shows every workspace of
  the display as a row of window cards, top to bottom: the one on screen large
  and lit, the others smaller and dimmer, an empty one as an empty box. `↑` /
  `↓` switch workspace while it's open, a click on a card goes to that window
  (on whichever workspace it is), Esc or Enter closes it.
- **Key hints** (off by default; `key-hints = true`): hold `ctrl+alt` for half
  a second without pressing anything and a bar of the most used keys appears
  at the bottom of the screen. It goes as soon as you press a key or let go.
  Handy while learning the keys.

  On macOS the panels blur what's behind them and show each app's real icon.
  Windows and Linux draw the same layout with solid colours and the app's
  first letter in place of the icon.
- **Problems are shown, not just logged**: a config error, a taken shortcut or
  a refused scroll gesture appears in a panel on screen and in the menu.
- **Pause** (`ctrl+alt+shift+p`) puts every window back where it was and stops
  tiling until you press it again: handy for screen sharing, presenting or
  games.
- **Windows that close and come back** (a dialog, an app restart, a window
  minimised and restored) return to the column and width they had.
- **If Spool crashes**, it first moves every window back on screen. If it was
  killed outright, run `spool restore`.
- Only one Spool runs at a time; a second one says so and exits.

### Keyboard shortcuts

All of them start with **`ctrl+alt`** (`ctrl+option` on a Mac).

The shortcut list (`ctrl+alt+/`) groups them the same way.

**Move around**

| Keys | Action |
| --- | --- |
| `h` / `l` or `←` / `→` | focus the column left / right |
| `k` / `j` or `↑` / `↓` | focus the window above / below in a stacked column |
| `a` / `e` | jump to the first / last column |
| `1` … `9` | jump to column 1 … 9 |
| `` ` `` | back to the previously focused window |
| `m` | go to the next display (cycles between monitors) |
| `u` / `i` (or `pageup` / `pagedown`) | go to the workspace above / below |
| `c` | centre the focused column |
| `space` | quick switcher: type to find any window, Enter to go there |

**Rearrange**

| Keys | Action |
| --- | --- |
| `shift` + `h` / `l` or `←` / `→` | move the column left / right |
| `shift` + `k` / `j` or `↑` / `↓` | move the window up / down in its stack |
| `[` | stack this window into the column on its left |
| `]` | take it back out into its own column |
| `n` | send the window to the next display |
| `shift+n` | send the whole strip to the next display (again to bring it back) |
| `shift+u` / `shift+i` | take the window to the workspace above / below |
| `` shift+` `` | bring the previous window beside this one, half and half |
| `shift+a` | arrange windows as in your [layout](#a-layout-at-start) |

**Resize**

| Keys | Action |
| --- | --- |
| `=` / `-` | make the column wider / narrower, a step at a time |
| `shift+=` / `shift+-` | make a stacked window taller / shorter |
| `r` / `shift+r` | jump through the width presets (⅓ → ½ → ⅔), forwards / backwards |
| `f` | toggle full width |

**Windows**

| Keys | Action |
| --- | --- |
| `t` | float / re-tile this window (floating windows are left alone) |
| `shift+t` | bring the windows you floated to the front (again: the one before) |
| `w` | close the window (like its close button; the app may ask to save) |

**Apps**: your own keys to jump to a particular app (see [App keys](#app-keys)).

**Spool**

| Keys | Action |
| --- | --- |
| `shift+p` | pause / resume tiling |
| `o` | show / hide the overview of the whole strip |
| `shift+o` | show / hide every workspace |
| `/` | show all shortcuts (type to search and run a command) |
| `shift+,` | reload the config file |
| `shift+q` | quit (every window is restored) |

### Mouse and trackpad

- Hold `ctrl+alt` and scroll to slide the row (macOS and Linux; not on Windows
  yet). When you stop, focus snaps to the column nearest the centre.
- Click the 1px sliver of a parked column at the screen edge to bring it in.
- Resize a window by hand and its column keeps the new width.
- Drag a tiled window and it snaps back when you let go. Float it with `t` to
  move it freely.

### Quick switcher

`ctrl+alt+space` opens a list of every window: on the strip, on other
workspaces, and floating. Type part of an app's name or a window's title
(a browser's tab, a terminal's folder): "sla" finds Slack, "pricing" finds
the Brave tab about pricing, and letters in order work too ("ghty" finds
Ghostty). Several words must all match. `↑` / `↓` choose, Enter goes there
(switching workspace if needed), Esc closes.

With nothing typed, the first entry is the window you were in before, so
`ctrl+alt+space` then Enter flips between your last two windows.

While it's open, Spool takes the plain typing keys so your app doesn't get
them; it gives them back as soon as it closes, or after 30 seconds without a
key. On macOS with more than one keyboard input source, `ctrl+option+space`
may already switch input sources; Spool says so if it can't claim the key.
Rebind it with `"<keys>" = "switcher"` under `[bindings]`.

### Workspaces

Each display can hold several strips, stacked like the floors of a building,
for example one for work and one for chat. `ctrl+alt+i` goes down a floor,
`ctrl+alt+u` goes up; below the last one there's always a fresh, empty floor,
and a floor you leave empty disappears. `shift` with either takes the focused
window along. Windows on other floors are parked out of sight, and focusing
one (an app key, the app switcher, a click on its Dock icon) brings its floor
back. A notice says which floor you're on, and `ctrl+alt+shift+o` shows
every floor at once.

Workspaces are Spool's own, inside one macOS Space or Windows virtual desktop,
so switching is instant and needs no system settings.

### Editing the config

Spool notices when you save the config file and reloads it by itself,
with a short "Config reloaded" notice (or the error, if the file has a
mistake, while it keeps the old settings). It's told by the OS when the file
changes, so it costs nothing while you aren't editing. `ctrl+alt+shift+,`
and **Reload config** in the menu still work.

### Logs

While it runs, Spool writes what it does (windows it tiles, config reloads,
problems) to `spool.log` in its state folder. **Open log** in the menu bar /
tray menu opens it (Console on macOS). Once the file passes 1 MB it's set
aside as `spool.old.log` at the next start, so it never grows without bound.
For more detail, start Spool from a terminal with `RUST_LOG=spool=debug`.

### Restarting Spool

Spool saves the arrangement (each display's workspaces, columns, widths and
which window is where) a couple of seconds after it changes, and when it
quits. The next start puts windows back: the same window where its app kept
running, otherwise another window of the same app; anything new joins the end.
The startup `[[layout]]`, if you have one, still applies on top. The file is
`session.toml` in Spool's state folder (`~/Library/Application Support/spool`,
`%LOCALAPPDATA%\spool`, `~/.local/state/spool`); `restore-session = false`
turns it off. Nothing is written while nothing changes.

### Floating windows

A window you float with `t` stays where you put it on screen while the strip
scrolls under it. Focusing a tiled window puts that window in front, so the
floating one can end up behind it; `shift+t` brings it back to the front.
With several floated windows, each press goes to the one floated before.
Windows of apps with `float = true` (see [Per-app rules](#app-keys)) are in
the cycle too; dialogs Spool floats by itself are not.

This makes dragging between apps easy: float Finder, go to the app you want
to drop into, press `shift+t`, and drag from Finder onto the part of the app
that shows around it (the app you drop onto doesn't need focus).

On Windows and Linux, `pin-floats = true` keeps floated windows above all
others until you tile them again or Spool quits. macOS doesn't let one app keep
another's windows on top, so the setting does nothing there (`spool doctor`
says so); use `shift+t` instead.

### Dialogs and picture-in-picture

Windows that belong on top of another one float where the app put them
instead of getting a column:

- always-on-top windows: picture-in-picture, call controls, floating panels;
- modal dialogs;
- on macOS, windows with no title-bar buttons at all, such as share pickers.

`spool list` marks each one "floats (dialog)". If Spool guesses wrong, focus
the window and press `ctrl+alt+t` to tile it (or to float a tiled one); Spool
remembers that until the window closes. On Windows and Linux, windows owned by
another window (most dialogs) were already left alone.

### Commands

| Command | What it does |
| --- | --- |
| `spool` | start managing windows |
| `spool list` | show displays and windows, changing nothing |
| `spool shortcuts` | print the keyboard shortcuts |
| `spool doctor` | check permissions, OS settings and other window tools that get in the way, with a fix for each |
| `spool restore` | bring back windows left off screen if Spool was killed |
| `spool icon <dir>` | write the app icon as PNGs and a Windows `.ico` |
| `spool default-config` | print every setting, explained |
| `spool check-config` | check your config file for errors |
| `RUST_LOG=spool=debug spool` | run with detailed logs |

## Customising

Settings live in `~/.config/spool/config.toml` (Windows:
`%APPDATA%\spool\config.toml`). The file is optional; keep only what you change.

```sh
mkdir -p ~/.config/spool && spool default-config > ~/.config/spool/config.toml
```

*Open config file* in the menu creates the file with every setting explained
(if it doesn't exist yet) and opens it in your editor. Press `ctrl+alt+shift+,`
to apply edits without restarting. A mistake doesn't stop Spool: it keeps the
defaults and shows what's wrong.

| Setting | Default | Meaning |
| --- | --- | --- |
| `gap` | `8` | pixels between windows |
| `padding` | `8` | pixels between windows and the screen edges |
| `focus-mode` | `"edge"` | `"edge"` scrolls only as far as needed; `"center"` keeps the focused window centred |
| `default-width` | `0.5` | width of new windows, as a share of the screen (0–1) |
| `resize-step` | `0.05` | how much each `=` / `-` press resizes, as a share of the screen |
| `width-presets` | `[0.333333, 0.5, 0.666667]` | widths `r` cycles through |
| `ignored-apps` | `[]` | apps never tiled |
| `scroll-modifiers` | `"ctrl+alt"` | keys to hold while scrolling; `"none"` turns it off |
| `scroll-speed` | `1.0` | scroll speed; negative reverses the direction |
| `new-window` | `"after-focused"` | where new windows open: `"after-focused"` or `"end"` of the row |
| `animation-ms` | `0` | slide windows into place over this many ms (`200` reads as a slide); `0` moves them at once |
| `tile-existing` | `true` | tile windows already open at start; `false` tiles only new ones |
| `show-position` | `true` | flash the position pill after moving around |
| `key-hints` | `false` | hold `ctrl+alt` for half a second to see a bar of the most used keys |
| `focus-border` | `true` | draw a border around the active window |
| `focus-border-color` | `"#f5b43c"` | its colour |
| `restore-session` | `true` | put windows back in their columns and workspaces when Spool starts again |
| `pin-floats` | `false` | keep floating windows on top (Windows and Linux) |

`ignored-apps` takes the app's identifier, not its display name:

- macOS: the bundle id, e.g. `"com.apple.calculator"`
- Windows: the executable, e.g. `"calc.exe"`
- X11: the window class, e.g. `"gimp"`

`spool list` shows the identifier for each open window.

Spool takes **Esc** only while the shortcut list, the welcome panel or the
pinned overview is on screen, so Esc keeps working in your apps the rest of
the time.

**Resizing** works like tmux: `ctrl+alt+=` / `ctrl+alt+-` make the focused
column a step wider or narrower (5% of the screen, set by `resize-step`), and
with `shift` they make a window in a stack taller or shorter. Dragging a
window's edge with the mouse does the same: the column keeps the width you
dragged to, and in a stack the window keeps its height while the others share
the rest. `r` / `shift+r` jump straight to the `width-presets`, and `f`
toggles full width.

### The active window

The active window gets an amber border, in the gap around it, so it covers
nothing and takes no clicks. Change its colour with `focus-border-color`, or
turn it off with `focus-border = false`.

- On macOS and Linux, Spool draws the border itself.
- On Windows 11, Spool colours the window's own border instead. Windows 10
  can't colour window borders, so there's no border there; `spool doctor` says
  so.

### A layout at start

List the columns you want, left to right, and Spool arranges your open apps
that way when it starts. `ctrl+alt+shift+a` arranges them again at any time.

```toml
[[layout]]
app = "com.mitchellh.ghostty"
width = 0.5

[[layout]]
app = "com.brave.Browser"
width = 0.5

[[layout]]
apps = ["com.tinyspeck.slackmacgap", "com.apple.finder"]   # stacked, top to bottom
width = 0.333333
```

- Each column takes one window of each app it names. Naming an app twice
  takes its second window.
- Apps that aren't open are skipped, and windows not in the layout follow in
  their usual order.
- `width` is a share of the screen. Leave it out to keep the window's current
  width.
- Spool doesn't open apps for the layout, and apps opened later aren't moved
  into it: press `ctrl+alt+shift+a` once they're open.

### Two apps side by side (e.g. to drag and drop)

Say Brave fills the screen and you want to drag files into it from Finder:

- **With app keys:** from Brave, press Finder's key with shift
  (`ctrl+alt+shift+d` in the example below). Finder moves in beside Brave and
  the two share the screen.
- **Without:** jump between the two the usual way (overview click, app switcher,
  `h` / `l`), then press `` ctrl+alt+shift+` ``: the window you were in before
  comes beside the one you're in now.

Afterwards `ctrl+alt+f` gives either one the full width back, and `=` / `-`
change the split.

### App keys

Give an app its own key to jump straight to it:

```toml
[apps."com.mitchellh.ghostty"]
key = "ctrl+alt+g"

[apps."com.brave.Browser"]
key = "ctrl+alt+b"

[apps."com.apple.finder"]
key = "ctrl+alt+d"
```

- The key focuses that app's window and scrolls the strip to it. If the app
  has several windows, pressing it again goes to the next one.
- **With shift** (`ctrl+alt+shift+g`) it brings the app beside the window
  you're in instead: the app's nearest window moves into the next column, and
  the two share the screen half and half. If the app has to open first, its
  new window lands there. Shift + the key has to be free: with
  `ctrl+alt+r` as an app key there's no bring key, as `shift+r` is taken.
- On macOS, if the app has no tiled window (it isn't running, or it floats),
  the key brings it forward and opens it if needed. On Windows and Linux Spool
  says there's no window to jump to.
- The id is the same as for `ignored-apps`; `spool list` shows each window's app
  name next to its id.
- A key that's already a shortcut is refused with a message saying which one.
  To reuse it, free it first with `"ctrl+alt+t" = "none"` under `[bindings]`.
  Free `ctrl+alt` letters by default: `b d g p q s v x y z`.
- **An app that floats** (`float = true`, or windows floated with `t`): the
  key shows and hides it, like a drop-down. Press it and the app's floating
  windows come to the front; press it again while one of them is in front
  and they all tuck into a screen corner (1 px showing) and you're back in
  the window you were using. The next press brings them back exactly where
  they were. A hidden window you reach another way (app switcher, Dock, its
  corner) comes back by itself, and pausing or quitting Spool puts every
  hidden window back on screen. Good for Finder held ready for drag and drop.
- App keys appear in the shortcut list (`ctrl+alt+/`) as "jump to Ghostty".

Per-app rules use the same identifiers:

```toml
[apps."com.apple.Terminal"]
width = 0.333333   # new windows of this app open a third wide

[apps."org.mozilla.firefox"]
width = 0.666667

[apps."com.apple.calculator"]
float = true       # never tiled, same as ignored-apps

[apps."com.apple.finder"]
float = true
width = 0.5        # with float: new windows open floating at
height = 0.5       # half by half the screen, centred
```

`height` only applies while a window floats. With `float = true`, each new
window of the app opens at `width` x `height` (either can be left out to keep
the app's own), centred; after that it's yours to move and resize. Windows
already open when Spool starts are left alone. Floating a window by hand with
`ctrl+alt+t` uses the same size, and `ctrl+alt+t` on one of the app's floating
windows tiles that window (until it closes; the app's new windows still
float). To tile the app for good, remove `float = true` and save. Adding `float = true` to an app that has
tiled windows takes them out of the strip on reload, at that size.

### Per-display widths

A wide external monitor can use narrower columns than the laptop screen. A
`[displays]` table applies to every display whose name contains its key (case
ignored); `spool list` shows each display's name, e.g. "Built-in Retina
Display" or "LG HDR 4K" on macOS, "HDMI-1" on Linux, the monitor model and
`\\.\DISPLAY2` on Windows.

```toml
[displays."LG"]
default-width = 0.333333            # new windows there open a third wide
width-presets = [0.25, 0.333333, 0.5]
```

Anything a display rule leaves out uses the top-level setting, and an app's
own `width` still wins over both.

Every shortcut can be rebound. Your bindings are added to the defaults, and
`"none"` removes one:

```toml
focus-mode = "center"
gap = 12
width-presets = [0.25, 0.5, 0.75, 1.0]
ignored-apps = ["com.apple.calculator"]

[bindings]
"cmd+h" = "focus-left"     # cmd = super = win
"cmd+l" = "focus-right"
"ctrl+alt+t" = "none"      # unbind
```

- Modifiers: `ctrl`, `alt` / `opt`, `shift`, `cmd` / `super` / `win`.
- Actions: `focus-left`, `focus-right`, `focus-up`, `focus-down`,
  `focus-first`, `focus-last`, `focus-column-1` … `focus-column-9`,
  `focus-previous`, `move-left`, `move-right`, `move-up`,
  `move-down`, `consume-into-left`, `expel`, `grow-width`, `shrink-width`,
  `grow-height`, `shrink-height`, `cycle-width`,
  `cycle-width-back`, `toggle-full-width`, `center`, `toggle-float`, `focus-floating`, `focus-workspace-up`, `focus-workspace-down`, `move-to-workspace-up`, `move-to-workspace-down`, `close-window`, `bring-previous`, `apply-layout`,
  `focus-next-display`, `move-to-next-display`, `move-strip-to-next-display`, `retile`, `toggle-pause`, `toggle-overview`, `toggle-workspaces`, `switcher`, `show-shortcuts`, `open-log`,
  `open-config`, `reload-config`, `quit`.
- A wrong key or action name gives a clear error, and `spool check-config`
  catches it before you run.

Not customisable yet: other Spaces / virtual desktops, and the look of the
overlay panels.

## Settings to change for Spool

Spool moves every window itself, so anything else that moves, snaps or
hides windows will fight it. Run `spool doctor` first: it checks most of the
items below on your system and says exactly what to change.

### macOS

**System Settings → Desktop & Dock → Windows:** turn these off:
- Drag windows to screen edges to tile
- Drag windows to menu bar to fill screen
- Hold ⌥ key while dragging windows to tile
- Tiled windows have margins (doesn't matter once the three above are off)

**System Settings → Desktop & Dock:** turn **Stage Manager** off; it hides
and moves windows.

**System Settings → Desktop & Dock → Mission Control:**
- *Displays have separate Spaces*: leave **on**. Spool gives each display
  its own strip.
- *Automatically rearrange Spaces based on most recent use*: turn **off**,
  so the Space Spool manages stays put.

**Privacy & Security → Accessibility:** switch **Spool** on (it asks on the
first run).

### Windows 10 / 11

**Settings → System → Multitasking:**
- **Snap windows**: off. If you'd rather keep it, at least turn off
  "Show snap layouts when I hover over a window's maximize button" and
  "...when I drag a window to the top of my screen".
- **Title bar window shake**: off; it minimises every other window.

**Graphics drivers:** some Intel graphics control panels rotate the screen
on `ctrl+alt+arrow`, the same keys Spool uses to move between windows.
Turn off the driver's hotkeys in its control panel if the screen flips.

**Keyboard layout:** on many non-US layouts `ctrl+alt` is AltGr (used to
type `@`, `€`, ...). If typing those starts moving windows, rebind Spool's
keys to `win+...` in the config. `spool doctor` warns about this.

**Admin windows:** Windows doesn't let a normal program move windows of
programs run as administrator. Run Spool as administrator too if you need
those tiled.

### Linux (X11)

- **Log in to an X11 session**, not Wayland: pick it on the login screen.
- **Use a stacking window manager** (Xfwm, Openbox, KWin, Mutter on X11).
  Don't run Spool alongside a tiling one (i3, bspwm, awesome, xmonad, ...).
- **Turn off your desktop's edge tiling** (dragging to an edge resizes the
  window):
  - KDE: System Settings → Window Management → Window Behavior →
    Screen Edges: turn off *Maximize: windows dragged to top edge* and
    *Tile: windows dragged to left or right edge*.
  - GNOME on X11: `gsettings set org.gnome.mutter edge-tiling false`.
  - Xfce: Settings → Window Manager Tweaks → Accessibility: turn off
    *Automatically tile windows when moving toward the screen edge*.
- **Free up `ctrl+alt+arrows`:** GNOME, Xfce, Cinnamon and MATE switch
  workspaces with them by default. Remove those shortcuts in your desktop's
  keyboard settings, or rebind Spool's arrows. Spool shows a notice for any
  shortcut it couldn't claim.
- **Tray icon on GNOME:** install the *AppIndicator and KStatusNotifierItem
  Support* extension, or Spool's menu won't show.

### Other tools, on every OS

- **Window snappers and tilers** (Rectangle, Magnet, Vorssaint's *Window
  layout*, PowerToys FancyZones, AquaSnap, DisplayFusion, komorebi, GlazeWM,
  ...): quit them, or turn off their snapping and shortcuts. Many use
  `ctrl+option/alt+arrows`, as Spool does.
- **Focus follows mouse / auto-raise**: turn off. Spool scrolls to whichever
  window has focus, so the row would jump as the pointer crosses windows.
- **App switchers, Dock/taskbar previews and clicks** are fine: Spool follows
  focus and scrolls the chosen window into view.

### On a slow or older machine

- `animation-ms = 0`: windows jump into place instead of sliding. Each
  animation frame moves every sliding window, which is the one thing that
  costs real work.
- `show-position = false`: no pill flashing up after each move.
- Leave `key-hints` off (the default): with it on, Spool hears every press
  of a modifier key.
- Everything else costs nothing while you aren't using it: Spool doesn't
  poll, and sleeps until the OS reports a change.

## Design

- `crates/spool-core`: the platform-free engine. It holds the strip model, the
  layout maths and the config, and is a state machine fed `Event`s. It talks to
  the OS only through the `Platform` trait, so it is tested end to end against
  a fake platform.
- `crates/spool`: the binary, with one backend per OS behind that trait.
  - macOS: Accessibility API, Carbon hotkeys, a CGEventTap for scrolling,
    an `NSStatusItem` menu and a non-activating `NSPanel` overlay.
  - Windows: WinEvent hooks, `RegisterHotKey`, `SetWindowPos`, a
    notification-area icon and a layered click-through overlay window.
  - Linux: X11 through x11rb, using EWMH requests; a StatusNotifierItem tray
    (ksni) and an override-redirect overlay window.
- The overview and the pill are laid out once, in
  `crates/spool/src/minimap.rs`, as rectangles, icon slots and lines of text;
  each backend only paints them (AppKit views with a blur and cached app icons,
  GDI, core X requests), so all three show the same layout. Nothing is drawn
  while neither is on screen.
- The icon is drawn in code (`crates/spool/src/icon.rs`), so one design gives
  the menu bar glyph, the tray icons, the `.exe` icon (via `build.rs`) and the
  macOS `.icns`, with no image files or image libraries.

Speed comes from not touching windows that don't need it:

- Each layout pass computes target frames and moves only the windows whose
  frame changed.
- Moves that don't change a window's size are position-only. That is one OS
  call instead of two, and the app doesn't re-layout its contents.
- Bursts of events (an app opening five windows) collapse into one pass.
- Nothing polls: each backend sleeps in its OS event loop until an event or
  the next timer deadline.
- On macOS, each window is read in one batched Accessibility call. Windows uses
  async `SetWindowPos`, so a hung app can't stall the rest.

Animation (`animation-ms`) is off by default: every frame is a real move of
every sliding window, and some apps redraw slowly when moved. Scrolling never
animates, since it already follows your fingers. To keep slides as smooth as
the apps allow:

- Each app's windows move on their own thread, so a frame costs the slowest
  app, not the sum of all of them.
- Chromium and Electron apps turn on `AXEnhancedUserInterface` for assistive
  apps, which makes every move slow. Spool turns it off once for the whole
  slide and back on at the end, instead of around every frame.
- The motion eases in and out, so the first frame is a small step, not a jump.

Spool can't composite windows the way a Wayland compositor such as niri does,
so a slide is only as smooth as the slowest app answers.

Off-screen columns are parked in a bottom corner of their display, with 1px
showing, rather than minimised or moved to other displays. Apps keep running
normally and never notice.

## Limits

- Only the current Space / virtual desktop is managed.
- `ctrl+alt` is AltGr on many non-US Windows layouts. Rebind if it clashes.
- Native fullscreen windows are left alone.
- Hovering at a screen edge doesn't peek at the next column: that needs global
  mouse-move monitoring, which wakes Spool on every pointer movement. Click the
  1px sliver instead.

## License

MIT, see [LICENSE](LICENSE).
