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
CPU_BINARY := target/cpu/release/drmgreet
SOURCES := Cargo.toml Cargo.lock $(shell find cargo -type f \( -name Cargo.toml -o -name '*.rs' -o -name '*.frag' -o -name '*.kdl' \))
CONFIG_BINARY := $(if $(filter cpu,$(GREETER_QEMU_RENDERER)),$(CPU_BINARY),$(BINARY))
QEMU_SHADER := $(if $(filter cpu,$(GREETER_QEMU_RENDERER)),,main.frag)

.PHONY: all test-qemu install aur aur-files

all: build

build: $(BINARY)

build-cpu: $(CPU_BINARY)

$(BINARY): $(SOURCES)
	$(CARGO) build --locked --release -p drmgreet --target-dir target

$(CPU_BINARY): $(SOURCES)
	$(CARGO) build --locked --release -p drmgreet --no-default-features --target-dir target/cpu

test-qemu: config.kdl $(QEMU_SHADER)
	@set --; \
	if [ -n "$(QEMU_SHADER)" ]; then \
	  for image in image.*; do \
	    if [ -f "$$image" ]; then set -- --image "$$image"; break; fi; \
	  done; \
	fi; \
	./test-qemu.py $(if $(GREETER_QEMU_CONFIG),,--config config.kdl $(if $(QEMU_SHADER),--shader $(QEMU_SHADER))) "$$@" $(QEMU_ARGS)

config.kdl: $(CONFIG_BINARY) Makefile
	"$(CONFIG_BINARY)" --print-default-config > "$@"

main.frag: $(BINARY) Makefile
	"$(BINARY)" --print-default-shader > "$@"

install: build config.kdl main.frag
	install -D -m 0755 "$(BINARY)" "$(DESTDIR)$(BINDIR)/drmgreet"
	install -D -m 0644 config.kdl "$(DESTDIR)$(DATADIR)/drmgreet/config.kdl"
	install -D -m 0644 main.frag "$(DESTDIR)$(DATADIR)/drmgreet/main.frag"
	install -D -m 0644 drmgreet.tmpfiles "$(DESTDIR)$(TMPFILESDIR)/drmgreet.conf"

aur: aur-files
	bash packaging/aur/publish.sh "$(AUR_REMOTE)" "$(AUR_DIR)/PKGBUILD"

aur-files:
	@command -v makepkg >/dev/null || { printf '%s\n' 'make aur-files requires makepkg.' >&2; exit 1; }
	@revision=$$(git rev-list --count "$(AUR_REF)") && commit=$$(git rev-parse --short=12 "$(AUR_REF)") && \
	  mkdir -p -- "$(AUR_DIR)" && \
	  sed "s/@PKGVER@/r$$revision.g$$commit/" packaging/aur/PKGBUILD.in > "$(AUR_DIR)/PKGBUILD" && \
	  cd "$(AUR_DIR)" && makepkg --printsrcinfo > .SRCINFO
