#!/usr/bin/env python3
"""Build and boot the DRM greeter demo with a disposable Linux initramfs."""

import argparse
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile


GUEST_INIT = r'''#!/bin/sh
export PATH=/usr/bin
export LANG=C.UTF-8
export TERM=linux
export XKB_CONFIG_ROOT=/usr/share/X11/xkb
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
@RENDERER_ENV@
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
/usr/lib/systemd/systemd-udevd --daemon || fail 'cannot start udev'
udevadm trigger --action=add --subsystem-match=input || fail 'cannot enumerate input devices'
udevadm settle --timeout=5 || fail 'cannot initialize input devices'
[ -c /dev/tty1 ] || fail 'guest has no Linux VT'
[ -e /dev/dri/card0 ] || fail 'virtio-gpu did not create a DRM card'

fc-match --format 'QEMU drmgreet: Fontconfig matched %{family} (%{file})\n' -- "$font_pattern"

@SEATD_SETUP@

while :; do
    printf 'QEMU drmgreet: starting DRM preview on tty1\n'
    status=0
    setsid --ctty --wait @PREVIEW_LAUNCH@ --preview --auth-delay-ms @PREVIEW_AUTH_DELAY_MS@ </dev/tty1 >/dev/tty1 || status=$?
    printf 'QEMU drmgreet: preview exited with status %s\n' "$status"
    printf '\nEnter: run the preview again. Close the QEMU window to quit.\n' >/dev/tty1
    setsid --ctty --wait /bin/sh -c 'read -r unused' </dev/tty1 >/dev/tty1 2>&1
done
'''

MODULES = ("virtio_pci", "virtio_gpu", "i8042", "atkbd")


def video_options():
    resolution = os.environ.get("GREETER_QEMU_RESOLUTION") or "default"
    if resolution == "default":
        return "virtio-vga", ""
    match = re.fullmatch(r"([1-9][0-9]{0,3})x([1-9][0-9]{0,3})", resolution)
    if not match:
        raise ValueError("GREETER_QEMU_RESOLUTION must be default or WIDTHxHEIGHT")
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


def prepare_config(work, binary, config, shader):
    pattern = "monospace"
    if config is not None:
        guest_config = work / "config.kdl"
        shutil.copyfile(config, guest_config)
        pattern = subprocess.check_output(
            [binary, "--print-config-font", guest_config]
        ).decode("utf-8")
        if shader is None:
            source = config.with_name("main.frag")
            if source.is_file() and os.access(source, os.R_OK):
                shader = source

    return pattern, shader


def prepare_fonts(work, pattern):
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


def copy_into(guest, source, destination=None):
    target = guest / str(destination or source).lstrip("/")
    target.parent.mkdir(parents=True, exist_ok=True)
    if not target.exists():
        shutil.copy2(source, target)


def add_binary(guest, source, destination=None):
    copy_into(guest, source, destination)
    result = subprocess.run(
        ["ldd", source], text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
        env={**os.environ, "LC_ALL": "C"},
    )
    if result.returncode and not any(
        message in result.stdout for message in ("not a dynamic executable", "statically linked")
    ):
        raise ValueError(f"cannot find dependencies of {source}: {result.stdout.strip()}")
    for line in result.stdout.splitlines():
        name, arrow, location = line.strip().partition(" => ")
        dependency = (location if arrow else name).split(" (", 1)[0]
        if dependency == "not found":
            raise ValueError(f"missing library {name} required by {source}")
        if dependency.startswith("/"):
            source = Path(dependency)
            copy_into(guest, source)
            if arrow and name.startswith("/"):
                # The ELF interpreter may be listed as an absolute alias.
                copy_into(guest, source, name)


def add_modules(guest, version):
    module_dir = Path("/lib/modules") / version
    for name in ("modules.builtin", "modules.builtin.modinfo", "modules.order"):
        path = module_dir / name
        if path.is_file():
            copy_into(guest, path)
    for driver in MODULES:
        output = subprocess.check_output(
            ["modprobe", "--set-version", version, "--show-depends", driver], text=True,
        )
        for line in output.splitlines():
            if line.startswith("insmod "):
                source = Path(line.split()[1])
                path = source.resolve().relative_to(module_dir.resolve())
                copy_into(guest, source, module_dir / path)
    subprocess.run(["depmod", "-b", guest, version], check=True)


