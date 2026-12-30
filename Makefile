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

.PHONY: all test-qemu install aur aur-files

all: build

build: $(BINARY)

$(BINARY): Cargo.toml Cargo.lock $(wildcard src/*.rs src/*.frag)
	$(CARGO) build --locked --release --target-dir target

test-qemu: config.kdl main.frag
	@set --; \
	for image in image.*; do \
	  if [ -f "$$image" ]; then set -- --image "$$image"; break; fi; \
	done; \
	./test-qemu.py $(if $(GREETER_QEMU_CONFIG),,--config config.kdl --shader main.frag) "$$@" $(QEMU_ARGS)

config.kdl: $(BINARY) Makefile
	@config=$$("$(BINARY)" --print-default-config) && { \
	  printf '%s\n' '// Copy this template to /etc/drmgreet/config.kdl.' \
	    '// Uncomment and edit only the settings you want to override.' \
	    '// If unset, session-dirs is discovered automatically. The value below is an example.' ''; \
	  printf '%s\n' "$$config" | sed 's|^|// |'; \
	} > "$@"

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
