#!/bin/sh
# Shared zero-LLVM, zero-C-runtime native test helpers for bootstrap/check.sh and bootstrap/tests/*.sh.
# Compiles Axiom sources via the self-hosted native object/assembly backend and links against the
# 100% pure-Axiom runtime object (`boot_rt.o`, self-compiled from `bootstrap/boot_rt.ax`!).

case "$(uname -s)-$(uname -m)" in
    Darwin-arm64)
        AX_OBJ_MODE="--obj-arm64"
        AX_ASM_MODE="--asm-arm64"
        AX_EXE_MODE="--exe-arm64"
        AX_RT_MODE="--rt-obj-arm64"
        AX_SYM_PFX="_"
        AX_HOST_OS="Darwin"
        ;;
    Linux-x86_64)
        AX_OBJ_MODE="--obj-x86_64"
        AX_ASM_MODE="--asm-x86_64"
        AX_EXE_MODE="--exe-x86_64"
        AX_RT_MODE="--rt-obj-x86_64"
        AX_SYM_PFX=""
        AX_HOST_OS="Linux"
        ;;
    Linux-aarch64|Linux-arm64)
        AX_OBJ_MODE="--asm-linux-arm64"
        AX_ASM_MODE="--asm-linux-arm64"
        AX_EXE_MODE="--exe-linux-arm64"
        AX_RT_MODE="--rt-asm-linux-arm64"
        AX_SYM_PFX=""
        AX_HOST_OS="Linux-arm64"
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
    rt_src="$AX_REPO_ROOT/bootstrap/boot_rt.ax"
    rt_obj="$AX_RT_CACHE/boot_rt.o"
    rt_bin="${compiler:-$AX_REPO_ROOT/target/bootstrap/axiomc-native}"
    if [ ! -f "$rt_obj" ] || [ "$rt_src" -nt "$rt_obj" ] || [ "$rt_bin" -nt "$rt_obj" ]; then
        tmp="$AX_RT_CACHE/boot_rt.$$.o"
        if [ "$AX_HOST_OS" = "Linux-arm64" ]; then
            tmps="$AX_RT_CACHE/boot_rt.$$.s"
            "$rt_bin" "$AX_RT_MODE" "$rt_src" "$tmps" >/dev/null
            cc -c "$tmps" -o "$tmp"
            rm -f "$tmps"
        else
            "$rt_bin" "$AX_RT_MODE" "$rt_src" "$tmp" >/dev/null
        fi
        mv -f "$tmp" "$rt_obj"
    fi
}

# Link an already-compiled .o or .s file with our pure-Axiom self-compiled boot_rt.o.
# Usage: ax_link_bin OUT_BIN OBJ_OR_ASM [extra.o | extra.c | -flag ...]
ax_link_bin() {
    ax_out=$1
    shift
    ax_ensure_rt
    ax_objs="$AX_RT_CACHE/boot_rt.o"
    ax_n=$#
    ax_i=0
    while [ "$ax_i" -lt "$ax_n" ]; do
        ax_arg=$1
        shift
        case "$ax_arg" in
            *.o)
                if [ "$AX_HOST_OS" = "Linux-arm64" ] && head -c 1 "$ax_arg" 2>/dev/null | grep -q '[.\t a-zA-Z]'; then
                    # On Linux-arm64 AX_OBJ_MODE emits .s text into the .o path; assemble cleanly.
                    cp "$ax_arg" "$ax_arg.s"
                    set -- "$@" "$ax_arg.s"
                else
                    set -- "$@" "$ax_arg"
                fi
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
        Linux|Linux-arm64)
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