def add_mesa(guest):
    vendor = Path("/usr/share/glvnd/egl_vendor.d/50_mesa.json")
    library_cache = subprocess.check_output(["ldconfig", "-p"], text=True)
    drivers = [
        Path(line.rsplit(" => ", 1)[1]) for line in library_cache.splitlines()
        if line.strip().startswith("libEGL_mesa.so.0 ") and "x86-64" in line and " => " in line
    ]
    if not vendor.is_file() or not drivers:
        raise ValueError("Mesa EGL and its GLVND vendor configuration are required for GLES")
    egl = drivers[0]
    driver_dir = egl.resolve().parent
    software = driver_dir / "dri/kms_swrast_dri.so"
    if not software.is_file():
        raise ValueError(f"missing Mesa software KMS driver: {software}")
    copy_into(guest, vendor)
    for path in (egl, software, software.with_name("swrast_dri.so"), driver_dir / "gbm/dri_gbm.so"):
        if path.is_file():
            add_binary(guest, path)
    # Some Mesa builds load libgallium dynamically from the DRI shim.
    for path in driver_dir.glob("libgallium-*.so"):
        add_binary(guest, path)


def add_input_support(guest):
    daemon = next((path for path in (Path("/usr/lib/systemd/systemd-udevd"),
                                     Path("/lib/systemd/systemd-udevd")) if path.is_file()), None)
    if daemon is None:
        raise ValueError("systemd-udevd is required to classify guest input devices")
    add_binary(guest, daemon, "/usr/lib/systemd/systemd-udevd")
    add_binary(guest, Path(shutil.which("udevadm")), "/usr/bin/udevadm")
    # The guest only needs input classification. No host permissions or seat rules are needed.
    rules = guest / "etc/udev/rules.d/60-drmgreet-input.rules"
    rules.parent.mkdir(parents=True, exist_ok=True)
    rules.write_text('SUBSYSTEM=="input", ACTION=="add", IMPORT{builtin}="input_id"\n')
    configured_root = os.environ.get("XKB_CONFIG_ROOT")
    roots = [Path(configured_root)] if configured_root else [
        Path("/usr/share/xkeyboard-config-2"), Path("/usr/share/X11/xkb"),
    ]
    root = next((path for path in roots if (path / "rules/evdev").is_file()), None)
    if root is None:
        raise ValueError("XKB layout data is required (install xkeyboard-config or xkb-data)")
    shutil.copytree(root, guest / "usr/share/X11/xkb")
    quirks = Path("/usr/share/libinput")
    if quirks.is_dir():
        shutil.copytree(quirks, guest / "usr/share/libinput")
    locale = Path("/usr/share/X11/locale")
    for name in ("compose.dir", "locale.alias", "en_US.UTF-8/Compose"):
        if (locale / name).is_file():
            copy_into(guest, locale / name)


