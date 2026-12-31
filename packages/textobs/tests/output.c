#define _POSIX_C_SOURCE 200809L
#include "../textobs.h"
#include <assert.h>
#include <signal.h>
#include <unistd.h>

static void check_error(void) {
    assert(log_json("warn", "lost", "{}") == -2);
    assert(metrics_emit() == -2);
}

int main(int argc, char **argv) {
    (void)argv;
    if (argc == 1) {
        assert(close(STDERR_FILENO) == 0);
        check_error();
        return 0;
    }
    int fds[2];
    assert(pipe(fds) == 0);
    assert(close(fds[0]) == 0);
    assert(dup2(fds[1], STDERR_FILENO) == STDERR_FILENO);
    assert(close(fds[1]) == 0);
    assert(signal(SIGPIPE, SIG_DFL) != SIG_ERR);
    check_error();
    assert(signal(SIGPIPE, SIG_IGN) == SIG_DFL);
    check_error();
    assert(signal(SIGPIPE, SIG_DFL) == SIG_IGN);
    sigset_t mask;
    assert(sigprocmask(SIG_BLOCK, NULL, &mask) == 0);
    assert(sigismember(&mask, SIGPIPE) == 0);
    sigset_t pending;
    assert(sigaddset(&mask, SIGPIPE) == 0);
    assert(sigprocmask(SIG_BLOCK, &mask, NULL) == 0);
    assert(raise(SIGPIPE) == 0);
    check_error();
    assert(sigprocmask(SIG_BLOCK, NULL, &mask) == 0);
    assert(sigismember(&mask, SIGPIPE) == 1);
    assert(sigpending(&pending) == 0);
    assert(sigismember(&pending, SIGPIPE) == 1);
    return 0;
}
