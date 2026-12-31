#ifndef AXIOM_OSIO_H
#define AXIOM_OSIO_H
typedef void *os_handle;
int os_mkdir(const char *path, int mode);
int os_remove(const char *path);
int os_rename(const char *source, const char *dest);
int os_mode(const char *path);
int os_chmod(const char *path, int mode);
long long os_size(const char *path);
os_handle os_open(const char *path, int mode);
int os_valid(os_handle handle);
int os_read(os_handle stream);
int os_write(os_handle stream, const char *text);
int os_write_byte(os_handle stream, int value);
int os_close(os_handle stream);
int os_atomic_write(const char *path, const char *text, int mode);
os_handle os_walk(const char *root);
int os_next(os_handle walk);
const char *os_path(os_handle walk);
int os_walk_close(os_handle walk);
#endif
