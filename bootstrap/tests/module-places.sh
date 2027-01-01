#!/bin/sh
# Run from the repository root. Set AXIOM to compare with the Rust CLI too.
# Which file an import takes. Each module gives another number, so the output names the file.
set -eu
if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/module-places.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-module-places.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM
for unit in axiom_core ax_bytes_hw; do
    clang -O0 -ffunction-sections -fdata-sections -c "runtime/$unit.c" -o "$out/$unit.o"
done

link() {
    set -- "$1" "$out/axiom_core.o" "$out/ax_bytes_hw.o" -o "$2"
    case $(uname -s) in
        Darwin) set -- "$@" -Wl,-dead_strip ;;
        Linux)  set -- "$@" -Wl,--gc-sections -pthread -lm ;;
    esac
    clang -O0 -Wno-override-module "$@"
}

fail() {
    echo "$*" >&2
    cat "$out/log" >&2
    exit 1
}

# files DIR SPEC... : writes files below DIR
#   PATH=N             a module with the name of its file (of its folder for mod.ax), whose at() is N
#   PATH=N:NAME        the same with another name
#   PATH=N,IMPORT      at() adds the one of the module IMPORT
#   PATH>TARGET        a link
#   DIR/               a folder
#   DIR/toml           an empty manifest
#   DIR/toml NAME PATH a manifest with one dependency
files() {
    base=$1
    shift
    for spec in "$@"; do
        set -- $spec
        path=$1
        target=
        value=
        case $path in
            *'>'*) target=${path#*>} path=${path%%>*} ;;
            *=*) value=${path#*=} path=${path%%=*} ;;
        esac
        case $path in
            */) mkdir -p "$base/$path"; continue ;;
        esac
        mkdir -p "$(dirname "$base/$path")"
        if [ -n "$target" ]; then
            ln -s "$target" "$base/$path"
        elif [ "${path##*/}" = toml ]; then
            path=${path%toml}axiom.toml
            : > "$base/$path"
            if [ "$#" -eq 3 ]; then
                printf '[dependencies]\n%s = { path = "%s" }\n' "$2" "$3" > "$base/$path"
            fi
        else
            name=${path##*/}
            if [ "$name" = mod.ax ]; then name=$(basename "$(dirname "$path")"); fi
            name=${name%.ax}
            more=
            case $value in
                *:*) name=${value#*:} value=${value%%:*} ;;
                *,*) more=${value#*,} value=${value%%,*} ;;
            esac
            if [ -n "$more" ]; then
                printf 'module %s\nimport %s;\npub fn at() -> u64 { %s + %s::at() }\n' "$name" "$more" "$value" "${more##*:}"
            else
                printf 'module %s\npub fn at() -> u64 { %s }\n' "$name" "$value"
            fi > "$base/$path"
        fi
    done
}

# runs WANTED WHAT FILE: both compilers give this number, or refuse the program if it is `no`
runs() {
    rm -f "$out/program.ll"
    status=0
    "$compiler" --llvm "$3" "$out/program.ll" > "$out/log" 2>&1 || status=$?
    got=no
    if [ "$status" -eq 0 ]; then
        link "$out/program.ll" "$out/program"
        "$out/program" > "$out/log" 2>&1 || fail "$2: the program does not run"
        got=$(sed -n 's/^at //p' "$out/log")
    fi
    [ "$got" = "$1" ] || fail "$2: expected $1, got $got"
    if [ -n "${AXIOM:-}" ]; then
        status=0
        "$AXIOM" run "$3" > "$out/log" 2>&1 || status=$?
        got=no
        if [ "$status" -eq 0 ]; then got=$(sed -n 's/^at //p' "$out/log"); fi
        [ "$got" = "${4:-$1}" ] || fail "$2: expected ${4:-$1} from Rust, got $got"
    fi
}

# entry FILE IMPORT EXPRESSION
entry() {
    mkdir -p "$(dirname "$1")"
    printf 'module app\nimport %s;\npub fn at() -> u64 { 0 }\nfn main() -> u64 uses { Console } { Console.print("at", %s); 0 }\n' "$2" "$3" > "$1"
}

count=0
# takes WANTED IMPORT ENTRY SPEC... : the program at ENTRY calls at() of its import
takes() {
    count=$((count + 1))
    here=$out/$count
    wanted=$1
    import=$2
    start=$3
    shift 3
    files "$here" "$@"
    entry "$here/$start" "$import" "${import##*:}::at()"
    runs "$wanted" "$import from $start with $*" "$here/$start"
}

