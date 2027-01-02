# drmgreet

| Feature | Implementation |
| --- | --- |
| Authentication and session launch | greetd over a Unix socket, with PAM prompts and notices displayed in the form |
| Input | Keyboard events from libinput, translated by libxkbcommon. The kernel still handles VT switching |
| Rendering | Direct DRM/KMS output. The default build uses GBM, EGL, and OpenGL ES 3.0. The CPU build draws into DRM dumb buffers |
| Multiple displays | The same form on usable outputs of the selected DRM card, with layout computed per output |
| Fonts | Fontconfig resolves fonts and `ab_glyph` rasterizes glyphs on demand. GLES stores them in a monochrome atlas |

## Build and run

| Task | Command or path |
| --- | --- |
| Build GLES | `make build` → `target/release/drmgreet` |
| Build CPU | `make build-cpu` → `target/cpu/release/drmgreet` |
| Export KDL | `make config.kdl`, or `drmgreet --print-default-config` for stdout |
| Export GLSL | `make main.frag`, or `drmgreet --print-default-shader` for stdout |
| Install | `make` followed by `sudo make install`. The default binary path is `/usr/bin/drmgreet` |
| Customize | Copy templates from `/usr/share/drmgreet/` to `/etc/drmgreet/` |
| Create history directory | `sudo systemd-tmpfiles --create /usr/lib/tmpfiles.d/drmgreet.conf`. The owner is `greeter` |
| Stage package files | Use `DESTDIR`. Override destinations with `PREFIX`, `BINDIR`, `DATADIR`, or `TMPFILESDIR` |

- Build dependencies include Cargo, make, pkg-config, `date`, and Fontconfig development files, libinput, libudev, libxkbcommon, libseat, and xkeyboard-config data. The GLES build also uses EGL and GBM.
- CJK and supplementary-plane Nerd Fonts glyphs are available through fallback fonts that contain them. On Arch Linux, examples are `noto-fonts-cjk` and `ttf-nerd-fonts-symbols`.
- The runtime configuration path is `/etc/drmgreet/config.kdl`. A missing file uses built-in settings. Read, parse, and validation errors appear in `${log}`, and the greeter starts with the built-in settings.

### greetd

```toml
[terminal]
vt = 1

[default_session]
command = "/usr/bin/drmgreet"
user = "greeter"
```

### Device backend

| Invocation | Behavior |
| --- | --- |
| Default | Lets libseat select an available backend. Falls back to direct VT management if libseat cannot open a session |
| `LIBSEAT_BACKEND=logind` | Selects logind. Requires an active PAM session on the target seat |
| `--seatd` | Selects seatd. The greeter needs permission to connect to the seatd socket |
| `--direct` | Opens input and DRM devices as the running user and manages the VT directly |

- The standard greetd command `command = "/usr/bin/drmgreet"` works with logind when the greetd PAM stack registers an active session through `pam_systemd.so`.
- With libseat, Ctrl+Alt+F1 through F12 requests a VT switch. The greeter suspends input on seat disable and reprobes connectors on reacquisition. With logind, the VT switch request is subject to the system’s polkit policy.
- Use `--debug-events` to see libseat’s backend selection or the reason for falling back to direct access.
- To use seatd on Arch Linux, the packaged service grants socket access to the `seat` group.

```sh
sudo usermod -aG seat greeter
sudo systemctl enable --now seatd.service
```

### Preview

- Switch to an unused Linux VT and run `./target/release/drmgreet --preview`. Libseat can grant access to the active seat’s DRM and keyboard devices. Direct mode requires the user to be able to open those devices and acquire DRM master.
- Choose Hyprland or Sway and `demo` or `guest`. The demo password is `demo`.
- Use `--preview --auth-delay-ms 1500` to simulate pending verification. Preview uses demo authentication and leaves session startup and login history untouched.
- For a TUI comparison, build commit `17ccb31` in a separate worktree and run the resulting `greeter-rust --preview` on the same VT.

### QEMU

- Use an x86_64 Linux host with Python 3.11 or later, Rust, a matching kernel image and module tree, and at least one font available through Fontconfig.
- Example dependencies on Arch Linux

  ```sh
  sudo pacman -S --needed qemu-system-x86 qemu-ui-gtk qemu-hw-display-virtio-gpu qemu-hw-display-virtio-vga busybox cpio kmod fontconfig zstd tzdata mesa libglvnd python pkgconf libinput libxkbcommon xkeyboard-config systemd seatd
  ```

