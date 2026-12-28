CARGO ?= cargo
PREFIX ?= /usr/local
BINDIR ?= $(PREFIX)/bin
DESTDIR ?=
QEMU_ARGS ?=

BINARY := target/release/greeter-rust

.PHONY: all build test-qemu install

all: build

build:
	$(CARGO) build --locked --release --target-dir target

test-qemu:
	./scripts/test-qemu.sh $(QEMU_ARGS)

install:
	@test -x "$(BINARY)" || { printf '%s\n' 'Run make to build the release binary before installing.' >&2; exit 1; }
	install -D -m 0755 "$(BINARY)" "$(DESTDIR)$(BINDIR)/minimal-greeter"
