#!/usr/bin/env python3
"""Build and boot the DRM greeter demo with a disposable Arch initramfs."""

import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib


GUEST_INIT = r'''#!/bin/sh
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
'''

HOOK = r'''build() {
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
'''

CONFIG = r'''MODULES=(virtio_pci virtio_gpu i8042 atkbd)
BINARIES=()
FILES=()
HOOKS=(drmgreet-qemu)
'''


def video_options():
    resolution = os.environ.get("GREETER_QEMU_RESOLUTION") or "auto"
    if resolution == "auto":
        resolution = "default"
        if shutil.which("hyprctl"):
            try:
                output = subprocess.check_output(
                    ["hyprctl", "-j", "monitors"], stderr=subprocess.DEVNULL
                )
                monitors = json.loads(output)
                if isinstance(monitors, list) and monitors:
                    monitor = next((m for m in monitors if m.get("focused")), monitors[0])
                    resolution = f"{monitor['width']}x{monitor['height']}"
            except (subprocess.CalledProcessError, ValueError, TypeError, KeyError, AttributeError):
                pass

    if resolution == "default":
        return "virtio-vga", ""
    match = re.fullmatch(r"([1-9][0-9]{0,3})x([1-9][0-9]{0,3})", resolution)
    if not match:
        raise ValueError("GREETER_QEMU_RESOLUTION must be auto, default, or WIDTHxHEIGHT")
    width, height = match.groups()
    return f"virtio-vga,xres={width},yres={height}", f" video=Virtual-1:{resolution}"


def timezone_file():
    zoneinfo = Path("/usr/share/zoneinfo")
    name = os.environ.get("GREETER_QEMU_TIMEZONE")
    if name:
        path = (zoneinfo / name).resolve()
        if not path.is_relative_to(zoneinfo.resolve()) or not path.is_file():
            raise ValueError(f"unknown time zone: {name}")
    elif os.access("/etc/localtime", os.R_OK):
        path = Path("/etc/localtime").resolve()
    else:
        path = (zoneinfo / "UTC").resolve()
        if not path.is_file():
            raise ValueError("install tzdata to use UTC")
    if not path.is_file():
        raise ValueError(f"invalid time zone file: {path}")
    with path.open("rb") as file:
        if file.read(4) != b"TZif":
            raise ValueError(f"invalid time zone file: {path}")
    return path


def prepare_fonts(work):
    pattern = "monospace"
    if config := os.environ.get("GREETER_QEMU_CONFIG"):
        guest_config = work / "config.toml"
        shutil.copyfile(config, guest_config)
        with guest_config.open("rb") as file:
            pattern = tomllib.load(file).get("font", pattern)
        if not isinstance(pattern, str):
            raise ValueError("font must be a TOML string")

    listing = subprocess.check_output(["fc-conflist"], text=True)
    files = {line[2:].split(": ", 1)[0] for line in listing.splitlines() if line.startswith("+ /")}
    matches = subprocess.check_output(
        ["fc-match", "--sort", "--format", "%{file}\n", "--", pattern], text=True
    ).splitlines()
    if not matches:
        raise ValueError(f"Fontconfig found no fonts for {pattern}")
    files.update(matches)
    listing = subprocess.check_output(["fc-list", "--format", "%{family}\t%{file}\n"], text=True)
    for line in listing.splitlines():
        family, separator, file = line.partition("\t")
        if separator and "Nerd Font" in family:
            files.add(file)
    (work / "font-files").write_text("".join(f"{file}\n" for file in sorted(files)))
    # Preserve the paths used by Fontconfig so its includes also resolve in the guest.
    keys = (
        "HOME", "XDG_CONFIG_HOME", "XDG_CONFIG_DIRS", "XDG_DATA_HOME", "XDG_DATA_DIRS",
        "FONTCONFIG_FILE", "FONTCONFIG_PATH",
    )
    language = next(
        (os.environ[key] for key in ("FC_LANG", "LC_ALL", "LC_CTYPE", "LANG") if os.environ.get(key)),
        "C.UTF-8",
    )
    values = [os.environ.get(key, "") for key in keys] + [language, os.getcwd()]
    (work / "font-env").write_text("\n".join(values) + "\n")
    (work / "font-pattern").write_text(pattern)