# Beside the importer
takes 1 part app.ax part.ax=1 part/mod.ax=2 toml src/part.ax=3
takes 2 part app.ax part/mod.ax=2 toml src/part.ax=3
takes 1 part::inner app.ax part/inner.ax=1 part/inner/mod.ax=2
takes no part app.ax src/part.ax=1
# The nearest manifest, in the directory of the importer or at most three up. Its directory has
# the folder `src`, then modules, then dependencies.
takes 1 part app.ax toml src/part.ax=1 src/part/mod.ax=2
takes 2 part app.ax toml src/part/mod.ax=2
takes 1 part a/app.ax toml src/part.ax=1 part.ax=2
takes 2 part src/app.ax toml part.ax=2 part/mod.ax=3
takes 3 part src/app.ax toml part/mod.ax=3
takes 1 part a/b/app.ax toml src/part.ax=1
takes 1 part a/b/c/app.ax toml src/part.ax=1
takes no part a/b/c/d/app.ax toml src/part.ax=1
takes 2 part a/b/app.ax toml src/part.ax=1 a/toml a/src/part.ax=2
takes no part a/b/app.ax toml src/part.ax=1 a/toml
takes 1 part::inner a/app.ax toml src/part/inner.ax=1 part/inner.ax=2
takes 1 part src/app.ax 'toml part lib' part.ax=1 lib/part.ax=2
# A folder is no manifest
takes 1 part a/app.ax toml src/part.ax=1 a/axiom.toml/
# A dependency in a folder
takes 1 part app.ax 'toml part lib' lib/src/part.ax=1 lib/part.ax=2 lib/src/lib.ax=3 lib/lib.ax=4
takes 1 part app.ax 'toml part lib' lib/src/part/mod.ax=1 lib/part.ax=2
takes 2 part app.ax 'toml part lib' lib/part.ax=2 lib/src/lib.ax=3
takes 2 part app.ax 'toml part lib' lib/part/mod.ax=2 lib/src/lib.ax=3
takes 3 part app.ax 'toml part lib' lib/src/lib.ax=3 lib/lib.ax=4
takes 4 part app.ax 'toml part lib' lib/lib.ax=4
takes 4 part app.ax 'toml part lib' lib/lib/mod.ax=4
takes 1 part::inner app.ax 'toml part lib' lib/src/inner.ax=1 lib/inner.ax=2
takes 2 part::inner app.ax 'toml part lib' lib/inner/mod.ax=2
takes 1 part::inner::deep app.ax 'toml part lib' lib/inner/deep.ax=1
takes no part::inner app.ax 'toml part lib' lib/lib.ax=1
takes no part app.ax 'toml part lib' lib/other.ax=1
takes no part app.ax 'toml part lib' src/other.ax=1
takes 1 part a/b/app.ax 'toml part lib' lib/part.ax=1 a/lib/part.ax=2
# A dependency that is a file. Other modules are beside it.
takes 1 part app.ax 'toml part lib/one.ax' lib/one.ax=1 lib/part.ax=2
takes 2 part::inner app.ax 'toml part lib/one.ax' lib/one.ax=1 lib/inner.ax=2
takes 3 part::inner app.ax 'toml part lib/one.ax' lib/one.ax=1 lib/inner.ax=2 lib/src/inner.ax=3
takes 5 part app.ax 'toml part five.ax' five.ax=5
# Spellings of its path
takes 1 part x/app.ax 'x/toml part ..' part.ax=1
takes 1 part x/app.ax 'x/toml part ../' part.ax=1
takes 1 part x/app.ax 'x/toml part ./../y//z/.' y/z/part.ax=1
takes 1 part x/app.ax 'x/toml part ../v1.2-b' v1.2-b/part.ax=1
# A dependency has its own manifest, and its modules find their imports with it.
takes 12 part app.ax 'toml part lib' lib/src/part.ax=10,leaf 'lib/toml leaf ../leaf' leaf/leaf.ax=2 src/leaf.ax=3
takes 13 part app.ax 'toml part lib' lib/src/part.ax=10,leaf src/leaf.ax=3
takes no part app.ax 'toml part lib' lib/src/part.ax=10,leaf lib/toml src/leaf.ax=3

# A name of the standard library is free for a dependency, but a file cannot declare it.
takes no std_json app.ax 'toml std_json lib' lib/std_json.ax=1
takes no std_json a/b/app.ax 'toml std_json lib' lib/std_json.ax=1
takes 1 std_json app.ax 'toml std_json lib' lib/std_json.ax=1:own
takes 1 std_json a/b/app.ax 'toml std_json lib' lib/std_json.ax=1:own
takes 1 std_math a/app.ax toml src/std_math.ax=1:own
takes no std_json app.ax 'toml std_json none'
# library SPEC... : the import is the module of the standard library
library() {
    count=$((count + 1))
    files "$out/$count" "$@"
    entry "$out/$count/a/app.ax" std_json 'std_json::__json_u64_to_str(7).len()'
    runs 1 "the library with $*" "$out/$count/a/app.ax"
}
library toml
library 'toml std_json lib' lib/other.ax=1
library 'toml other none'

