#!/usr/bin/env bash
set -euo pipefail

usage() {
    cat <<'USAGE'
Usage: scripts/test-qemu.sh [--build-only]

Build and boot the DRM greeter's demo in a disposable Arch kernel/initramfs.
  --build-only             Generate the initramfs without launching QEMU.
  GREETER_QEMU_KERNEL      Path to vmlinuz (default: matching installed kernel).
  GREETER_QEMU_KVER        Installed module version (default: uname -r).
USAGE
}

build_only=false
case "${1-}" in
    '') ;;
    --build-only) build_only=true ;;
    -h|--help) usage; exit 0 ;;
    *) usage >&2; exit 2 ;;
esac
if (( $# > 1 )); then
    usage >&2
    exit 2
fi

die() {
    printf 'test-qemu: %s\n' "$*" >&2
    exit 1
}

[[ $(uname -m) == x86_64 ]] || die 'this script requires an x86_64 host'
tools=(cargo mkinitcpio setsid mount kmod fc-match date)
if ! "$build_only"; then
    tools+=(qemu-system-x86_64)
fi
for tool in "${tools[@]}"; do
    command -v "$tool" >/dev/null || die "missing command: $tool (see README.md)"
done

kernel_version=${GREETER_QEMU_KVER:-$(uname -r)}
kernel=${GREETER_QEMU_KERNEL:-/usr/lib/modules/$kernel_version/vmlinuz}
[[ -r "$kernel" ]] || die "kernel image not readable: $kernel"
[[ -d "/usr/lib/modules/$kernel_version" ]] || die "modules not found for $kernel_version"
font=/usr/share/fonts/TTF/DejaVuSansMono.ttf
busybox=/usr/lib/initcpio/busybox
[[ -r "$font" ]] || die 'DejaVu Sans Mono not found (install ttf-dejavu)'
[[ -x "$busybox" ]] || die 'initramfs BusyBox not found (install mkinitcpio)'

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
output="$root/target/qemu"
mkdir -p -- "$output"
work=$(mktemp -d "$output/build.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT

cargo build --locked --release --manifest-path "$root/Cargo.toml" --target-dir "$output/cargo"
export GREETER_QEMU_PAYLOAD="$work"
export GREETER_QEMU_BINARY="$output/cargo/release/greeter-rust"
export GREETER_QEMU_FONT="$font"
export GREETER_QEMU_BUSYBOX="$busybox"

cat > "$work/init" <<'GUEST_INIT'
#!/bin/sh
export PATH=/usr/bin
export HOME=/root
export LANG=C.UTF-8
export TERM=linux
export FONTCONFIG_FILE=/etc/greeter-fonts.conf

fail() {
    printf 'QEMU greeter: %s\n' "$*" >&2
    poweroff -f
    while :; do sleep 60; done
}

mount -t proc proc /proc || fail 'cannot mount proc'
mount -t sysfs sysfs /sys || fail 'cannot mount sysfs'
mount -t devtmpfs devtmpfs /dev || fail 'cannot mount devtmpfs'
for driver in virtio_pci virtio_gpu i8042 atkbd; do
    modprobe "$driver" || fail "cannot load $driver"
done
[ -c /dev/tty1 ] || fail 'guest has no Linux VT'
[ -e /dev/dri/card0 ] || fail 'virtio-gpu did not create a DRM card'

while :; do
    printf 'QEMU greeter: starting DRM preview on tty1\n'
    status=0
    setsid --ctty --wait /usr/bin/greeter-rust --preview </dev/tty1 >/dev/tty1 2>&1 || status=$?
    printf 'QEMU greeter: preview exited with status %s\n' "$status"
    printf '\nEnter: run the preview again. Close the QEMU window to quit.\n' >/dev/tty1
    setsid --ctty --wait /bin/sh -c 'read -r unused' </dev/tty1 >/dev/tty1 2>&1
done
GUEST_INIT
chmod 755 "$work/init"

cat > "$work/fonts.conf" <<'FONT_CONFIG'
<?xml version="1.0"?>
<!DOCTYPE fontconfig SYSTEM "urn:fontconfig:fonts.dtd">
<fontconfig>
  <dir>/usr/share/fonts/TTF</dir>
  <cachedir>/var/cache/fontconfig</cachedir>
  <alias>
    <family>monospace</family>
    <prefer><family>DejaVu Sans Mono</family></prefer>
  </alias>
</fontconfig>
FONT_CONFIG

mkdir -- "$work/install"
cat > "$work/install/greeter-qemu" <<'HOOK'
build() {
    add_binary "$GREETER_QEMU_BUSYBOX" /usr/bin/busybox
    add_symlink /usr/bin/sh busybox
    add_symlink /usr/bin/poweroff busybox
    add_symlink /usr/bin/sleep busybox
    add_binary mount
    add_binary setsid
    add_binary kmod
    add_symlink /usr/bin/modprobe kmod
    add_binary fc-match
    add_binary date
    add_binary "$GREETER_QEMU_BINARY" /usr/bin/greeter-rust
    add_file "$GREETER_QEMU_PAYLOAD/init" /greeter-init 755
    add_file "$GREETER_QEMU_PAYLOAD/fonts.conf" /etc/greeter-fonts.conf
    add_file "$GREETER_QEMU_FONT" /usr/share/fonts/TTF/DejaVuSansMono.ttf
    add_dir /var/cache/fontconfig
}
HOOK

cat > "$work/mkinitcpio.conf" <<'CONFIG'
MODULES=(virtio_pci virtio_gpu i8042 atkbd)
BINARIES=()
FILES=()
HOOKS=(greeter-qemu)
CONFIG

mkinitcpio -k "$kernel_version" -D "$work" -c "$work/mkinitcpio.conf" \
    --nopost -z cat -g "$work/initramfs.img"
image="$output/greeter-initramfs.img"
mv -- "$work/initramfs.img" "$image"
printf 'QEMU initramfs: %s\n' "$image"

if ! "$build_only"; then
    qemu-system-x86_64 \
        -machine q35,accel=kvm:tcg -m 512 \
        -kernel "$kernel" -initrd "$image" \
        -append 'rdinit=/greeter-init console=tty0 console=ttyS0 quiet' \
        -vga none -device virtio-vga -display gtk \
        -nic none -serial stdio -monitor none -no-reboot
fi
