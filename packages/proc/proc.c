#ifdef __APPLE__
#define _DARWIN_C_SOURCE
#endif
#define _POSIX_C_SOURCE 200809L
#include "proc.h"
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <poll.h>
#include <signal.h>
#include <spawn.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/wait.h>
#include <unistd.h>

extern char **environ;
extern uint64_t axiom_io_argc(void);
extern const char *axiom_io_arg(uint64_t index);

long long proc_env_has(const char *name) { return getenv(name) != NULL; }
const char *proc_env_get(const char *name) {
  const char *value = getenv(name);
  return value ? value : "";
}
long long proc_env_set(const char *name, const char *value) {
  return setenv(name, value, 1) ? errno : 0;
}
long long proc_env_unset(const char *name) {
  return unsetenv(name) ? errno : 0;
}
long long proc_argc(void) { return (long long)axiom_io_argc(); }
const char *proc_arg(long long index) {
  return index < 0 || index >= proc_argc() ? "" : axiom_io_arg((uint64_t)index);
}
long long proc_find(const char *flag) {
  size_t n = strlen(flag);
  if (n < 2 || flag[0] != '-' || !strcmp(flag, "--") || strchr(flag, '='))
    return -1;
  for (long long i = 1; i < proc_argc(); i++) {
    const char *s = proc_arg(i);
    if (!strcmp(s, "--"))
      break;
    if (!strncmp(s, flag, n) && (s[n] == 0 || s[n] == '='))
      return i;
  }
  return -1;
}
const char *proc_value(const char *flag) {
  long long i = proc_find(flag);
  if (i < 0)
    return "";
  const char *eq = strchr(proc_arg(i), '=');
  if (eq)
    return eq + 1;
  const char *next = proc_arg(i + 1);
  return next[0] == '-' ? "" : next;
}

typedef struct {
  char *data;
  size_t len, cap;
} Buffer;
typedef struct {
  char **argv;
  size_t argc;
  pid_t pid;
  int fd[3], status;
  Buffer out[2];
} Child;

long long proc_add(proc_child child, const char *arg) {
  Child *c = child;
  if (!c || c->pid != 0)
    return EINVAL;
  char **args = realloc(c->argv, (c->argc + 2) * sizeof(*args));
  if (!args)
    return ENOMEM;
  c->argv = args;
  args[c->argc] = strdup(arg);
  if (!args[c->argc])
    return ENOMEM;
  args[++c->argc] = NULL;
  return 0;
}

proc_child proc_open(const char *program) {
  Child *c = calloc(1, sizeof(*c));
  if (!c)
    return NULL;
  c->status = -1;
  for (int i = 0; i < 3; i++)
    c->fd[i] = -1;
  if (proc_add(c, program)) {
    proc_release(c);
    return NULL;
  }
  return c;
}
static void close_fd(int *fd) {
  if (*fd >= 0) {
    close(*fd);
    *fd = -1;
  }
}

long long proc_spawn(proc_child child) {
  Child *c = child;
  if (!c || c->pid != 0)
    return EINVAL;
  posix_spawn_file_actions_t actions;
  int err = posix_spawn_file_actions_init(&actions);
  if (err)
    return err;
  int ends[3][2] = {{-1, -1}, {-1, -1}, {-1, -1}};
  for (int i = 0; i < 3; i++) {
    // A socket lets us suppress SIGPIPE per write without changing host signal
    // handlers.
    if ((i ? pipe(ends[i]) : socketpair(AF_UNIX, SOCK_STREAM, 0, ends[i])) <
        0) {
      err = errno;
      goto done;
    }
    for (int j = 0; j < 2; j++) {
      int fd = ends[i][j];
      if (fd <= STDERR_FILENO) {
        err = EBADF;
        goto done;
      }
      if (fcntl(fd, F_SETFD, FD_CLOEXEC) < 0) {
        err = errno;
        goto done;
      }
    }
    int parent = ends[i][0];
    if (fcntl(parent, F_SETFL, O_NONBLOCK) < 0) {
      err = errno;
      goto done;
    }
#ifdef __APPLE__
    int one = 1;
    if (!i &&
        setsockopt(parent, SOL_SOCKET, SO_NOSIGPIPE, &one, sizeof(one)) < 0) {
      err = errno;
      goto done;
    }
#endif
    err = posix_spawn_file_actions_adddup2(&actions, ends[i][1], i);
    if (err)
      goto done;
  }
  pid_t pid;
  err = posix_spawnp(&pid, c->argv[0], &actions, NULL, c->argv, environ);
  if (!err) {
    c->pid = pid;
    for (int i = 0; i < 3; i++) {
      c->fd[i] = ends[i][0];
      ends[i][0] = -1;
    }
  }
done:
  posix_spawn_file_actions_destroy(&actions);
  for (int i = 0; i < 3; i++)
    for (int j = 0; j < 2; j++)
      close_fd(&ends[i][j]);
  return err;
}
long long proc_pid(proc_child child) {
  Child *c = child;
  return c && c->pid > 0 ? c->pid : -1;
}
long long proc_signal(proc_child child, long long number) {
  Child *c = child;
  if (!c || c->pid <= 0 || number < 0 || number > INT_MAX)
    return EINVAL;
  return kill(c->pid, (int)number) ? errno : 0;
}