# A link is the file that it names, and the imports of that file are beside it.
takes 11 part app.ax 'part.ax>real/part.ax' real/part.ax=10,leaf real/leaf.ax=1 leaf.ax=2
takes 11 part app.ax 'lib>real/deep' 'toml part lib' real/deep/part.ax=10,leaf real/leaf.ax=1 real/toml leaf.ax=2
takes 1 part app.ax 'part.ax>one.ax' one.ax=1 part/mod.ax=2
takes 2 part app.ax 'part.ax>nothing.ax' part/mod.ax=2
count=$((count + 1))
files "$out/$count" real/part.ax=1 part.ax=2 real/deep/ 'link>real/deep' real/toml
entry "$out/$count/real/app.ax" part 'part::at()'
ln -s real/app.ax "$out/$count/app.ax"
runs 1 'a link to the program' "$out/$count/app.ax"
entry "$out/$count/real/deep/app.ax" part 'part::at()'
runs 1 'a link to the folder of the program' "$out/$count/link/app.ax"

# One file is one module, however it is found: beside the importer, in a package, by a link, as a
# dependency and as the program itself.
# once IMPORTS SPEC... : `part` and the last import give 1 and N1, in src/app.ax
once() {
    count=$((count + 1))
    wanted=$1
    first=$2
    second=$3
    shift 3
    files "$out/$count" "$@"
    mkdir -p "$out/$count/src"
    printf 'module app\nimport %s;\nimport %s;\npub fn at() -> u64 { 5 }\nfn main() -> u64 uses { Console } { Console.print("at", %s::at() * 100 + %s::at()); 0 }\n' \
        "$first" "$second" "${first##*:}" "${second##*:}" > "$out/$count/src/app.ax"
    runs "$wanted" "$first and $second with $*" "$out/$count/src/app.ax"
    runs "$wanted" "$first and $second with $* by another path" "$out/$count/src/./../src/app.ax"
}
once 111 part side::user toml src/part.ax=1 side/user.ax=10,part
once 101 part same src/part.ax=1 'src/same.ax>part.ax'
once 101 part other 'toml other src/../src/part.ax' src/part.ax=1
once 115 part side::user toml src/part.ax=1 side/user.ax=10,app
once no part same src/part.ax=1 src/same.ax=2:part
once no part same toml src/part.ax=1 same.ax=1:part

# From other folders, with a relative path. Only the program tells where the modules are.
count=$((count + 1))
here=$out/$count
files "$here" toml src/part.ax=1 a/other/ a/b/ a/other/src/part.ax=2 a/other/toml a/part.ax=3
entry "$here/a/b/app.ax" part 'part::at()'
while read -r from path; do
    (cd "$here/$from" && runs 1 "$path from $from" "$path")
done <<'PATHS'
. a/b/app.ax
. ./a/b/app.ax
a b/app.ax
a/b app.ax
a/b ./app.ax
a/b ../../a/b/app.ax
a/other ../b/app.ax
PATHS

# The output depends on the sources alone, not on where they are.
count=$((count + 1))
program='a/toml a/src/part.ax=1,leaf leaf/leaf.ax=2'
for place in "$out/$count" "$out/$count/some/other/place"; do
    files "$place" $program
    printf '[dependencies]\nleaf = { path = "../leaf" }\n' > "$place/a/axiom.toml"
    entry "$place/a/b/app.ax" part 'part::at()'
    runs 3 "the program in $place" "$place/a/b/app.ax"
    mv "$out/program.ll" "$place/abs.ll"
    (cd "$place/a" && "$compiler" --llvm b/app.ax "$place/rel.ll" > "$out/log" 2>&1) || fail 'no output for a relative path'
    cmp "$place/abs.ll" "$place/rel.ll"
    cmp "$out/$count/abs.ll" "$place/abs.ll"
done

# What the small reader of manifests does not know is refused if it can name the dependency. It
# never falls back to the library. Rust knows these.
# manifest WANTED IMPORT TEXT
manifest() {
    count=$((count + 1))
    files "$out/$count" lib/lib.ax=1:own
    printf "$3" > "$out/$count/axiom.toml"
    entry "$out/$count/app.ax" "$2" "$2::at()"
    runs "$1" "$3" "$out/$count/app.ax" 1
}
manifest 1 std_json '# a\n[package]\nname = "x"\n\n[ dependencies ] # b\nstd_json = { path = "lib" }\n'
manifest no std_json '[dependencies]\n"y" = "z"\nstd_json = { path = "lib" }\n'
manifest 1 std_json '[package]\n"name" = "x"\n[dependencies.other]\npath = "no"\n[dependencies]\nstd_json = { path = "lib" } # b\n'
manifest no std_json '[dependencies.std_json]\npath = "lib"\n'
manifest no std_json '[ dependencies . std_json ]\npath = "lib"\n'
manifest no std_json '["dependencies"]\nstd_json = { path = "lib" }\n'
manifest no std_json '[dependencies."std_json"]\npath = "lib"\n'
manifest no std_json '[dependencies]\n"std_json" = { path = "lib" }\n'
manifest no std_json '[dependencies]\nstd_json = "lib"\n'
manifest no std_json '[dependencies]\nstd_json.path = "lib"\n'
manifest no std_json 'dependencies = { std_json = { path = "lib" } }\n'
manifest no std_json 'dependencies.std_json.path = "lib"\n'
manifest no std_json '"dependencies".std_json.path = "lib"\n'

echo 'PASS which file an import takes, in packages, dependencies, links and the library'
