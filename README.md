# drmgreet

implemented by GPT-6.2 Sol low

Fast simple and customizable greeter for greetd

![capture on qemu](docs/capture.avif)

## Features
- DRM/KMS
	- no compositor
	- Multiple displays on one DRM card
	- CJK, Nerd Fonts
- OpenGL ES
	- Custom GLSL UI compositing shader
	- Texture loading for wallpaper
- Customizable UI
	- KDL config file

## Install

1. Install
	- Arch Linux (AUR)
		```sh
		yay -S greetd-drmgreet-git
		```
	- Build (MakeFile)
		Make sure `cargo` is installed
		```sh
		make
		sudo make install
		```
1. Edit `/etc/greetd/config.toml`
	```toml
		command="drmgreet"
	```
1. (Optional) Place `/etc/drmgreet/image.*`
	> Supported format: JPEG PNG WebP
1. (Optional) Edit `/etc/drmgreet/config.kdl`
	> Template at `/usr/share/drmgreet/config.kdl`
1. (Optional) Edit `/etc/drmgreet/main.frag`
	> Template at `/usr/share/drmgreet/main.frag`
1. Enable greetd
	```sh
	systemctl enable greetd
	```

## Source layout

- [`src/main.rs`](src/main.rs) contains the CLI and wires the greeter together.
- [`src/config.rs`](src/config.rs) loads and validates KDL settings. [`src/default.kdl`](src/default.kdl) holds the built-in defaults.
- [`src/input`](src/input) handles libinput, XKB, and keybindings.
- [`src/login`](src/login) handles form state, session discovery, greetd IPC, and login history.
- [`src/ui`](src/ui) handles the screen, layout, and UI diagnostics. [`src/ui/text`](src/ui/text) handles template expansion and command output.
- [`src/drm`](src/drm) handles VT ownership, DRM/KMS, display events, capture, and GLES or CPU rendering.
- [`src/battery.rs`](src/battery.rs) reads UPower data. [`src/event_log.rs`](src/event_log.rs) traces runtime events.

## Documentation

- [English guide](docs/README-CODEX.md)
- [日本語ガイド](docs/README-CODEX_ja.md)
- [要件](docs/REQUIREMENTS_ja.md)