static int append(Buffer *b, const char *data, size_t n) {
  if (b->len + n > 8 * 1024 * 1024)
    return EFBIG;
  if (b->len + n + 1 > b->cap) {
    size_t cap = 2 * (b->len + n + 1);
    char *p = realloc(b->data, cap);
    if (!p)
      return ENOMEM;
    b->data = p;
    b->cap = cap;
  }
  memcpy(b->data + b->len, data, n);
  b->len += n;
  b->data[b->len] = 0;
  return 0;
}

static int communicate(Child *c, const char *input) {
  size_t left = strlen(input);
  while (1) {
    if (!left)
      close_fd(&c->fd[0]);
    struct pollfd fds[3];
    int active = 0;
    for (int i = 0; i < 3; i++) {
      fds[i] = (struct pollfd){c->fd[i], i ? POLLIN : POLLOUT, 0};
      if (c->fd[i] >= 0)
        active++;
    }
    if (!active)
      return 0;
    if (poll(fds, 3, -1) < 0) {
      if (errno == EINTR)
        continue;
      return errno;
    }
    for (int i = 0; i < 3; i++) {
      if (!fds[i].revents)
        continue;
      char buf[8192];
      ssize_t n;
      if (i)
        n = read(c->fd[i], buf, sizeof(buf));
      else {
#ifdef __APPLE__
        n = send(c->fd[i], input, left, 0);
#else
        n = send(c->fd[i], input, left, MSG_NOSIGNAL);
#endif
      }
      if (n < 0) {
        if (errno == EAGAIN || errno == EINTR || errno == EWOULDBLOCK)
          continue;
        if (i || (errno != EPIPE && errno != ECONNRESET))
          return errno;
      }
      if (n <= 0)
        close_fd(&c->fd[i]);
      else if (i) {
        int err = append(&c->out[i - 1], buf, (size_t)n);
        if (err)
          return err;
      } else {
        left -= (size_t)n;
        input += n;
      }
    }
  }
}

static int finish(Child *c, int err) {
  for (int i = 0; i < 3; i++)
    close_fd(&c->fd[i]);
  if (err)
    kill(c->pid, SIGKILL);
  int status;
  pid_t result;
  do {
    result = waitpid(c->pid, &status, 0);
  } while (result < 0 && errno == EINTR);
  c->pid = -1;
  if (result < 0)
    return errno;
  if (!err)
    c->status =
        WIFEXITED(status) ? WEXITSTATUS(status) : 128 + WTERMSIG(status);
  return err;
}
long long proc_wait(proc_child child, const char *input) {
  Child *c = child;
  if (!c || c->pid <= 0)
    return EINVAL;
  return finish(c, communicate(c, input));
}
long long proc_status(proc_child child) {
  Child *c = child;
  return c ? c->status : -1;
}
static Buffer *output(Child *c, long long stream) {
  return c && c->status >= 0 && (stream == 1 || stream == 2)
             ? &c->out[stream - 1]
             : NULL;
}
long long proc_size(proc_child child, long long stream) {
  Buffer *b = output(child, stream);
  return b ? (long long)b->len : -1;
}
long long proc_byte(proc_child child, long long stream, long long index) {
  Buffer *b = output(child, stream);
  return b && index >= 0 && (size_t)index < b->len
             ? (unsigned char)b->data[index]
             : -1;
}
const char *proc_text(proc_child child, long long stream) {
  Buffer *b = output(child, stream);
  return b && b->data ? b->data : "";
}
void proc_release(proc_child child) {
  Child *c = child;
  if (!c)
    return;
  if (c->pid > 0)
    finish(c, ECANCELED);
  for (size_t i = 0; i < c->argc; i++)
    free(c->argv[i]);
  free(c->argv);
  for (int i = 0; i < 2; i++)
    free(c->out[i].data);
  free(c);
}