- Example dependencies on Ubuntu 24.04

  ```sh
  sudo apt install build-essential pkg-config python3 qemu-system-x86 qemu-system-gui \
    busybox-static cpio kmod fontconfig libfontconfig-dev zstd tzdata \
    libgbm-dev libegl-dev libegl-mesa0 libgl1-mesa-dri libinput-dev libudev-dev \
    libxkbcommon-dev xkb-data udev libseat-dev seatd
  ```

| Task | Command or setting |
| --- | --- |
| Launch | `make test-qemu`. Uses 2D virtio-vga and Mesa software GLES |
| Compare seatd | `make test-qemu QEMU_ARGS=--seatd`. The guest greeter runs as an unprivileged user |
| Compare CPU | `make test-qemu GREETER_QEMU_RENDERER=cpu` |
| Choose input files | `QEMU_ARGS='--config preview.kdl --shader preview.frag --image preview.png'` |
| Choose resolution | `GREETER_QEMU_RESOLUTION=1920x1200`. Omit to leave the resolution unspecified |
| Choose time zone | `GREETER_QEMU_TIMEZONE=Asia/Tokyo`. Defaults to the host’s `/etc/localtime` |
| Simulate verification delay | `GREETER_QEMU_AUTH_DELAY_MS`. Defaults to 1000 ms. Use `0` for immediate verification |
| Choose kernel | Set `GREETER_QEMU_KVER` to the module version. Use `GREETER_QEMU_KERNEL` if needed to point to the matching image |
| Build initramfs only | `make test-qemu QEMU_ARGS=--build-only`. Output is `target/qemu/drmgreet-initramfs.img` |

- Make passes the generated `config.kdl` and, for GLES, `main.frag` and the first regular `image.*` file in the project root. When using `GREETER_QEMU_CONFIG`, pass `--shader` explicitly through `QEMU_ARGS` if you also want to send a shader.
- The guest runs udev for input classification and includes the host’s XKB data. It also includes the host’s Fontconfig settings, candidate fonts for the KDL `font` pattern, and installed Nerd Fonts.
- The guest boots without a disk or network. QEMU uses TCG if KVM is unavailable. The GTK window displays guest VT1. Press Enter after preview exits to run it again.

## Configuration

| Top-level node | Meaning and default |
| --- | --- |
| `font` | Fontconfig pattern. Defaults to `monospace` |
| `session-dirs` | Directories containing Wayland `.desktop` files. Defaults to `wayland-sessions` under each `XDG_DATA_DIRS` entry. The fallback search base is `/usr/local/share:/usr/share` |
| `password-mask` | Defaults to `"*"`. Mix literal characters and inclusive ranges, as in `"●○◐-◓"`. Put a literal hyphen first or last. The greeter picks a candidate for each input character. With `""`, typing clears the placeholder and leaves input hidden |
| `capture` | PNG path and success notice. Example `capture path="/tmp/drmgreet-{}.png" notice="{} captured!"` |
| `battery` | UPower device selection, state labels, and charge glyphs. See the [template reference](TEMPLATE_ja.md) |
| `keybinds` | Per-action bindings, listed below |
| `keyboard` | XKB overrides, for example `keyboard layout="jp" model="jp106" variant="" options=""` |
| `display-padding` | Display inset. Defaults to 16 px and can shrink on small outputs |
| `idle-display-off` | Seconds without keyboard input before fading out the wallpaper and turning off all outputs. Defaults to 0 (disabled). The first key after power-off wakes the displays and fades the wallpaper back in |
| `panel` | Position and entry order. Providing any panel replaces the built-in panel list |
| `cmd` | Named command definitions. Omit `update` for key-triggered execution only. Use `update=0` to run once. Commands start after the first DRM frame and receive `STARTUP_TIME` in milliseconds |
| `animation` | Transition durations in milliseconds |

See [the built-in KDL](../src/default.kdl) for a complete example. `drmgreet --print-config-font PATH` prints the effective font pattern for a given file.

### Panels and entries

| Property | Default | Meaning |
| --- | --- | --- |
| `position` | `center` | CSS-style placement, such as `"top left"`, `"75% 25%"`, or `"right 12px bottom 8px"` |
| `align` | `center` | Text alignment. Accepts `left`, `center`, or `right` |
| `width` | `#null` | Entry width. Automatic width measures visible content before wrapping and caps the result to fit the display |
| `padding` | 4 px | Space inside an entry |
| `gap` | 4 px | Space between entries |
| `radius` | 6 px | Entry corner radius |
| `margin` | 8 px | Space from the entries to the panel edge |

![Panel dimensions](panel-layout.svg)

- `panel outer width = entry width + 2 × margin`
- `text width = max(0, entry width − 2 × padding)`
- `requested panel corner radius = radius + margin`. Rendering clamps it to the rectangle dimensions.
- Up to 15 panels, with 1–15 entries per panel. Place exactly one `session`, one `user`, and one `password` across all panels.

