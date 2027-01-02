#!/bin/sh
# Shared zero-LLVM native test helpers for bootstrap/check.sh and bootstrap/tests/*.sh.
# Compiles Axiom sources via the self-hosted native object/assembly backend
# (`--obj-arm64` / `--obj-x86_64`, `--asm-arm64` / `--asm-x86_64`) and links with `cc`.

case "$(uname -s)-$(uname -m)" in
    Darwin-arm64)
        AX_OBJ_MODE="--obj-arm64"
        AX_ASM_MODE="--asm-arm64"
        AX_SYM_PFX="_"
        AX_HOST_OS="Darwin"
        ;;
    Linux-x86_64)
        AX_OBJ_MODE="--obj-x86_64"
        AX_ASM_MODE="--asm-x86_64"
        AX_SYM_PFX=""
        AX_HOST_OS="Linux"
        ;;
    *)
        echo "Unsupported native test host: $(uname -s)-$(uname -m)" >&2
        exit 1
        ;;
esac

AX_REPO_ROOT="${AX_REPO_ROOT:-$PWD}"
AX_RT_CACHE="${AX_RT_CACHE:-$AX_REPO_ROOT/target/bootstrap/test-rt}"

ax_ensure_rt() {
    mkdir -p "$AX_RT_CACHE"
    for unit in "$@"; do
        src="$AX_REPO_ROOT/runtime/$unit.c"
        obj="$AX_RT_CACHE/$unit.o"
        if [ ! -f "$obj" ] || [ "$src" -nt "$obj" ] || [ "$AX_REPO_ROOT/runtime/axiom_core.h" -nt "$obj" ]; then
            tmp="$AX_RT_CACHE/$unit.$$.o"
            cc -O1 -ffunction-sections -fdata-sections -c "$src" -o "$tmp"
            mv -f "$tmp" "$obj"
        fi
    done
}

# Link an already-compiled .o or .s file with cached runtime units (and optional extra .o/.c/flags).
# Usage: ax_link_bin OUT_BIN OBJ_OR_ASM [runtime/foo.c | extra.o | extra.c | -flag ...]
ax_link_bin() {
    ax_out=$1
    shift
    ax_ensure_rt axiom_core ax_bytes_hw
    ax_objs="$AX_RT_CACHE/axiom_core.o $AX_RT_CACHE/ax_bytes_hw.o"
    # Map any runtime/*.c arguments to cached .o files so we don't recompile C runtime every test.
    ax_args=""
    # Build positional list without eval by iterating over "$@"
    ax_n=$#
    ax_i=0
    while [ "$ax_i" -lt "$ax_n" ]; do
        ax_arg=$1
        shift
        case "$ax_arg" in
            runtime/axiom_core.c|runtime/ax_bytes_hw.c)
                ;;
            runtime/*.c)
                ax_u=${ax_arg#runtime/}
                ax_u=${ax_u%.c}
                ax_ensure_rt "$ax_u"
                set -- "$@" "$AX_RT_CACHE/$ax_u.o"
                ;;
            *)
                set -- "$@" "$ax_arg"
                ;;
        esac
        ax_i=$((ax_i + 1))
    done
    case "$AX_HOST_OS" in
        Darwin)
            cc "$@" $ax_objs -Wl,-dead_strip -o "$ax_out"
            ;;
        Linux)
            cc "$@" $ax_objs -Wl,--gc-sections -pthread -lm -o "$ax_out"
            ;;
    esac
}

# Extract a single function body from native assembly (.s) for structural checks.
# Usage: ax_asm_fn ASM_FILE SYMBOL_NO_PFX
ax_asm_fn() {
    awk -v sym="${AX_SYM_PFX}${2}:" '
        $0 == sym { in_fn = 1; print; next }
        in_fn && /^\.(p2align|globl|section|data|bss|zerofill|text|cstring)/ { exit }
        in_fn && /^[A-Za-z_][A-Za-z0-9_.$]*:$/ && !/^L[0-9]+:$/ { exit }
        in_fn { print }
    ' "$1"
}

# Rewrite runtime calls in native assembly (.s) from axiom_<pat> to trace_<pat>.
# Usage: ax_trace_asm IN_ASM OUT_ASM SUFFIX_ERE
ax_trace_asm() {
    sed -E "s/^([[:space:]]*(bl|call)[[:space:]]+${AX_SYM_PFX})axiom_(${3})\$/\\1trace_\\3/" "$1" > "$2"
}

# Count direct calls to a runtime/extern symbol (without Darwin `_` prefix) in native assembly.
# Usage: ax_count_calls ASM_FILE SYMBOL_NO_PFX
ax_count_calls() {
    grep -Ec "^[[:space:]]*(bl|call)[[:space:]]+${AX_SYM_PFX}${2}\$" "$1" || true
}
