#!/bin/sh
# Run from the repository root. Set AXIOM to compare with the Rust CLI too.
# `Io.read_file` and `Io.arg` give None for what is not there and Some("") for an empty one.
set -eu
if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/io-text.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-io-text.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

cat > "$out/show.ax" <<'AX'
module show
fn text(x: Option<str>) -> u64 uses { Console } {
    let size = match x { Some(found) => found.len(), None => 99 };
    Console.print(x.is_some(), x.is_none(), x.unwrap_or("-"), size);
    size
}
fn first() -> Option<str> uses { Io } { Io.arg(1) }
fn main() -> u64 uses { Io, Console } {
    text(first());
    text(Io.arg(Io.argc()));
    text(Io.arg(U64.MAX));
    text(Io.read_file(""));
    text(Io.read_file(Io.arg(2).unwrap_or("")));
    0
}
AX
"$compiler" --llvm "$out/show.ax" "$out/show.ll" > "$out/log" 2>&1 || { cat "$out/log" >&2; exit 1; }
set -- "$out/show.ll" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$out/show"
case $(uname -s) in
    Darwin) set -- "$@" -Wl,-dead_strip ;;
    Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
esac
clang -O1 -Wno-override-module "$@"
programs="$out/show"
if [ -n "${AXIOM:-}" ]; then
    "$AXIOM" build "$out/show.ax" -o "$out/rust" > "$out/log" 2>&1 || { cat "$out/log" >&2; exit 1; }
    programs="$programs $out/rust"
fi

none='false true - 99'
# shows FIRST LAST [ARGUMENT...] : the lines for the first argument and for the file in the second one
shows() {
    printf '%s\n' "$1" "$none" "$none" "$none" "$2" > "$out/expected"
    shift 2
    for program in $programs; do
        "$program" "$@" > "$out/log" 2>&1 || { cat "$out/log" >&2; exit 1; }
        sed -n 1,5p "$out/log" | diff "$out/expected" - >&2 || { echo "$program: $*" >&2; exit 1; }
    done
}
printf abc > "$out/abc"
: > "$out/empty"
mkdir "$out/folder"
shows "$none" "$none"
shows 'true false  0' "$none" ''
shows 'true false x 1' "$none" x ''
shows 'true false x 1' 'true false abc 3' x "$out/abc"
shows 'true false x 1' 'true false  0' x "$out/empty"
shows 'true false x 1' "$none" x "$out/missing"
shows 'true false x 1' "$none" x "$out/folder"
# The user `root` can read each file.
if [ "$(id -u)" -ne 0 ]; then
    printf abc > "$out/closed"
    chmod 000 "$out/closed"
    shows 'true false x 1' "$none" x "$out/closed"
fi

# The type is no `str`, a proof knows nothing of the value, and only LLVM has the calls.
refused() {
    printf 'module sample\n%s\n' "$4" > "$out/bad.ax"
    status=0
    rm -f "$out/bad.out"
    "$compiler" "$1" "$out/bad.ax" "$out/bad.out" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$2" ] || [ -e "$out/bad.out" ] || ! grep -Fq "$3" "$out/log"; then
        echo "expected exit $2 and '$3' with $1, got exit $status: $4" >&2
        cat "$out/log" >&2
        exit 1
    fi
}
refused --llvm 3 'expected str, found Option<str>' 'fn main() -> u64 uses { Io } { let x: str = Io.arg(1); x.len() }'
refused --llvm 3 'expected str, found Option<str>' 'fn f(x: str) -> u64 { x.len() } fn main() -> u64 uses { Io } { f(Io.read_file("a")) }'
refused --llvm 5 'UNPROVEN `f`' 'fn f() -> u64 uses { Io } ensures |r| { r == 1 } { if Io.arg(1).is_some() { 1 } else { 1 } } fn main() -> u64 uses { Io } { f() }'
for backend in --arm64 --x86_64 --wasm; do
    refused $backend 6 'is not in the subset of this backend' 'fn main() -> u64 uses { Io } { if Io.arg(1).is_some() { 1 } else { 0 } }'
done

