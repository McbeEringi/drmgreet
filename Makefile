CARGO ?= cargo
PREFIX ?= /usr/local
BINDIR ?= $(PREFIX)/bin
DATADIR ?= /usr/share
TMPFILESDIR ?= /usr/lib/tmpfiles.d
DESTDIR ?=
QEMU_ARGS ?=

BINARY := target/release/drmgreet

.PHONY: all test-qemu test-qemu-hyprland install

all: build

build: $(BINARY)

$(BINARY): Cargo.toml Cargo.lock $(wildcard src/*.rs)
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

install: build config.toml
	install -D -m 0755 "$(BINARY)" "$(DESTDIR)$(BINDIR)/drmgreet"
	install -D -m 0644 config.toml "$(DESTDIR)$(DATADIR)/drmgreet/config.toml"
	install -D -m 0644 drmgreet.tmpfiles "$(DESTDIR)$(TMPFILESDIR)/drmgreet.conf"
