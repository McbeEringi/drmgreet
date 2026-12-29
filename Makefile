CARGO ?= cargo
PREFIX ?= /usr/local
BINDIR ?= $(PREFIX)/bin
DATADIR ?= /usr/share
TMPFILESDIR ?= /usr/lib/tmpfiles.d
DESTDIR ?=
QEMU_ARGS ?=

BINARY := target/release/drmgreet

.PHONY: all build test-qemu install

all: build

build:
	$(CARGO) build --locked --release --target-dir target

test-qemu:
	./scripts/test-qemu.sh $(QEMU_ARGS)

install:
	@test -x "$(BINARY)" || { printf '%s\n' 'Run make to build the release binary before installing.' >&2; exit 1; }
	install -D -m 0755 "$(BINARY)" "$(DESTDIR)$(BINDIR)/drmgreet"
	install -D -m 0644 assets/config.toml "$(DESTDIR)$(DATADIR)/drmgreet/config.toml"
	install -D -m 0644 assets/drmgreet.tmpfiles "$(DESTDIR)$(TMPFILESDIR)/drmgreet.conf"
