# drmgreet

drmgreet renders directly to DRM/KMS on a Linux virtual console using OpenGL ES 3.0 with EGL and GBM. It uses `ab_glyph` to rasterize the glyphs it needs from fonts resolved by Fontconfig, then composites them using a monochrome GPU atlas. When input or another event changes the screen, a KMS page flip presents the new frame.

The greeter displays the same form on each usable output of the selected DRM card, centered at each output’s resolution. It updates the outputs on DRM hotplug events and checks them again when its VT becomes active.

To display the startup time, uncomment the bottom-left panel in the configuration template.

## Build

Run this from the repository root. The build requires `make`, Cargo, `pkg-config`, Fontconfig, and drivers that provide EGL and GBM, such as Mesa. On Arch Linux, use `mesa` and `libglvnd`. At runtime, drmgreet requires `date`, `libfontconfig`, and system fonts.

```sh
make
```

The executable is `target/release/drmgreet`.

## Try it in a virtual console

Press a shortcut such as Ctrl+Alt+F2 to switch to an unused Linux virtual console, log in, and run the following from the repository root. DRM output is only visible on the virtual console. The user running drmgreet needs read and write access to the relevant `/dev/dri/card*` device and must be able to acquire DRM master on that card at startup.

```sh
./target/release/drmgreet --preview
```

In the empty session field, choose a demo session with Left or Right and press Enter to advance to the user field. Select `demo` or `guest` with Left or Right, then press Enter to move to the password field. Enter `demo` as the password and press Enter to log in. Enter a different password to test the retry behavior. Preview mode uses demo users and sessions. It skips the greetd connection, actual session startup, and login history reads and writes.

## Test with QEMU on Wayland

You need an x86_64 Linux host, Python 3.11 or later, and a Rust toolchain. The initramfs is assembled from the host's kernel modules and libraries.

```sh
sudo pacman -S --needed qemu-system-x86 qemu-ui-gtk qemu-hw-display-virtio-gpu qemu-hw-display-virtio-vga busybox cpio kmod fontconfig zstd tzdata mesa libglvnd python pkgconf
```

On Arch Linux, `qemu-desktop` includes all four QEMU packages listed above. For Ubuntu 24.04, install the following packages:

```sh
sudo apt install build-essential pkg-config python3 qemu-system-x86 qemu-system-gui \
  busybox-static cpio kmod fontconfig libfontconfig-dev zstd tzdata \
  libgbm-dev libegl-dev libegl-mesa0 libgl1-mesa-dri
```

At least one font must be available through Fontconfig. The guest uses the installed kernel image and modules that match the running host kernel.

```sh
make test-qemu
```

The QEMU guest uses Mesa software GLES with a 2D virtio-vga device.

Use `make test-qemu GREETER_QEMU_RENDERER=cpu` to compare the CPU renderer. It draws into dumb buffers and omits Mesa, the shader, and the background image from the guest. Use `make build-cpu` to build a standalone CPU binary at `target/cpu/release/drmgreet`.

The DRM preview appears on the guest's VT1 in a GTK window. Use the arrow keys to change fields or cycle through options. Each character typed in the password field adds an asterisk. The demo password is `demo`. After exiting the preview, press Enter to run it again. Close the window to stop the VM.

The QEMU demo adds a 1000 ms delay by default so you can observe verification and edit the password while the response is pending. Set `GREETER_QEMU_AUTH_DELAY_MS` to change the delay or set it to `0` to disable it.

```sh
make test-qemu GREETER_QEMU_AUTH_DELAY_MS=1500
```

To try a configuration in QEMU, pass a KDL file to the guest. If `main.frag` is beside the KDL file, the GLES guest receives it too.

By default, `make test-qemu` passes the generated `config.kdl` and `main.frag` to the guest. Use `--config` and `--shader` to select other files independently. The shader is used in GLES mode.

```sh
make test-qemu QEMU_ARGS='--config preview.kdl --shader shaders/preview.frag'
```

`make test-qemu` packages the first `image.*` file in the project root as `/etc/drmgreet/image.*` in the guest. Use `--image` to select a different file.

```sh
make test-qemu QEMU_ARGS='--image backgrounds/preview.png'
```

The demo session IDs are `hyprland` and `sway`.

The guest clock uses the host's `/etc/localtime` by default. To try a different time zone, set `GREETER_QEMU_TIMEZONE` to an IANA time zone name.

