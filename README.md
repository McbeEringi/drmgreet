# drmgreet

implemented by GPT-6.2 Sol low

Fast simple and customizable greeter for greetd

## Features
- DRM/KMS
	- no compositor
	- Multiple displays on one DRM card
	- CJK, Nerd Fonts
- OpenGL ES
	- Custom GLSL fragment shader background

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
1. (Optional) Edit `/etc/drmgreet/config.toml`
	> Template at `/usr/share/drmgreet/config.toml`
1. Enable greetd
	```sh
	systemctl enable greetd
	```
