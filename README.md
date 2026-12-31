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

## Cargo workspace

- [`cargo/drmgreet`](cargo/drmgreet) contains the CLI and wires the greeter together.
- [`cargo/drmgreet-core`](cargo/drmgreet-core) contains configuration, templates, keybindings, form state, and layout.
- [`cargo/drmgreet-login`](cargo/drmgreet-login) handles authentication, greetd IPC, and login history.
- [`cargo/drmgreet-drm`](cargo/drmgreet-drm) handles VT and DRM/KMS, display events, and GLES or CPU rendering.

## Documentation

- [English guide](docs/README-CODEX.md)
- [日本語ガイド](docs/README-CODEX_ja.md)
- [要件](docs/REQUIREMENTS_ja.md)
