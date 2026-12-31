#define _POSIX_C_SOURCE 200809L
#include "../proc.h"

#include <errno.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(expr) do {                                                     \
    if (!(expr)) {                                                           \
        fprintf(stderr, "%s:%d: %s\n", __func__, __LINE__, #expr);           \
        exit(EXIT_FAILURE);                                                  \
    }                                                                        \
} while (0)

static const char *args[] = {
    "--program", "--output", "two words", "-v", "--out=a=b", "--out=last",
    "--empty=", "--", "--ignored"
};

uint64_t axiom_io_argc(void) { return sizeof(args) / sizeof(args[0]); }
const char *axiom_io_arg(uint64_t index) {
    CHECK(index < axiom_io_argc());
    return args[index];
}

static void test_cli(void) {
    CHECK(proc_argc() == 9);
    CHECK(!strcmp(proc_arg(0), "--program"));
    CHECK(!strcmp(proc_arg(-1), "") && !strcmp(proc_arg(proc_argc()), ""));
    CHECK(proc_find("--program") == -1 && proc_find("two words") == -1);
    CHECK(proc_find("--out") == 4 && !strcmp(proc_value("--out"), "a=b"));
    CHECK(!strcmp(proc_value("--output"), "two words"));
    CHECK(proc_find("-v") == 3 && !strcmp(proc_value("-v"), ""));
    CHECK(proc_find("--empty") == 6 && !strcmp(proc_value("--empty"), ""));
    CHECK(proc_find("--") == -1 && proc_find("--ignored") == -1);
    CHECK(proc_find("--out=a") == -1 && !strcmp(proc_value("--ignored"), ""));
}

static const char key[] = "AXIOM_PROC_TEST_VALUE";
static const char literal[] = "two words; $HOME * ' \" $(echo expanded)";
static char input[1024 * 1024 + 1];

// Re-exec this binary so the tests need no shell, interpreter or utilities.
static int helper(int argc, char **argv) {
    if (!strcmp(argv[1], "args")) {
        CHECK(argc == 4 && !*argv[3] && getenv(key));
        fputs(argv[2], stdout);
        fputs(getenv(key), stderr);
        return 23;
    }
    if (!strcmp(argv[1], "hold")) {
        for (;;) pause();
    }
    char buf[8192];
    if (!strcmp(argv[1], "overflow")) {
        memset(buf, 'x', sizeof(buf));
        for (size_t i = 0; i <= 8 * 1024 * 1024; i += sizeof(buf))
            CHECK(fwrite(buf, 1, sizeof(buf), stdout) == sizeof(buf));
        return 0;
    }
    CHECK(!strcmp(argv[1], "copy"));
    size_t n;
    while ((n = fread(buf, 1, sizeof(buf), stdin)) != 0) {
        CHECK(fwrite(buf, 1, n, stdout) == n);
        memset(buf, 0xff, n);
        CHECK(fwrite(buf, 1, n, stderr) == n);
    }
    CHECK(feof(stdin));
    fputc(0, stderr);
    fputc('!', stderr);
    return 0;
}

static const char *program;

static proc_child prepare(const char *mode) {
    proc_child c = proc_open(program);
    CHECK(c && proc_add(c, mode) == 0);
    return c;
}