# What the compiler itself reads. A module without code has the name `main`.
# loads EXIT MESSAGE FILE
loads() {
    status=0
    "$compiler" --verify-only "$out/$3" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$1" ] || ! grep -Fq "$2" "$out/log"; then
        echo "$3: expected exit $1 and '$2', got exit $status" >&2
        cat "$out/log" >&2
        exit 1
    fi
    if [ -n "${AXIOM:-}" ]; then
        status=0
        "$AXIOM" check "$out/$3" > "$out/log" 2>&1 || status=$?
        if { [ "$1" -eq 0 ] && [ "$status" -ne 0 ]; } || { [ "$1" -ne 0 ] && [ "$status" -eq 0 ]; }; then
            echo "$3: Rust exits with $status" >&2
            cat "$out/log" >&2
            exit 1
        fi
    fi
}
: > "$out/blank.ax"
printf '// Nothing yet\n\n' > "$out/comment.ax"
mkdir "$out/folder.ax" "$out/package" "$out/package/src"
for name in blank comment folder missing; do
    printf 'module app\nimport %s;\nfn main() -> u64 { 1 }\n' "$name" > "$out/app_$name.ax"
done
printf 'module main\nimport blank;\nfn main() -> u64 { 1 }\n' > "$out/twice.ax"
printf 'module app\nimport part;\nfn main() -> u64 { 1 }\n' > "$out/package/app.ax"
printf 'module part\n' > "$out/package/src/part.ax"
loads 0 'modules: 1 ' blank.ax
loads 0 'modules: 1 ' comment.ax
loads 1 'cannot read input' folder.ax
loads 1 'cannot read input' missing.ax
loads 0 'modules: 2 ' app_blank.ax
loads 0 'modules: 2 ' app_comment.ax
loads 1 'app:2:8: cannot find this module' app_folder.ax
loads 1 'app:2:8: cannot find this module' app_missing.ax
loads 1 'this module has two files' twice.ax
# Only a package has the folder `src`, and its manifest can be empty.
loads 1 'app:2:8: cannot find this module' package/app.ax
: > "$out/package/axiom.toml"
loads 0 'modules: 2 ' package/app.ax

# The first place with a file has the module, and a folder is none. If that file cannot be read,
# no other one takes its place. The manifest counts even if the module is beside its importer.
# place NAME FILE... : a program in the folder NAME that imports `part`, with these files
place() {
    folder=$1
    shift
    mkdir -p "$out/$folder"
    cp "$out/package/app.ax" "$out/$folder/app.ax"
    for file in "$@"; do
        mkdir -p "$(dirname "$out/$folder/$file")"
        case $file in
            */axiom.toml|axiom.toml) printf '[dependencies]\npart = { path = "lib" }\n' > "$out/$folder/$file" ;;
            *) printf 'module part\n' > "$out/$folder/$file" ;;
        esac
    done
}
place skip part/mod.ax
mkdir "$out/skip/part.ax"
loads 0 'modules: 2 ' skip/app.ax
place linked real.ax part/mod.ax
ln -s real.ax "$out/linked/part.ax"
loads 0 'modules: 2 ' linked/app.ax
if [ "$(id -u)" -ne 0 ]; then
    # closed NAME FILE...: the last file cannot be read
    closed() {
        place "$@"
        folder=$1
        for file in "$@"; do :; done
        chmod 000 "$out/$folder/$file"
        loads 1 "cannot read the file \`$out/$folder/$file\`" "$folder/app.ax"
    }
    closed near part/mod.ax part.ax
    closed folder_near axiom.toml src/part.ax part/mod.ax
    closed source axiom.toml src/part/mod.ax lib/part.ax src/part.ax
    closed source_folder axiom.toml lib/part.ax src/part/mod.ax
    closed inner axiom.toml lib/part.ax lib/src/part.ax
    closed inner_folder axiom.toml lib/part.ax lib/src/part/mod.ax
    closed direct axiom.toml lib/part/mod.ax lib/part.ax
    closed manifest src/part.ax axiom.toml
    closed manifest_near part.ax axiom.toml
    chmod 000 "$out/linked/real.ax"
    loads 1 "cannot read the file \`$out/linked/part.ax\`" linked/app.ax
fi

echo 'PASS files and arguments that are missing or empty, in programs and in the compiler'