```sh
make test-qemu GREETER_QEMU_TIMEZONE=Asia/Tokyo
```

To use the resolution of the focused output in Hyprland, run this target with `hyprctl` and `jq` available.

```sh
make test-qemu-hyprland
```

By default, `make test-qemu` leaves the guest resolution unspecified. To set it explicitly, run the following.

```sh
make test-qemu GREETER_QEMU_RESOLUTION=1920x1200
```

The guest uses the host's active Fontconfig settings. The initramfs includes system and user settings, candidate fonts for the TOML `font` pattern (default `monospace`), and Nerd Fonts installed on the host. To try a different font or configuration, change `font` in the KDL file or set `FONTCONFIG_FILE` on the host. The terminal that launched QEMU shows which font the guest selected.

The VM boots from the initramfs generated in `target/qemu/`. It runs without a disk image or network connection and runs independently of the host’s greetd settings. QEMU falls back to software emulation when KVM is unavailable.

- To generate the initramfs without opening QEMU, run `make test-qemu QEMU_ARGS=--build-only`.
- To use another installed kernel, set `GREETER_QEMU_KVER` to its module version. The script looks for `vmlinuz` in the module directory and for `/boot/vmlinuz-<version>`. If the image is elsewhere or unreadable, set `GREETER_QEMU_KERNEL` to a readable image of the same version.

## Compare with the TUI version

Use separate build directories to keep both binaries.

```sh
git switch --detach 17ccb31
cargo build --release --target-dir target/tui
git switch main
cargo build --release --target-dir target/drm
```

On the same Linux VT, run `./target/tui/release/greeter-rust --preview` and then `./target/drm/release/drmgreet --preview`. Each preview exits after a successful demo login or when you press Ctrl-C.

## Run from greetd

Build drmgreet and install it to `/usr/bin/drmgreet`. The `make install` target builds the executable and generates the configuration template as needed.

```sh
make
sudo make install
```

`make install` places the tmpfiles definition at `/usr/lib/tmpfiles.d/drmgreet.conf`. At boot, systemd uses it to create `/var/cache/drmgreet` with `greeter` as its owner. To apply the definition before rebooting, run the following once the `greeter` account exists.

```sh
sudo systemd-tmpfiles --create /usr/lib/tmpfiles.d/drmgreet.conf
```

Use `PREFIX` to change the binary installation prefix and `DATADIR` to change the template's data directory. Use `DESTDIR` to stage files in a temporary directory for packaging.

`make config.kdl` writes the built-in KDL printed by `--print-default-config` directly to `config.kdl` at the repository root. The template includes a commented example for `session-dirs`.

drmgreet reads `/etc/drmgreet/config.kdl`. If the file or any setting is omitted, drmgreet uses the defaults. If the file cannot be read or contains invalid settings, drmgreet reports the issue in `${log}` and starts with the built-in configuration. To start from the installed template, run the following once.

```sh
sudo install -D -m 0644 /usr/share/drmgreet/config.kdl /etc/drmgreet/config.kdl
sudoedit /etc/drmgreet/config.kdl
```

Older configurations can omit `shader_path`, `shader_pass`, `drm_device`, and `state`. These keys are ignored if present. Move any custom shader to `/etc/drmgreet/main.frag`.

drmgreet selects the first usable DRM card with a connected output and records login history in `/var/cache/drmgreet/state.json`. Here is an example `/etc/greetd/config.toml`.

```toml
[terminal]
vt = 1

[default_session]
command = "/usr/bin/drmgreet"
user = "greeter"
```

| KDL node | Default and behavior |
| --- | --- |
| `display-padding` | Minimum inset between a panel and the edge of the display. Defaults to `16` px. |
| `font` | Fontconfig pattern. Defaults to `monospace`. For CJK glyphs and Nerd Fonts icons, drmgreet searches fallback fonts for the requested glyph. |
| `battery` | Battery device and display settings. Defaults to UPower’s aggregate display device. |
| `password-mask` | Mask for password and secret PAM input. Defaults to `"*"`. Mix characters with inclusive Unicode ranges such as `"●○◐-◓"` or `"a-zA-Z0-9"`. Put a literal hyphen first or last. One candidate is chosen per input character. With `""`, the placeholder disappears once you type and the input stays hidden. |
| `capture` | PNG screenshot path and success notice. Bound to `F12` by default. |
| `keybinds` | Override an action by listing its keys. See the built-in template for the full list. |
| `session-dirs` | A list of directory paths to search for Wayland `.desktop` files. By default, drmgreet searches the `wayland-sessions` subdirectory of each entry in `XDG_DATA_DIRS`. |

