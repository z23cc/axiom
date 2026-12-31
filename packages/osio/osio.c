#define _DEFAULT_SOURCE
#define _DARWIN_C_SOURCE
#include "osio.h"
#include <errno.h>
#include <sys/types.h>
#include <fts.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

static int failure(void) { return errno ? -errno : -EIO; }
static int bad_mode(int mode) { return mode < 0 || mode > 0777; }
int os_mkdir(const char *path, int mode) {
  if (bad_mode(mode))
    return -EINVAL;
  return mkdir(path, mode) ? failure() : 0;
}
int os_remove(const char *path) { return remove(path) ? failure() : 0; }
int os_rename(const char *source, const char *dest) {
  return rename(source, dest) ? failure() : 0;
}
int os_mode(const char *path) {
  struct stat s;
  return stat(path, &s) ? failure() : (int)(s.st_mode & 0777);
}
int os_chmod(const char *path, int mode) {
  if (bad_mode(mode))
    return -EINVAL;
  return chmod(path, mode) ? failure() : 0;
}
long long os_size(const char *path) {
  struct stat s;
  return stat(path, &s) ? failure() : (long long)s.st_size;
}

os_handle os_open(const char *path, int mode) {
  const char *modes[] = {"rb", "wb", "ab"};
  return mode < 0 || mode > 2 ? NULL : fopen(path, modes[mode]);
}
int os_valid(os_handle handle) { return handle != NULL; }
int os_read(os_handle stream) {
  if (!stream)
    return -EINVAL;
  int c = fgetc(stream);
  return c == EOF && ferror(stream) ? -EIO : c;
}
int os_write(os_handle stream, const char *text) {
  if (!stream)
    return -EINVAL;
  return fputs(text, stream) == EOF ? failure() : 0;
}
int os_write_byte(os_handle stream, int value) {
  if (!stream || value < 0 || value > 255)
    return -EINVAL;
  return fputc(value, stream) == EOF ? failure() : 0;
}
int os_close(os_handle stream) {
  if (!stream)
    return -EINVAL;
  return fclose(stream) ? failure() : 0;
}

int os_atomic_write(const char *path, const char *text, int mode) {
  if (!*path || bad_mode(mode))
    return -EINVAL;
  const char *slash = strrchr(path, '/');
  size_t prefix = slash ? (size_t)(slash - path) + 1 : 0;
  const char pattern[] = ".osio-XXXXXX";
  char *tmp = malloc(prefix + sizeof pattern);
  if (!tmp)
    return -ENOMEM;
  memcpy(tmp, path, prefix);
  memcpy(tmp + prefix, pattern, sizeof pattern);
  int fd = mkstemp(tmp);
  if (fd < 0) {
    int err = failure();
    free(tmp);
    return err;
  }
  int result = 0;
  size_t remaining = strlen(text);
  while (remaining) {
    ssize_t n = write(fd, text, remaining);
    if (n < 0 && errno == EINTR)
      continue;
    if (n <= 0) {
      result = n < 0 ? failure() : -EIO;
      break;
    }
    text += n;
    remaining -= (size_t)n;
  }
  if (!result && (fchmod(fd, mode) || fsync(fd)))
    result = failure();
  if (close(fd) && !result)
    result = failure();
  if (!result && rename(tmp, path))
    result = failure();
  if (result)
    unlink(tmp);
  free(tmp);
  return result;
}

struct traversal {
  FTS *tree;
  const char *path;
};
os_handle os_walk(const char *root) {
  if (!*root)
    return NULL;
  struct traversal *w = calloc(1, sizeof *w);
  if (!w)
    return NULL;
  // A trailing slash forces directory resolution before FTS_PHYSICAL applies.
  char *name = strdup(root);
  if (!name) {
    free(w);
    return NULL;
  }
  size_t len = strlen(name);
  while (len > 1 && name[len - 1] == '/')
    name[--len] = 0;
  char *paths[] = {name, NULL};
  w->tree = fts_open(paths, FTS_PHYSICAL | FTS_NOCHDIR, NULL);
  free(name);
  if (!w->tree) {
    free(w);
    return NULL;
  }
  return w;
}
int os_next(os_handle walk) {
  struct traversal *w = walk;
  if (!w)
    return -EINVAL;
  w->path = NULL;
  for (;;) {
    errno = 0;
    FTSENT *entry = fts_read(w->tree);
    if (!entry)
      return -errno;
    switch (entry->fts_info) {
    case FTS_DP:
      continue;
    case FTS_DC:
      return -ELOOP;
    case FTS_DNR:
    case FTS_ERR:
    case FTS_NS:
      return entry->fts_errno ? -entry->fts_errno : -EIO;
    }
    w->path = entry->fts_path;
    switch (entry->fts_info) {
    case FTS_D:
      return 1;
    case FTS_F:
      return 2;
    case FTS_SL:
    case FTS_SLNONE:
      return 3;
    default:
      return 4;
    }
  }
}
const char *os_path(os_handle walk) {
  struct traversal *w = walk;
  return w && w->path ? w->path : "";
}
int os_walk_close(os_handle walk) {
  struct traversal *w = walk;
  if (!w)
    return -EINVAL;
  int status = fts_close(w->tree) ? failure() : 0;
  free(w);
  return status;
}
