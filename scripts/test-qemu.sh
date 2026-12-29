#!/usr/bin/env bash
set -euo pipefail

usage() {
    cat <<'USAGE'
Usage: scripts/test-qemu.sh [--build-only]

Build and boot the DRM greeter's demo in a disposable Arch kernel/initramfs.
  --build-only             Generate the initramfs without launching QEMU.
  GREETER_QEMU_KERNEL      Path to vmlinuz (default: matching installed kernel).
  GREETER_QEMU_KVER        Installed module version (default: uname -r).
  GREETER_QEMU_RESOLUTION  auto (Hyprland), default (windowed), or WIDTHxHEIGHT.
  GREETER_QEMU_TIMEZONE    IANA time zone (default: host /etc/localtime).
  GREETER_QEMU_RENDERER    gles (default, software OpenGL ES) or cpu.
  GREETER_QEMU_CONFIG      TOML file to install as /etc/drmgreet/config.toml in the guest.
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
tools=(cargo mkinitcpio setsid mount kmod fc-conflist fc-match fc-list date zstd)
if ! "$build_only"; then
    tools+=(qemu-system-x86_64)
fi
for tool in "${tools[@]}"; do
    command -v "$tool" >/dev/null || die "missing command: $tool (see README.md)"
done

renderer=${GREETER_QEMU_RENDERER:-gles}
cargo_features=(--no-default-features)
memory=512
case "$renderer" in
    cpu) ;;
    gles)
        cargo_features=(--no-default-features --features gles)
        memory=1024
        for file in /usr/lib/libEGL_mesa.so.0 /usr/lib/dri/kms_swrast_dri.so \
            /usr/share/glvnd/egl_vendor.d/50_mesa.json; do
            [[ -r "$file" ]] || die "missing Mesa component: $file (install mesa and libglvnd)"
        done
        ;;
    *) die 'GREETER_QEMU_RENDERER must be cpu or gles' ;;
esac

video_device=virtio-vga
kernel_args='rdinit=/drmgreet-init console=tty0 console=ttyS0 quiet'
if ! "$build_only"; then
    resolution=${GREETER_QEMU_RESOLUTION:-auto}
    if [[ "$resolution" == auto ]]; then
        resolution=default
        if command -v hyprctl >/dev/null && command -v jq >/dev/null; then
            if native=$(hyprctl -j monitors 2>/dev/null |
                jq -er 'map(select(.focused))[0] // .[0] // empty | "\(.width)x\(.height)"' 2>/dev/null); then
                resolution=$native
            fi
        fi
    fi
    if [[ "$resolution" != default ]]; then
        [[ "$resolution" =~ ^([1-9][0-9]{0,3})x([1-9][0-9]{0,3})$ ]] ||
            die 'GREETER_QEMU_RESOLUTION must be auto, default, or WIDTHxHEIGHT (for example 1920x1200)'
        video_device+=",xres=${BASH_REMATCH[1]},yres=${BASH_REMATCH[2]}"
        kernel_args+=" video=Virtual-1:$resolution"
    fi
fi

kernel_version=${GREETER_QEMU_KVER:-$(uname -r)}
kernel=${GREETER_QEMU_KERNEL:-/usr/lib/modules/$kernel_version/vmlinuz}
[[ -r "$kernel" ]] || die "kernel image not readable: $kernel"
[[ -d "/usr/lib/modules/$kernel_version" ]] || die "modules not found for $kernel_version"
zoneinfo=/usr/share/zoneinfo
if [[ -n "${GREETER_QEMU_TIMEZONE:-}" ]]; then
    localtime=$(realpath -e -- "$zoneinfo/$GREETER_QEMU_TIMEZONE") ||
        die "unknown time zone: $GREETER_QEMU_TIMEZONE"
    [[ "$localtime" == "$zoneinfo/"* ]] || die "unknown time zone: $GREETER_QEMU_TIMEZONE"
elif [[ -r /etc/localtime ]]; then
    localtime=$(realpath -e -- /etc/localtime)
else
    localtime=$(realpath -e -- "$zoneinfo/UTC") || die 'install tzdata to use UTC'
fi
[[ -f "$localtime" && $(head -c 4 -- "$localtime") == TZif ]] ||
    die "invalid time zone file: $localtime"