Omitted actions keep their default keys. Listing keys replaces the action's entire list. An action with no keys is disabled. For example:

```kdl
keybinds {
    focus-next "Down" "Tab" "Ctrl+j"
    focus-session
    focus-user "Ctrl+u"
    focus-password "Ctrl+p"
    confirm "F3"
}
```

Use `Ctrl+`, `Alt+`, and `Shift+` for modifiers. Letter bindings require Ctrl or Alt. Conflicting keys are configuration errors, and `BackTab` is equivalent to `Shift+Tab`. Events reported by the terminal as key repeats cannot trigger `confirm`.

F1 requests shutdown and F2 requests reboot through systemd. Power actions use the greeter account’s existing permissions. Failures appear in the notice area. Preview mode displays the request in the notice area.

`F12` saves a PNG of the first active DRM output. In `path`, `{}` expands to the Unix timestamp in milliseconds. In `notice`, it expands to the saved path. Existing files are preserved. On the standard Linux console keymap, Print Screen sends the same input as Ctrl+Backslash and both trigger `Print`. To use `Print`, assign it to `capture` in `keybinds` if the VT receives it.

```kdl
capture path="/tmp/drmgreet-{}.png" notice="{} captured!"
```

Use a `panel` block for each panel and list its entries inside in display order. Configure `session`, `user`, and `password` exactly once each across all panels. You can add multiple `text` entries.

- `text "Welcome back!"` displays a literal string.
- `text "${date:%F %R}"` formats local time using libc's `strftime`. Date templates are evaluated on second boundaries, and the UI is redrawn only when the resulting string changes. `${startup_time}` is the time to the first DRM frame in milliseconds.
- `text "Built: ${build}"` shows the executable’s build time in UTC, for example `2026-12-31T08:05:09Z`. Cargo builds use `SOURCE_DATE_EPOCH` when it is set.
- `text "${keybind.shutdown} Shutdown  ${keybind.reboot} Reboot"` displays the effective keys for each action. Multiple keys are joined by ` / ` in configuration order. An unassigned action expands to an empty string.
- `text cmd="hostname" update=0` executes a shell command and displays its stdout. `update` is accepted only with `cmd`, in seconds. It defaults to 1, and `0` runs the command once.

Use `${battery}` or `${keybind}` to list an entire object as one `key : value` pair per line. Unavailable values and unassigned actions are omitted.

The `battery` block selects the device and configures its display. Available `state` keys are `charging`, `discharging`, `empty`, `fully-charged`, `pending-charge`, `pending-discharge`, and `unknown`. Omitted state labels are empty. The `glyph` list runs from lowest to highest charge. Each positional argument is one stage, including a multi-character string. Use `glyph pattern="▁-█"` to expand a range with the same syntax as `password-mask`. Patterns preserve order and duplicates. Use either positional arguments or `pattern=` on a given `glyph` node.

```kdl
battery {
    device "BAT1"
    state charging="⚡ " fully-charged="Full "
    glyph "󰂎" "󰁺" "󰁼" "󰁾" "󰂀" "󰂂" "󰁹"
}

// Place this entry inside a panel.
text "${battery.state}${battery.glyph} ${battery.percentage}%" visible-if="${battery.percentage}"
```

`visible-if` is a template. An empty result hides the entire entry. When omitted, an empty body hides the entry. Use `$${...}` to display literal template syntax. Battery data comes from UPower over the system D-Bus. The greeter starts drawing while the initial query runs. When UPower is unavailable the battery values are empty. Omit `device` to use UPower’s aggregate display device or specify a native device name such as `BAT1`. See the [template reference](TEMPLATE_ja.md).

Use `drmgreet --debug-events` to trace DRM notifications and UPower battery updates, including event filtering, connector probes, modesets, and battery readings. The trace goes to standard error. With greetd, add the flag to the greeter command and capture the log with `journalctl -u greetd -b -o cat`. With preview, run `drmgreet --preview --debug-events 2> /tmp/drmgreet-events.log`.

drmgreet probes all DRM connectors at startup and when it regains its VT. A `HOTPLUG=1` change on the selected card reprobes the connector named by `CONNECTOR`, or all connectors when the notification supplies no connector ID.

