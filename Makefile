CARGO ?= cargo
PREFIX ?= /usr/local
BINDIR ?= $(PREFIX)/bin
DATADIR ?= /usr/share
TMPFILESDIR ?= /usr/lib/tmpfiles.d
DESTDIR ?=
QEMU_ARGS ?=

BINARY := target/release/drmgreet

.PHONY: all test-qemu install

all: build

build: $(BINARY)

$(BINARY): Cargo.toml Cargo.lock $(wildcard src/*.rs)
	$(CARGO) build --locked --release --target-dir target

test-qemu:
	./scripts/test-qemu.sh $(QEMU_ARGS)

config.toml: $(BINARY)
	@tmp=$$(mktemp "$@.XXXXXXXX") && \
	  trap 'rm -f -- "$$tmp"' EXIT && \
	  "$(BINARY)" --print-default-config > "$$tmp" && chmod 0644 "$$tmp" && mv -f -- "$$tmp" "$@"

install: build config.toml
	install -D -m 0755 "$(BINARY)" "$(DESTDIR)$(BINDIR)/drmgreet"
	install -D -m 0644 config.toml "$(DESTDIR)$(DATADIR)/drmgreet/config.toml"
	install -D -m 0644 assets/drmgreet.tmpfiles "$(DESTDIR)$(TMPFILESDIR)/drmgreet.conf"