| Entry | Behavior |
| --- | --- |
| `session` / `user` / `password` | Input fields. Empty fields show dimmed labels. Long input scrolls to keep its end visible |
| `notice placeholder="Welcome back!" verifying="..."` | Reserves one line when empty. Shows `verifying` while authentication is pending and the current attempt has no notice. Omitting `verifying` uses the placeholder |
| `text "${date:%F %R}"` | Template text. An empty expansion takes no space |
| `text "Host: ${cmd.hostname}"` | Embeds shared stdout from the top-level `cmd hostname update=5 { script "hostname"; }` definition. The same reference works in `visible-if` |
| `separator thickness=1` | Horizontal rule between the left and right padding. Set an explicit width for a panel containing only separators |

- `wrap=#true` wraps text after panel width is resolved. Wrapping prefers whitespace and falls back to character boundaries. The default is `#false`. Trailing newlines count as blank lines.
- An empty body or empty `visible-if` expansion hides a text entry. A panel with no visible entries is hidden.
- The separator’s R mask uses `r = max(radius − padding, thickness / 2)`, capped to half the line dimensions. Its G tag covers the line rectangle.

| Built-in panel | Entries in display order |
| --- | --- |
| Center (320 px) | Notice → date and time → separator → session → user → password |
| Top left | Log, hidden when empty |
| Top right | Battery, hidden when the percentage is unavailable |
| Bottom left | Shutdown, reboot, and capture bindings |
| Bottom right | Preview mode and build time during preview. Uncomment `text "Startup: ${startup_time} ms"` to display startup time |

### Controls

| Action | Default keys |
| --- | --- |
| `focus-next` / `focus-prev` | Down, Tab, Ctrl+J / Up, Shift+Tab, Ctrl+K |
| `focus-session` / `focus-user` / `focus-password` | Ctrl+S / Ctrl+U / Ctrl+P |
| `choice-prev` / `choice-next` | Left, Ctrl+H / Right, Ctrl+L |
| `confirm` | Enter |
| `backspace` / `cancel` / `quit` | Backspace / Esc / Ctrl+C |
| `cmd.shutdown` / `cmd.reboot` / `capture` | F1 / F2 / Print |

- A `keybinds` action node replaces that action’s entire list. An action node with no keys disables the action. Duplicate bindings are configuration errors. Letter bindings require Ctrl or Alt. `BackTab` and `Shift+Tab` are equivalent.
- F1 and F2 call `systemctl` through named commands. Bind commands as `cmd.ID` and read their keys with `${keybind.cmd.ID}`. Key-triggered failures appear in the notice entry. Add `confirm` to require a second press within 1 second by default. Preview displays requests only for commands with confirmation.
- Capture saves a PNG of the first active output. `{}` in `path` expands to the Unix timestamp in milliseconds. `{}` in `notice` expands to the saved path. Existing files are preserved.
- Print Screen and Pause have distinct keysyms. Ctrl+Backslash remains a separate keyboard input.
- Explicit `keyboard` properties take precedence over the host’s X11 keyboard settings from systemd-localed. If those settings are unavailable, XKB uses its defaults. An explicit layout selects its base variant unless a variant is specified.
- The current VT’s kernel keymap still controls VT-switch shortcuts. Libinput closes input devices while the greeter’s VT is inactive.

### Login and history

| Situation | Behavior |
| --- | --- |
| Startup | Restores the last successful username. Focus starts at password if a matching remembered session exists. Otherwise, the session field starts empty and focused |
| User options | Enumerates UIDs 1000–60000 with `getpwent`. You can also type a username |
| Session options | Reads `Name` and `Exec` from Wayland desktop files. The first Backspace on a selected option expands its command. Subsequent Backspace presses delete characters |
| Typed session | Parses a quoted command into an executable and arguments and preserves relative names. Shell expansion, pipes, and redirection are unavailable |
| Accept or cancel edits | Enter or Tab accepts edits. Esc before acceptance restores the previous selection. In the password field, Esc clears the draft and dismisses the notice while keeping focus |
| Start authentication | Choose a session and user, then press Enter in the password field. Password entry is available before choosing a user |
| Pending or failed verification | The password stays editable and dims while pending. A failure restores brightness and keeps the draft. Esc leaves the request pending and subsequent notices still appear |
| Successful login | Saves history after greetd accepts session startup, restores the VT, and exits |

- `/var/cache/drmgreet/state.json` stores the last username and chosen session IDs by user. Authentication input is kept out of the history file.

### Animations

