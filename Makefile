CARGO ?= cargo
PREFIX ?= /usr
BINDIR ?= $(PREFIX)/bin
DATADIR ?= /usr/share
TMPFILESDIR ?= /usr/lib/tmpfiles.d
DESTDIR ?=
QEMU_ARGS ?=
AUR_DIR ?= target/aur/greetd-drmgreet-git
AUR_REF ?= origin/main
AUR_REMOTE ?= aur:greetd-drmgreet-git.git

BINARY := target/release/drmgreet

.PHONY: all test-qemu test-qemu-hyprland install aur aur-files

all: build

build: $(BINARY)

$(BINARY): Cargo.toml Cargo.lock $(wildcard src/*.rs src/*.frag)
	$(CARGO) build --locked --release --target-dir target

test-qemu:
	./test-qemu.py $(QEMU_ARGS)

test-qemu-hyprland:
	@command -v hyprctl >/dev/null && command -v jq >/dev/null || { \
	  printf '%s\n' 'test-qemu-hyprland requires hyprctl and jq.' >&2; exit 1; \
	}
	@resolution=$$(hyprctl -j monitors | jq -er 'map(select(.focused))[0] // .[0] // empty | "\(.width)x\(.height)"') && \
	  GREETER_QEMU_RESOLUTION="$$resolution" ./test-qemu.py $(QEMU_ARGS)

config.toml: $(BINARY) Makefile
	@config=$$("$(BINARY)" --print-default-config) && { \
	  printf '%s\n' '# Copy this template to /etc/drmgreet/config.toml.' \
	    '# Uncomment and edit only the settings you want to override.' \
	    '# Unset drm_device and session_dirs use automatic discovery. The values below are examples.' ''; \
	  printf '%s\n' "$$config" | sed 's/^/# /'; \
	} > "$@"

default.frag: $(BINARY) Makefile
	"$(BINARY)" --print-default-shader > "$@"

install: build config.toml default.frag
	install -D -m 0755 "$(BINARY)" "$(DESTDIR)$(BINDIR)/drmgreet"
	install -D -m 0644 config.toml "$(DESTDIR)$(DATADIR)/drmgreet/config.toml"
	install -D -m 0644 default.frag "$(DESTDIR)$(DATADIR)/drmgreet/default.frag"
	install -D -m 0644 drmgreet.tmpfiles "$(DESTDIR)$(TMPFILESDIR)/drmgreet.conf"

aur: aur-files
	bash packaging/aur/publish.sh "$(AUR_REMOTE)" "$(AUR_DIR)/PKGBUILD"

aur-files:
	@command -v makepkg >/dev/null || { printf '%s\n' 'make aur-files requires makepkg.' >&2; exit 1; }
	@revision=$$(git rev-list --count "$(AUR_REF)") && commit=$$(git rev-parse --short=12 "$(AUR_REF)") && \
	  mkdir -p -- "$(AUR_DIR)" && \
	  sed "s/@PKGVER@/r$$revision.g$$commit/" packaging/aur/PKGBUILD.in > "$(AUR_DIR)/PKGBUILD" && \
	  cd "$(AUR_DIR)" && makepkg --printsrcinfo > .SRCINFO