def populate_guest(work, guest, binary, version, busybox, localtime, config, shader, background, renderer, seatd):
    pattern, shader = prepare_config(work, binary, config, shader)
    prepare_fonts(work, pattern)
    for relative in ("proc", "sys", "dev", "run", "var/cache/fontconfig", os.getcwd().lstrip("/")):
        (guest / relative).mkdir(parents=True, exist_ok=True)
    for name in ("mount", "setsid", "fc-match", "date", "kmod"):
        add_binary(guest, Path(shutil.which(name)), f"/usr/bin/{name}")
    add_binary(guest, busybox, "/usr/bin/busybox")
    add_binary(guest, binary, "/usr/bin/drmgreet")
    for name in ("sh", "poweroff", "sleep"):
        (guest / "usr/bin" / name).symlink_to("busybox")
    (guest / "usr/bin/modprobe").symlink_to("kmod")
    (guest / "bin").symlink_to("usr/bin")
    add_modules(guest, version)
    add_input_support(guest)
    if renderer == "gles":
        add_mesa(guest)
    copy_into(guest, localtime, "/etc/localtime")
    for name in ("font-env", "font-pattern"):
        copy_into(guest, work / name, f"/etc/drmgreet-{name}")
    if (work / "config.kdl").exists():
        copy_into(guest, work / "config.kdl", "/etc/drmgreet/config.kdl")
    if renderer == "gles" and shader is not None:
        copy_into(guest, shader, "/etc/drmgreet/main.frag")
    if renderer == "gles" and background is not None:
        copy_into(guest, background, f"/etc/drmgreet/image{background.suffix or '.bin'}")
    for file in (work / "font-files").read_text().splitlines():
        path = Path(file)
        if not path.is_absolute():
            raise ValueError(f"Fontconfig returned a relative path: {file}")
        copy_into(guest, path)
    delay = os.environ.get("GREETER_QEMU_AUTH_DELAY_MS") or "1000"
    if not re.fullmatch(r"[0-9]{1,10}", delay) or int(delay) > 2**32 - 1:
        raise ValueError("GREETER_QEMU_AUTH_DELAY_MS must be an unsigned 32-bit integer")
    renderer_env = "export LIBGL_ALWAYS_SOFTWARE=1" if renderer == "gles" else ""
    seatd_setup = ""
    preview_launch = "/usr/bin/drmgreet"
    if seatd:
        for name in ("seatd", "setpriv"):
            add_binary(guest, Path(shutil.which(name)), f"/usr/bin/{name}")
        (guest / "etc/group").write_text("seat:x:1000:\n")
        (guest / "etc/passwd").write_text("greeter:x:1000:1000::/:/bin/sh\n")
        seatd_setup = r"""
export SEATD_SOCK=/run/seatd.sock
seatd -g seat &
attempts=0
until [ -S "$SEATD_SOCK" ]; do
    attempts=$((attempts + 1))
    [ "$attempts" -lt 50 ] || fail 'seatd socket is unavailable'
    sleep 0.1
done
# Allocate VT2 for testing Ctrl+Alt+F2 and returning to the greeter.
printf 'QEMU seatd: VT2\n' >/dev/tty2
"""
        preview_launch = "setpriv --reuid 1000 --regid 1000 --clear-groups /usr/bin/drmgreet --seatd"
    init = (GUEST_INIT.replace("@RENDERER_ENV@", renderer_env)
            .replace("@SEATD_SETUP@", seatd_setup)
            .replace("@PREVIEW_LAUNCH@", preview_launch))
    (guest / "drmgreet-init").write_text(init.replace("@PREVIEW_AUTH_DELAY_MS@", str(int(delay))))
    (guest / "drmgreet-init").chmod(0o755)


def build_image(root, output, kernel_version, busybox, localtime, config, shader, background, renderer, seatd):
    cargo_target = root / "target/cpu" if renderer == "cpu" else output / "cargo"
    features = ["--no-default-features"] if renderer == "cpu" else ["--features", "gles"]
    subprocess.run(
        ["cargo", "build", "--locked", "--release", *features, "--manifest-path",
         root / "Cargo.toml", "--target-dir", cargo_target],
        check=True,
    )

    output.mkdir(parents=True, exist_ok=True)
    image = output / "drmgreet-initramfs.img"
    with tempfile.TemporaryDirectory(prefix="build.", dir=output) as directory:
        work = Path(directory)
        guest = work / "root"
        populate_guest(work, guest, cargo_target / "release/drmgreet",
                       kernel_version, busybox, localtime, config, shader, background, renderer, seatd)
        names = b"".join(os.fsencode(path.relative_to(guest)) + b"\0"
                         for path in sorted(guest.rglob("*")))
        archive = work / "initramfs.cpio"
        with archive.open("wb") as stream:
            subprocess.run(
                ["cpio", "--quiet", "--null", "-o", "-H", "newc", "--owner=0:0"],
                cwd=guest, input=names, stdout=stream, check=True,
            )
        compressed = work / "initramfs.img"
        subprocess.run(["zstd", "-q", archive, "-o", compressed], check=True)
        compressed.replace(image)
    return image


