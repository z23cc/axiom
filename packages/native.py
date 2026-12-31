"""Build an Axiom project with the bundled native adapters it imports."""

import argparse
import json
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import sys
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parent
PACKAGES = {p.parent.name: p.parent for p in ROOT.glob("*/native.json")}


def configure():
    compiler = os.getenv("AXIOM", str(ROOT.parent / "target/debug/axiom"))
    executable = shutil.which(compiler)
    if not executable:
        sys.exit("Run cargo build --locked or set AXIOM to the compiler executable.")
    os.environ["AXIOM"] = str(Path(executable).resolve())
    if sys.platform == "darwin" and shutil.which("brew"):
        prefix = Path(subprocess.check_output(["brew", "--prefix"], text=True).strip())
        # Use Homebrew's current OpenSSL ABI unless the caller selected another.
        paths = [prefix / "opt" / lib / "lib/pkgconfig"
                 for lib in ("icu4c", "curl", "libpq", "openssl", "hiredis")]
        search = list(filter(None, os.getenv("PKG_CONFIG_PATH", "").split(os.pathsep)))
        search.extend(str(p) for p in paths if p.is_dir())
        os.environ["PKG_CONFIG_PATH"] = os.pathsep.join(dict.fromkeys(search))


def extend_path(key, items):
    if os.getenv(key):
        items.append(os.environ[key])
    if items:
        os.environ[key] = os.pathsep.join(items)


def flags(option, modules):
    if not modules:
        return []
    return shlex.split(subprocess.check_output(["pkg-config", option, *modules], text=True))


def build(project, output):
    manifest = tomllib.loads((project / "axiom.toml").read_text(encoding="utf-8"))
    objects, libs, search = [], [], []
    with tempfile.TemporaryDirectory() as tmp:
        for name, spec in manifest.get("dependencies", {}).items():
            # Never execute build recipes supplied by an arbitrary dependency.
            if name not in PACKAGES:
                continue
            package = PACKAGES[name]
            if not isinstance(spec, dict) or (project / spec.get("path", "")).resolve() != package:
                sys.exit(f"{name} must point to {package}")
            recipe = json.loads((package / "native.json").read_text())
            modules = recipe.get("pkg_config", [])
            cflags = recipe.get("cflags", []) + flags("--cflags", modules)
            for source in recipe.get("sources", []):
                obj = Path(tmp) / f"{name}-{len(objects)}.o"
                subprocess.run([os.getenv("CC", "cc"), "-O2", *cflags, "-c",
                                package / source, "-o", obj], check=True)
                objects.append(obj)
            if crate := recipe.get("cargo_staticlib"):
                target = ROOT.parent / "target" / "adapters" / name
                subprocess.run(["cargo", "build", "--locked", "--release", "--lib",
                                "--target-dir", target], cwd=package, check=True)
                objects.append(target / "release" / f"lib{crate}.a")
            search.extend(arg[2:] for arg in flags("--libs-only-L", modules))
            libs.extend(arg[2:] for arg in flags("--libs-only-l", modules))
            libs.extend(recipe.get("libraries", []))
        if not objects:
            sys.exit("No bundled native packages found in [dependencies].")
        extend_path("LIBRARY_PATH", search)
        cmd = [os.environ["AXIOM"], "build", project, "-o", output]
        for obj in objects:
            cmd.extend(["--link-object", obj])
        for lib in libs:
            cmd.extend(["--link-lib", lib])
        subprocess.run(cmd, check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(required=True, dest="action")
    compile_app = commands.add_parser("build")
    compile_app.add_argument("project", type=Path)
    compile_app.add_argument("-o", required=True, type=Path)
    verify = commands.add_parser("verify")
    verify.add_argument("packages", nargs="*", metavar="PACKAGE")
    args = parser.parse_args()
    configure()
    if args.action == "build":
        build(args.project.resolve(), args.o.resolve())
        return
    names = args.packages or sorted(PACKAGES)
    if not names or set(names) - PACKAGES.keys():
        parser.error("Available packages: " + ", ".join(sorted(PACKAGES)))
    failed = []
    for name in names:
        print(f"=== {name} ===", flush=True)
        if subprocess.run(["bash", "verify.sh"], cwd=PACKAGES[name]).returncode:
            failed.append(name)
    if not args.packages and not failed:
        subprocess.run(["bash", "verify.sh"], cwd=ROOT / "example", check=True)
    if failed:
        sys.exit("Failed: " + ", ".join(failed))
    print(f"Verified {len(names)} native packages")


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as error:
        sys.exit(error.returncode)
    except OSError as error:
        sys.exit(str(error))