| Setting | Default (ms) | Transition | Easing |
| --- | ---: | --- | --- |
| `focus-ms` | 140 | Focus highlight movement | `s(t)` |
| `alignment-ms` | 120 | Typed text alignment | `s(t)` |
| `selection-ms` | 120 | Option slides in from one character cell on the side of the pressed arrow | `s(t)` |
| `placeholder-fade-ms` | 120 | Placeholder appearance and password brightness during verification transitions | `s(t)` |
| `notice-fade-ms` | 120 | Crossfade between notices, the placeholder, and verification text | `s(t)` |
| `image-fade-ms` | 250 | `image_fade` after wallpaper upload and when turning outputs off or back on | `t` after upload, `s(t)` for idle transitions |

- `t = clamp(elapsed / duration, 0, 1)`. `s(t) = t²(3 − 2t)`.
- The built-in shader multiplies wallpaper alpha by `pow(image_fade, 0.2)`. A duration of `0` switches immediately.
- The first typed character immediately replaces a placeholder or selected option. Clearing the field fades the placeholder in at its final position.

## GLES shader

- `/etc/drmgreet/main.frag` supplies the GLSL ES 3.00 compositor for a four-vertex fullscreen pass. Compilation, linking, and required-uniform errors are reported in `${log}` and trigger fallback to the built-in shader.
- The first `/etc/drmgreet/image.*` match is decoded on a worker thread. Supported formats are JPEG, PNG, and WebP. The first frame has no wallpaper. The fade starts after texture upload.

| Uniform | Value |
| --- | --- |
| `sampler2D ui_texture` | Required active sampler for the RG8 UI texture |
| `vec2 resolution` | Current output size in pixels |
| `vec4 focus_rect` | Bottom-left `(x, y, width, height)` in pixels |
| `float focus_radius` | Focus corner radius in pixels |
| `sampler2D image` / `vec2 image_resolution` | Bottom-left-origin wallpaper and its pixel dimensions. Until available, a transparent 1×1 texture and `vec2(0)` |
| `float image_fade` | 0 before upload, then 0 → 1 |
| `float time` | Monotonic seconds since process startup. An active uniform in the linked shader keeps compositing continuous |
| `float battery.percentage` | Rounded percentage from 0 to 100, or -1 when unavailable |
| `int battery.status` | UPower state: 0 unknown or unavailable, 1 charging, 2 discharging, 3 empty, 4 fully charged, 5 pending charge, 6 pending discharge |

Declare the optional battery uniform as follows. Changes trigger recompositing when a member is active.

```glsl
struct Battery {
    float percentage;
    int status;
};
uniform Battery battery;
```

```glsl
vec2 ui = texelFetch(ui_texture, ivec2(gl_FragCoord.xy), 0).rg;
int tag = int(round(ui.g * 255.0));
int panel_id = tag >> 4;
int entry_id = tag & 15;
```

- R carries glyph coverage × brightness, or the separator mask.
- G IDs run from 1 to 15 in configuration order. Panel 0 is outside the panels. Entry 0 within a panel is padding or a gap. At overlaps, the later region takes precedence.
- Centered wallpaper cover uses `scale = max(W / w, H / h)`. The built-in shader adds a per-pixel offset to wallpaper sampling within panel regions.

## Startup and display diagnostics

| Stage | Behavior |
| --- | --- |
| VT acquisition | Enables raw mode for the controlling VT and opens libinput before display setup. Initial keyboard events are buffered by the input devices |
| Before the first frame | Loads sessions, history, and users concurrently with display initialization and uses that data to choose initial focus |
| After the first frame | Applies the wallpaper upload when ready. UPower is queried asynchronously when a template references the battery |
| DRM reprobe | Probes all connectors at startup and VT reacquisition. A selected-card `HOTPLUG=1` change targets its `CONNECTOR` ID or all connectors when the ID is absent |

- `drmgreet --preview --debug-events 2> /tmp/drmgreet-events.log` records startup milestones, DRM events and modesets, and UPower updates.
- With greetd, add `--debug-events` to its greeter command and read `journalctl -u greetd -b -o cat`.

## AUR

| Task | Behavior |
| --- | --- |
| `make aur-files` | Uses `makepkg` to generate `PKGBUILD` and `.SRCINFO` in `target/aur/greetd-drmgreet-git/` |
| `git fetch origin main` followed by `make aur` | Generates the package files, clones `aur:greetd-drmgreet-git.git` into a temporary directory, and commits and pushes when needed |
| Overrides | `AUR_DIR`, `AUR_REF` (default `origin/main`), and `AUR_REMOTE` |

- Publishing requires the `aur` SSH host alias, write access, and a Git commit identity.
- The package builds GitHub’s `main` branch. Publishing skips changes to `pkgver` alone and increments `pkgrel` when packaging changes without a new `pkgver`.