`position` accepts CSS-style values such as `center`, `left top`, `75% 25%`, or `right 12px bottom 8px`. Use `width` for the maximum entry width, `padding` for the space inside entries, `gap` for the space between entries, `radius` for entry corner radius, and `margin` for the space from the entries to the panel edge. Sizes are in pixels. Panels shrink on narrow outputs. Omit `width` or set `width=#null` to size the panel to its widest visible entry. Set `align` to `left`, `center` (the default), or `right` to align text inside the panel.

![Panel diagram showing width, padding, gap, radius, and margin](panel-layout.svg)

```kdl
display-padding 16

panel position="center" width=320 padding=4 gap=4 radius=6 margin=8 {
    notice placeholder="Welcome back!" verifying="..."
    text "${date:%F %R}"
    separator
    session
    user
    password
}

panel position="top left" align=left {
    text "${log}" wrap=#true
}

// panel position="bottom left" width=180 {
//     text "Startup: ${startup_time} ms"
// }
```

A `notice` entry reserves one line when empty. Set `placeholder="Welcome back!"` to show a message while no notice is active. Set `verifying="..."` to show text while an authentication reply is pending and there is no notice from that attempt. If omitted, the placeholder is used. Notice changes crossfade, including the return to the placeholder on Esc. All `text` commands run after the first DRM frame. They receive `STARTUP_TIME`, the elapsed time from process start to that frame as an integer number of milliseconds. The older `startup-time` entry is an alias for the `text` entry above.

`${log}` shows recoverable diagnostics such as shader compilation and link failures or background image errors. An empty `text "${log}"` takes no space, and its panel is hidden if it has no other visible entries.

Use `wrap=#true` on a `text` entry to wrap its lines inside the resolved panel width. Wrapping prefers whitespace and falls back to character boundaries. The default is `wrap=#false`. With `width=#null` or no width, the panel sizes to its unwrapped contents up to the space available on screen. Final newlines count as blank lines.

A `separator` draws a horizontal rule between the left and right padding. Its default thickness is 1 px. Use `separator thickness=2` to change it. The panel's `gap` controls spacing around the rule. Set `width` explicitly for a panel containing only separators. The line mask in R uses `max(radius - padding, thickness / 2)` as its corner radius, clamped to half the line dimensions. The entry tag in G fills the line rectangle.

Animation durations are set in milliseconds. Use `0` to disable an individual animation.

```kdl
animation {
    focus-ms 140
    alignment-ms 120
    selection-ms 120
    placeholder-fade-ms 120
    notice-fade-ms 120
    image-fade-ms 250
}
```

`focus-ms` controls the focus panel, `alignment-ms` controls typed text alignment, and `selection-ms` controls the slide for selected options. `placeholder-fade-ms` controls placeholder fade-in and the password brightness transition during verification. `notice-fade-ms` controls the notice crossfade duration.

`make main.frag` exports the built-in UI shader using `--print-default-shader`. The install target places it at `/usr/share/drmgreet/main.frag`. Copy it to customize the UI.

```sh
sudo install -D -m 0644 /usr/share/drmgreet/main.frag /etc/drmgreet/main.frag
```

drmgreet automatically reads `/etc/drmgreet/main.frag`. The GLSL ES 3.00 shader draws the final frame from an `RG8` UI texture using four fullscreen vertices. It must sample `uniform sampler2D ui_texture` and can use `uniform vec2 resolution` for the current output size. Use `texelFetch(ui_texture, ivec2(gl_FragCoord.xy), 0).rg` to read a pixel without interpolating element IDs.

- `R` is glyph coverage multiplied by brightness, from 0 to 1.
- Decode `G` with `int tag = int(round(ui.g * 255.0));`. The upper four bits (`tag >> 4`) identify the panel. The lower four bits (`tag & 15`) identify the entry. Configured panels are numbered `1`–`15` and entries are numbered `1`–`15` within each panel, in configuration order. Panel `0` is outside the panels and entry `0` is panel padding or a gap. In the default layout, the separator is panel `1`, entry `3`, the notice is panel `1`, entry `1`, and the log is panel `2`, entry `1`. At overlapping pixels, regions drawn later take precedence.

`uniform vec4 focus_rect` contains the animated focus rectangle as `x, y, width, height` in pixels from the bottom-left corner. `uniform float focus_radius` carries its corner radius. Rounded panel bounds are encoded in G.

