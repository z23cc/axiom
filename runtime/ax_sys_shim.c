/*
 * Minimal Portable OS Syscall Shim for Axiom (`runtime/ax_sys_shim.c`, ~180 LOC)
 *
 * NOTE: On Darwin arm64 and Linux x86_64, the self-hosted compiler itself links
 * ZERO C files — `bootstrap/boot_rt.ax` invokes kernel syscalls directly via
 * `RawMem.syscall` (`svc #0x80` / `syscall`) and implements all data structures
 * (`Vec`, `Map`, `StrBuf`, `Str`, `Out`, SHA-256, Mach-O CodeDirectory signing)
 * in 100% pure Axiom.
 *
 * This tiny shim exists for portable C-linked targets or new OS ports that prefer
 * delegating the ~16 POSIX OS primitives to libc instead of raw kernel syscalls.
 */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <fcntl.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <dirent.h>

#if defined(__APPLE__)
#include <mach-o/dyld.h>
#endif

static int g_ax_argc = 0;
static char** g_ax_argv = NULL;

void ax_shim_set_args(int argc, char** argv) {
    g_ax_argc = argc;
    g_ax_argv = argv;
}

uint64_t ax_shim_argc(void) { return (uint64_t)g_ax_argc; }
const char* ax_shim_argv(uint64_t idx) {
    return (idx < (uint64_t)g_ax_argc && g_ax_argv) ? g_ax_argv[idx] : NULL;
}

void* ax_shim_alloc(uint64_t size) { return calloc(1, size ? (size_t)size : 1); }
void* ax_shim_realloc(void* p, uint64_t old_sz, uint64_t new_sz) {
    void* n = realloc(p, new_sz ? (size_t)new_sz : 1);
    if (n && new_sz > old_sz) memset((char*)n + old_sz, 0, (size_t)(new_sz - old_sz));
    return n;
}
void ax_shim_free(void* p) { free(p); }

int64_t ax_shim_open_rd(const char* path) { return (int64_t)open(path, O_RDONLY); }
int64_t ax_shim_open_wr(const char* path, uint64_t mode) {
    return (int64_t)open(path, O_WRONLY | O_CREAT | O_TRUNC, (mode_t)mode);
}
int64_t ax_shim_read(int64_t fd, void* buf, uint64_t n) { return (int64_t)read((int)fd, buf, (size_t)n); }
int64_t ax_shim_write(int64_t fd, const void* buf, uint64_t n) { return (int64_t)write((int)fd, buf, (size_t)n); }
void ax_shim_close(int64_t fd) { close((int)fd); }

int64_t ax_shim_stat_info(const char* path, uint64_t* out_mode, uint64_t* out_size, uint64_t* out_mtime) {
    struct stat st;
    if (!path || stat(path, &st) != 0) return -1;
    if (out_mode) *out_mode = (uint64_t)st.st_mode;
    if (out_size) *out_size = (uint64_t)st.st_size;
    if (out_mtime) *out_mtime = st.st_mtime > 0 ? (uint64_t)st.st_mtime : 1;
    return 0;
}

int64_t ax_shim_mkdir(const char* path, uint64_t mode) { return (int64_t)mkdir(path, (mode_t)mode); }
int64_t ax_shim_unlink(const char* path) { return (int64_t)unlink(path); }
int64_t ax_shim_chmod(const char* path, uint64_t mode) { return (int64_t)chmod(path, (mode_t)mode); }
uint64_t ax_shim_getpid(void) { return (uint64_t)getpid(); }
void ax_shim_exit(uint64_t code) { fflush(stdout); _exit((int)code); }

int64_t ax_shim_realpath(const char* path, char* out, uint64_t cap) {
    char tmp[4096];
    if (!path || !realpath(path, tmp)) return -1;
    size_t n = strlen(tmp);
    if (n + 1 > (size_t)cap) return -1;
    memcpy(out, tmp, n + 1);
    return (int64_t)n;
}

int64_t ax_shim_exe_path(char* out, uint64_t cap) {
#if defined(__APPLE__)
    uint32_t sz = (uint32_t)cap;
    if (_NSGetExecutablePath(out, &sz) != 0) return -1;
    return (int64_t)strlen(out);
#elif defined(__linux__)
    ssize_t n = readlink("/proc/self/exe", out, (size_t)(cap - 1));
    if (n < 0) return -1;
    out[n] = '\0';
    return (int64_t)n;
#else
    (void)out; (void)cap;
    return -1;
#endif
}

uint64_t ax_shim_run_cmd(const char* cmd) {
    if (!cmd) return 1;
    int st = system(cmd);
    if (st < 0) return 127;
    if (WIFEXITED(st)) return (uint64_t)WEXITSTATUS(st);
    if (WIFSIGNALED(st)) return (uint64_t)(128 + WTERMSIG(st));
    return 1;
}

int64_t ax_shim_spawn_pipe(const char* prog, char* const argv[], int64_t* out_wfd, int64_t* out_rfd) {
    int pin[2], pout[2];
    if (pipe(pin) != 0) return -1;
    if (pipe(pout) != 0) { close(pin[0]); close(pin[1]); return -1; }
    pid_t pid = fork();
    if (pid < 0) {
        close(pin[0]); close(pin[1]); close(pout[0]); close(pout[1]);
        return -1;
    }
    if (pid == 0) {
        dup2(pin[0], STDIN_FILENO);
        dup2(pout[1], STDOUT_FILENO);
        close(pin[0]); close(pin[1]); close(pout[0]); close(pout[1]);
        execvp(prog, argv);
        _exit(127);
    }
    close(pin[0]);
    close(pout[1]);
    *out_wfd = (int64_t)pin[1];
    *out_rfd = (int64_t)pout[0];
    return (int64_t)pid;
}