def build_image(root, output, renderer, kernel_version, busybox, localtime):
    cargo_target = output / "cargo"
    features = ["--no-default-features"]
    if renderer == "gles":
        features += ["--features", "gles"]
    subprocess.run(
        ["cargo", "build", "--locked", "--release", *features, "--manifest-path",
         root / "Cargo.toml", "--target-dir", cargo_target],
        check=True,
    )

    output.mkdir(parents=True, exist_ok=True)
    image = output / "drmgreet-initramfs.img"
    with tempfile.TemporaryDirectory(prefix="build.", dir=output) as directory:
        work = Path(directory)
        prepare_fonts(work)
        (work / "software-gles").touch()
        (work / "init").write_text(GUEST_INIT)
        (work / "init").chmod(0o755)
        (work / "install").mkdir()
        (work / "install/drmgreet-qemu").write_text(HOOK)
        (work / "mkinitcpio.conf").write_text(CONFIG)
        env = {
            **os.environ,
            "GREETER_QEMU_PAYLOAD": str(work),
            "GREETER_QEMU_RENDERER": renderer,
            "GREETER_QEMU_BINARY": str(cargo_target / "release/drmgreet"),
            "GREETER_QEMU_BUSYBOX": str(busybox),
            "GREETER_QEMU_HOST_CWD": os.getcwd(),
            "GREETER_QEMU_LOCALTIME": str(localtime),
        }
        subprocess.run(
            ["mkinitcpio", "-k", kernel_version, "-D", work, "-c", work / "mkinitcpio.conf",
             "--nopost", "-z", "zstd", "-g", work / "initramfs.img"],
            env=env, check=True,
        )
        (work / "initramfs.img").replace(image)
    return image


def main():
    parser = argparse.ArgumentParser(
        description=__doc__,
        formatter_class=argparse.RawDescriptionHelpFormatter,
        epilog="""Environment:
  GREETER_QEMU_KERNEL      Kernel image (default: matching installed kernel).
  GREETER_QEMU_KVER        Installed module version (default: uname -r).
  GREETER_QEMU_RESOLUTION  auto (Hyprland), default (windowed), or WIDTHxHEIGHT.
  GREETER_QEMU_TIMEZONE    IANA time zone (default: host /etc/localtime).
  GREETER_QEMU_RENDERER    gles (default, software OpenGL ES) or cpu.
  GREETER_QEMU_CONFIG      TOML file to install as /etc/drmgreet/config.toml in the guest.""",
    )
    parser.add_argument("--build-only", action="store_true", help="generate the initramfs without launching QEMU")
    args = parser.parse_args()

    host = os.uname()
    if host.machine != "x86_64":
        raise ValueError("this script requires an x86_64 host")
    tools = ["cargo", "mkinitcpio", "setsid", "mount", "kmod", "fc-conflist", "fc-match", "fc-list", "date", "zstd"]
    if not args.build_only:
        tools.append("qemu-system-x86_64")
    for tool in tools:
        if not shutil.which(tool):
            raise ValueError(f"missing command: {tool} (see README.md)")

    renderer = os.environ.get("GREETER_QEMU_RENDERER") or "gles"
    if renderer not in ("cpu", "gles"):
        raise ValueError("GREETER_QEMU_RENDERER must be cpu or gles")
    if renderer == "gles":
        for file in (
            "/usr/lib/libEGL_mesa.so.0", "/usr/lib/dri/kms_swrast_dri.so",
            "/usr/share/glvnd/egl_vendor.d/50_mesa.json",
        ):
            if not os.access(file, os.R_OK):
                raise ValueError(f"missing Mesa component: {file} (install mesa and libglvnd)")
    kernel_version = os.environ.get("GREETER_QEMU_KVER") or host.release
    modules = Path("/usr/lib/modules") / kernel_version
    kernel = Path(os.environ.get("GREETER_QEMU_KERNEL") or modules / "vmlinuz")
    if not os.access(kernel, os.R_OK):
        raise ValueError(f"kernel image not readable: {kernel}")
    if not modules.is_dir():
        raise ValueError(f"modules not found for {kernel_version}")
    busybox = Path("/usr/lib/initcpio/busybox")
    if not os.access(busybox, os.X_OK):
        raise ValueError("initramfs BusyBox not found (install mkinitcpio)")
    if not args.build_only:
        device, video_arg = video_options()

    root = Path(__file__).resolve().parent
    image = build_image(root, root / "target/qemu", renderer, kernel_version, busybox, timezone_file())
    print(f"QEMU initramfs: {image}", flush=True)
    if not args.build_only:
        memory = "1024" if renderer == "gles" else "512"
        result = subprocess.run([
            "qemu-system-x86_64", "-machine", "q35,accel=kvm:tcg", "-m", memory, "-rtc", "base=utc",
            "-kernel", kernel, "-initrd", image,
            "-append", f"rdinit=/drmgreet-init console=tty0 console=ttyS0 quiet{video_arg}",
            "-vga", "none", "-device", device, "-display", "gtk", "-nic", "none",
            "-serial", "stdio", "-monitor", "none", "-no-reboot",
        ])
        return result.returncode if result.returncode >= 0 else 128 - result.returncode
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        print(f"test-qemu: {error}", file=sys.stderr)
        sys.exit(1)
    except KeyboardInterrupt:
        sys.exit(130)