def main():
    parser = argparse.ArgumentParser(
        description=__doc__,
        formatter_class=argparse.RawDescriptionHelpFormatter,
        epilog="""Environment:
  GREETER_QEMU_KERNEL      Kernel image (default: matching installed kernel).
  GREETER_QEMU_KVER        Installed module version (default: uname -r).
  GREETER_QEMU_RESOLUTION  default (windowed) or WIDTHxHEIGHT.
  GREETER_QEMU_RENDERER    gles (default) or cpu.
  GREETER_QEMU_TIMEZONE    IANA time zone (default: host /etc/localtime).
  GREETER_QEMU_CONFIG      KDL file to install as /etc/drmgreet/config.kdl in the guest.
  GREETER_QEMU_AUTH_DELAY_MS  Simulated password verification delay (default: 1000).""",
    )
    parser.add_argument("--build-only", action="store_true", help="generate the initramfs without launching QEMU")
    parser.add_argument("--config", type=Path, help="KDL file to install as /etc/drmgreet/config.kdl")
    parser.add_argument("--shader", type=Path, help="fragment shader to install as /etc/drmgreet/main.frag for GLES")
    parser.add_argument("--image", type=Path, help="background image to install as /etc/drmgreet/image.*")
    parser.add_argument("--seatd", action="store_true", help="run the guest greeter through seatd as an unprivileged user")
    args = parser.parse_args()
    renderer = os.environ.get("GREETER_QEMU_RENDERER") or "gles"
    if renderer not in ("gles", "cpu"):
        parser.error("GREETER_QEMU_RENDERER must be gles or cpu")
    config = args.config
    if config is None and (value := os.environ.get("GREETER_QEMU_CONFIG")):
        config = Path(value)
    for option, path in (("config", config), ("shader", args.shader), ("image", args.image)):
        if path is not None and (not path.is_file() or not os.access(path, os.R_OK)):
            parser.error(f"{option} file not readable: {path}")

    host = os.uname()
    if host.machine != "x86_64":
        raise ValueError("this script requires an x86_64 host")
    tools = ["cargo", "cpio", "depmod", "modprobe", "ldd", "setsid", "mount", "kmod",
             "fc-conflist", "fc-match", "fc-list", "date", "zstd", "udevadm"]
    if renderer == "gles":
        tools.append("ldconfig")
    if args.seatd:
        tools.extend(("seatd", "setpriv"))
    if not args.build_only:
        tools.append("qemu-system-x86_64")
    for tool in tools:
        if not shutil.which(tool):
            raise ValueError(f"missing command: {tool} (see README.md)")

    kernel_version = os.environ.get("GREETER_QEMU_KVER") or host.release
    modules = Path("/lib/modules") / kernel_version
    if not modules.is_dir():
        raise ValueError(f"modules not found for {kernel_version}")
    candidates = (modules / "vmlinuz", Path("/boot") / f"vmlinuz-{kernel_version}")
    override = os.environ.get("GREETER_QEMU_KERNEL")
    kernel = Path(override) if override else next(
        (path for path in candidates if os.access(path, os.R_OK)), candidates[-1]
    )
    if not os.access(kernel, os.R_OK):
        raise ValueError(f"kernel image not readable: {kernel} (set GREETER_QEMU_KERNEL to a readable image)")
    busybox = next(
        (Path(path) for path in (shutil.which("busybox"), "/usr/lib/initcpio/busybox")
         if path and os.access(path, os.X_OK)), None
    )
    if busybox is None:
        raise ValueError("BusyBox not found (install busybox-static or busybox)")
    if not args.build_only:
        device, video_arg = video_options()

    root = Path(__file__).resolve().parent
    image = build_image(root, root / "target/qemu", kernel_version,
                        busybox, timezone_file(), config, args.shader, args.image, renderer, args.seatd)
    print(f"QEMU initramfs: {image}", flush=True)
    if not args.build_only:
        memory = "512" if renderer == "cpu" else "1024"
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