static void test_env_and_args(void) {
    CHECK(proc_env_unset(key) == 0 && !proc_env_has(key));
    CHECK(!strcmp(proc_env_get(key), ""));
    CHECK(proc_env_set(key, "") == 0 && proc_env_has(key));
    CHECK(!strcmp(proc_env_get(key), ""));
    CHECK(proc_env_set(key, "inherited") == 0);
    CHECK(!strcmp(proc_env_get(key), "inherited"));
    CHECK(proc_env_set("bad=name", "") == EINVAL);

    proc_child c = prepare("args");
    char copy[sizeof(literal)];
    strcpy(copy, literal);
    CHECK(proc_add(c, copy) == 0 && proc_add(c, "") == 0);
    copy[0] = 'X';
    CHECK(signal(SIGPIPE, SIG_DFL) != SIG_ERR);
    CHECK(proc_spawn(c) == 0);
    CHECK(proc_env_unset(key) == 0 && !proc_env_has(key));
    // The child exits without reading this input. A broken pipe must be harmless.
    CHECK(proc_wait(c, input) == 0 && proc_status(c) == 23);
    CHECK(signal(SIGPIPE, SIG_DFL) == SIG_DFL);
    CHECK(!strcmp(proc_text(c, 1), literal));
    CHECK(!strcmp(proc_text(c, 2), "inherited"));
    CHECK(proc_pid(c) == -1 && proc_wait(c, "") == EINVAL);
    CHECK(proc_spawn(c) == EINVAL && proc_signal(c, SIGKILL) == EINVAL);
    proc_release(c);
}

static void test_pipes(void) {
    proc_child c = prepare("copy");
    CHECK(proc_spawn(c) == 0 && proc_wait(c, input) == 0);
    CHECK(proc_status(c) == 0);
    long long len = (long long)strlen(input);
    CHECK(proc_size(c, 1) == len && !strcmp(proc_text(c, 1), input));
    CHECK(proc_size(c, 2) == len + 2);
    CHECK(proc_byte(c, 2, 0) == 255 && proc_byte(c, 2, len - 1) == 255);
    CHECK(proc_byte(c, 2, len) == 0 && proc_byte(c, 2, len + 1) == '!');
    CHECK(proc_byte(c, 2, len + 2) == -1 && proc_byte(c, 1, -1) == -1);
    CHECK(proc_size(c, 0) == -1 && !strcmp(proc_text(c, 3), ""));
    proc_release(c);
}

static void check_reaped(pid_t pid) {
    CHECK(pid > 0 && waitpid(pid, NULL, WNOHANG) == -1 && errno == ECHILD);
}

static void test_signal_and_cleanup(void) {
    proc_child c = prepare("hold");
    CHECK(proc_pid(c) == -1 && proc_wait(c, "") == EINVAL);
    CHECK(proc_spawn(c) == 0 && proc_pid(c) > 0);
    CHECK(proc_status(c) == -1 && proc_size(c, 1) == -1);
    CHECK(proc_add(c, "late") == EINVAL && proc_spawn(c) == EINVAL);
    CHECK(proc_signal(c, -1) == EINVAL && proc_signal(c, 0) == 0);
    CHECK(proc_signal(c, SIGKILL) == 0 && proc_wait(c, "") == 0);
    CHECK(proc_status(c) == 128 + SIGKILL && proc_size(c, 1) == 0);
    proc_release(c);

    c = prepare("hold");
    CHECK(proc_spawn(c) == 0);
    pid_t pid = (pid_t)proc_pid(c);
    proc_release(c);
    check_reaped(pid);
}

static void test_errors(void) {
    CHECK(proc_spawn(NULL) == EINVAL && proc_wait(NULL, "") == EINVAL);
    proc_release(NULL);
    proc_child c = proc_open("/__axiom_proc_no_such_dir__/missing");
    CHECK(c && proc_spawn(c) == ENOENT);
    CHECK(proc_pid(c) == -1 && proc_status(c) == -1);
    proc_release(c);

    c = prepare("overflow");
    CHECK(proc_spawn(c) == 0);
    pid_t pid = (pid_t)proc_pid(c);
    CHECK(proc_wait(c, "") == EFBIG);
    CHECK(proc_status(c) == -1 && proc_size(c, 1) == -1);
    check_reaped(pid);
    proc_release(c);
}

int main(int argc, char **argv) {
    alarm(30);
    if (argc > 1) return helper(argc, argv);
    program = argv[0];
    for (size_t i = 0; i < sizeof(input) - 1; i++)
        input[i] = (char)('a' + i % 26);
    test_cli();
    test_env_and_args();
    test_pipes();
    test_signal_and_cleanup();
    test_errors();
    return EXIT_SUCCESS;
}