`uniform float time` receives monotonic seconds since process startup. If `time` is active in the linked shader, drmgreet composites every frame. A declaration optimized out by the linker leaves rendering driven by input and UI changes.

The built-in GLES shader uses the first `/etc/drmgreet/image.*` match as the background and applies a centered cover crop. PNG, JPEG, and WebP are supported. If the match cannot be decoded or is absent, the shader receives a transparent 1×1 texture with `image_resolution = vec2(0.0)`. Custom shaders can declare `uniform sampler2D image` and `uniform vec2 image_resolution` to use the background. Texture coordinates start at the bottom left. The built-in shader multiplies the background alpha by `uniform float image_fade`. The value starts at 0 and rises linearly to 1 over `image-fade-ms` after the image is uploaded. Set the duration to 0 for immediate display.

drmgreet reads the Wayland session name and `Exec` entry from each `.desktop` file and passes the command and its arguments to greetd. For example, `Exec=start-hyprland` in `hyprland.desktop` launches Hyprland. Standard arguments and quoting are supported. The state file records the last username and the session ID for each user. The session field starts empty if there is no matching remembered session.

The first Backspace on a selected session expands it into the executable and its arguments, such as `uwsm start -- hyprland.desktop`. Press Backspace again to delete a character. You can also type a command directly. Use quotes for arguments containing spaces, such as `"/home/demo/my session" --debug`. Enter or Tab accepts the command. After authentication, greetd runs it as the authenticated user. Arguments are passed literally, including relative names. Shell expansion, pipelines, and redirection are unavailable. Accepting an expanded command uses it as a typed command for the current login. Esc before accepting restores the original session choice.

To use CJK and Nerd Fonts glyphs, install fonts that include them. On Arch Linux, examples include `noto-fonts-cjk` and `ttf-nerd-fonts-symbols`. drmgreet can also render Nerd Fonts glyphs from supplementary private-use areas outside the Basic Multilingual Plane (BMP).

## Update the AUR package

On Arch Linux, `make aur` generates `PKGBUILD` and `.SRCINFO`, clones `aur:greetd-drmgreet-git.git` into a temporary directory, and commits and pushes the changes. Here, `aur` is the SSH host alias for the AUR. You need write access to the AUR repository and a configured Git commit identity.

```sh
git fetch origin main
make aur
```

`greetd-drmgreet-git` builds from GitHub's `main` branch. If new source commits only change `pkgver`, the target skips the push. If the package definition changes while `pkgver` stays the same, the target increments `pkgrel`.

Use `make aur-files` to generate the files without publishing. The default output directory is `target/aur/greetd-drmgreet-git/`, and the initial package version is derived from `origin/main`. Use `AUR_DIR` to change the output directory, `AUR_REF` to select a Git reference, and `AUR_REMOTE` to change the publication destination.

## Controls

Three fields are stacked in the center of the display in this order: session, user, and password. Empty fields display a dimmed label that disappears when a value is entered. Text is centered within fields up to 320 pixels wide by default. Set the panel’s `width` to change the maximum. A rounded highlight moves to the focused field over 140 ms by default. The field accepts input as soon as focus changes. The first typed value immediately replaces the placeholder or selected option. Subsequent edits animate the text alignment. Clearing the field fades its placeholder in at its final position. Long values scroll so their end remains visible.

- Use Up, Down, Tab, or Shift-Tab to move between fields. Ctrl-S jumps to the session field.
- In the session and user fields, use Left and Right to cycle through the options. The new option slides in from one character cell on the side of the arrow you pressed. Press Enter to advance to the next field. You can also type the username directly.
- You can start typing a masked password before selecting a user. With the user and session selected, press Enter in the password field to start authentication. Moving focus and typing alone never start a login attempt. Password editing remains available during verification, and the masked text dims while the request is pending. If verification fails, the draft is preserved, its normal brightness returns, and the error message appears in the notice entry. Press Enter to try again. In the password field, Esc clears the current draft if it is nonempty, including during verification. Esc dismisses notices and keeps focus in the current field. Pending verification continues and the next notice appears when it arrives. Ctrl-C exits.

drmgreet uses the Linux VT keymap for input and releases or reacquires DRM master when switching VTs. Verify physical display output and the handoff to Hyprland on a machine with an accessible DRM device.