busybox=/usr/lib/initcpio/busybox
[[ -x "$busybox" ]] || die 'initramfs BusyBox not found (install mkinitcpio)'

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
output="$root/target/qemu"
mkdir -p -- "$output"
work=$(mktemp -d "$output/build.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT

cargo build --locked --release "${cargo_features[@]}" --manifest-path "$root/Cargo.toml" --target-dir "$output/cargo"
export GREETER_QEMU_PAYLOAD="$work"
export GREETER_QEMU_RENDERER="$renderer"
export GREETER_QEMU_BINARY="$output/cargo/release/drmgreet"
export GREETER_QEMU_BUSYBOX="$busybox"
export GREETER_QEMU_HOST_CWD="$PWD"
export GREETER_QEMU_LOCALTIME="$localtime"

# Preserve absolute paths so Fontconfig's includes and font directories
# resolve inside the guest the same way they do on the host.
font_pattern=monospace
if [[ -n "${GREETER_QEMU_CONFIG:-}" ]]; then
    command -v python3 >/dev/null || die 'python3 (3.11 or later) is required for GREETER_QEMU_CONFIG'
    cp -- "$GREETER_QEMU_CONFIG" "$work/config.toml"
    font_pattern=$(python3 - "$work/config.toml" <<'PY_CONFIG'
import sys
import tomllib

with open(sys.argv[1], "rb") as config:
    font = tomllib.load(config).get("font", "monospace")
if not isinstance(font, str):
    sys.exit("font must be a TOML string")
print(font)
PY_CONFIG
    )
fi
fc-conflist > "$work/config-list"
fc-match --sort --format '%{file}\n' -- "$font_pattern" > "$work/font-list"
[[ -s "$work/font-list" ]] || die "Fontconfig found no fonts for $font_pattern"
{
    while IFS= read -r entry; do
        [[ "$entry" == "+ /"* ]] || continue
        file=${entry#"+ "}
        printf '%s\n' "${file%%: *}"
    done < "$work/config-list"
    cat "$work/font-list"
    fc-list --format '%{family}\t%{file}\n' |
        awk -F '\t' '$1 ~ /Nerd Font/ { print $2 }'
} | sort -u > "$work/font-files"
printf '%s\n' "$HOME" "${XDG_CONFIG_HOME:-}" "${XDG_CONFIG_DIRS:-}" \
    "${XDG_DATA_HOME:-}" "${XDG_DATA_DIRS:-}" "${FONTCONFIG_FILE:-}" "${FONTCONFIG_PATH:-}" \
    "${FC_LANG:-${LC_ALL:-${LC_CTYPE:-${LANG:-C.UTF-8}}}}" "$PWD" > "$work/font-env"
printf '%s' "$font_pattern" > "$work/font-pattern"

touch "$work/software-gles"
cat > "$work/init" <<'GUEST_INIT'
#!/bin/sh
export PATH=/usr/bin
export LANG=C.UTF-8
export TERM=linux
{
    IFS= read -r HOME
    for name in XDG_CONFIG_HOME XDG_CONFIG_DIRS XDG_DATA_HOME XDG_DATA_DIRS FONTCONFIG_FILE FONTCONFIG_PATH FC_LANG; do
        IFS= read -r value
        if [ -n "$value" ]; then
            export "$name=$value"
        fi
    done
    IFS= read -r host_cwd
} < /etc/drmgreet-font-env
export HOME
if [ -e /etc/drmgreet-software-gles ]; then
    export LIBGL_ALWAYS_SOFTWARE=1
fi
cd "$host_cwd"
font_pattern=$(busybox cat /etc/drmgreet-font-pattern)

fail() {
    printf 'QEMU drmgreet: %s\n' "$*" >&2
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

fc-match --format 'QEMU drmgreet: Fontconfig matched %{family} (%{file})\n' -- "$font_pattern"

while :; do
    printf 'QEMU drmgreet: starting DRM preview on tty1\n'
    status=0
    setsid --ctty --wait /usr/bin/drmgreet --preview </dev/tty1 >/dev/tty1 || status=$?
    printf 'QEMU drmgreet: preview exited with status %s\n' "$status"
    printf '\nEnter: run the preview again. Close the QEMU window to quit.\n' >/dev/tty1
    setsid --ctty --wait /bin/sh -c 'read -r unused' </dev/tty1 >/dev/tty1 2>&1
done
GUEST_INIT
chmod 755 "$work/init"

mkdir -- "$work/install"
cat > "$work/install/drmgreet-qemu" <<'HOOK'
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
    add_binary "$GREETER_QEMU_BINARY" /usr/bin/drmgreet
    if [[ "$GREETER_QEMU_RENDERER" == gles ]]; then
        # These drivers are loaded dynamically and do not appear in drmgreet's ldd output.
        add_file "$GREETER_QEMU_PAYLOAD/software-gles" /etc/drmgreet-software-gles
        add_file /usr/share/glvnd/egl_vendor.d/50_mesa.json
        local driver
        for driver in /usr/lib/libEGL_mesa.so.0 /usr/lib/gbm/dri_gbm.so \
            /usr/lib/dri/{kms_swrast,swrast}_dri.so /usr/lib/libgallium-*.so; do
            [[ -f "$driver" ]] || continue
            add_binary "$driver" || return 1
        done
    fi
    add_file "$GREETER_QEMU_PAYLOAD/init" /drmgreet-init 755
    add_file "$GREETER_QEMU_PAYLOAD/font-env" /etc/drmgreet-font-env
    add_file "$GREETER_QEMU_PAYLOAD/font-pattern" /etc/drmgreet-font-pattern
    if [[ -f "$GREETER_QEMU_PAYLOAD/config.toml" ]]; then
        add_file "$GREETER_QEMU_PAYLOAD/config.toml" /etc/drmgreet/config.toml 644
    fi
    add_file "$GREETER_QEMU_LOCALTIME" /etc/localtime 644
    local file
    while IFS= read -r file; do
        [[ "$file" == /* && -f "$file" ]] || return 1
        add_file "$(realpath -e -- "$file")" "$file" 644 || return 1
    done < "$GREETER_QEMU_PAYLOAD/font-files"
    add_dir "$GREETER_QEMU_HOST_CWD"
    add_dir /var/cache/fontconfig
}
HOOK

cat > "$work/mkinitcpio.conf" <<'CONFIG'
MODULES=(virtio_pci virtio_gpu i8042 atkbd)
BINARIES=()
FILES=()
HOOKS=(drmgreet-qemu)
CONFIG

mkinitcpio -k "$kernel_version" -D "$work" -c "$work/mkinitcpio.conf" \
    --nopost -z zstd -g "$work/initramfs.img"
image="$output/drmgreet-initramfs.img"
mv -- "$work/initramfs.img" "$image"
printf 'QEMU initramfs: %s\n' "$image"

if ! "$build_only"; then
    qemu-system-x86_64 \
        -machine q35,accel=kvm:tcg -m "$memory" -rtc base=utc \
        -kernel "$kernel" -initrd "$image" \
        -append "$kernel_args" \
        -vga none -device "$video_device" -display gtk \
        -nic none -serial stdio -monitor none -no-reboot
fi
