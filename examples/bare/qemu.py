"""Build the boot examples and check observable guest output under QEMU TCG."""

import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import time


HERE = Path(__file__).resolve().parent


def build(compiler, name, arch, source=HERE):
    subprocess.run([
        compiler, "build", source / (name + ".ax"), "--target", arch + "-unknown-none",
        "--linker-script", HERE / (name + ".ld"), "-o", name + ".elf",
    ], check=True)


def observe(vm, arch, expected):
    deadline = time.monotonic() + 10
    with socket.socket(socket.AF_UNIX) as sock:
        sock.settimeout(3)
        while time.monotonic() < deadline:
            if vm.poll() is not None:
                raise RuntimeError(f"{arch} exited before boot")
            try:
                sock.connect("monitor")
                break
            except (FileNotFoundError, ConnectionRefusedError):
                time.sleep(0.05)
        else:
            raise TimeoutError(f"{arch} monitor unavailable")
        with sock.makefile("r") as reader:
            def request(command, **args):
                packet = {"execute": command, "arguments": args}
                sock.sendall(json.dumps(packet).encode() + b"\n")
                while True:
                    reply = json.loads(reader.readline())
                    if "error" in reply:
                        raise RuntimeError(reply["error"])
                    if "return" in reply:
                        return reply["return"]

            request("qmp_capabilities")
            while time.monotonic() < deadline:
                if arch == "x86_64":
                    result = request("human-monitor-command", **{"command-line": "xp /4bx 0xb8000"})
                    if result.strip().endswith("0x4f 0x07 0x4b 0x07"):
                        break
                elif Path("uart").read_bytes() == expected:
                    break
                time.sleep(0.05)
            else:
                raise TimeoutError(f"{arch} did not produce {expected!r}")
            request("quit")
            vm.wait(timeout=3)


def boot(compiler, arch, expected, source):
    build(compiler, arch, arch, source)
    args = {
        "aarch64": ["-machine", "virt", "-cpu", "cortex-a53", "-kernel", "aarch64.elf"],
        "riscv64": ["-machine", "virt", "-bios", "riscv64.elf"],
        "x86_64": ["-drive", "format=raw,file=bios.img,if=ide,snapshot=on",
                   "-device", "loader,file=x86_64.elf"],
    }[arch]
    if arch == "x86_64":
        build(compiler, "bios", arch)
        subprocess.run(["llvm-objcopy", "-O", "binary", "bios.elf", "bios.img"], check=True)
        sector = Path("bios.img").read_bytes()
        if len(sector) != 512 or sector[-2:] != b"\x55\xaa":
            raise ValueError("invalid boot sector")
    with subprocess.Popen([
        "qemu-system-" + arch, "-accel", "tcg", "-display", "none", "-nic", "none",
        "-no-reboot", "-serial", "file:uart", "-qmp", "unix:monitor,server=on,wait=off", *args,
    ]) as vm:
        try:
            observe(vm, arch, expected)
            print(f"{source.name}/{arch} guest output {expected.decode()}")
        finally:
            vm.terminate()
            try:
                vm.wait(timeout=3)
            except subprocess.TimeoutExpired:
                vm.kill()


if __name__ == "__main__":
    binary = Path(sys.argv[1] if len(sys.argv) > 1 else "target/debug/axiom").resolve()
    root = Path.cwd()
    for target, output in [("aarch64", b"A"), ("riscv64", b"R"), ("x86_64", b"OK")]:
        for suite in (HERE, HERE / "interrupts"):
            with tempfile.TemporaryDirectory() as directory:
                os.chdir(directory)
                try:
                    boot(binary, target, output, suite)
                finally:
                    os.chdir(root)
