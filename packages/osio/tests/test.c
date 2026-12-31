#define _POSIX_C_SOURCE 200809L
#include "../osio.h"
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

#define CHECK(expr) do {                                                     \
    if (!(expr)) {                                                           \
        fprintf(stderr, "%s:%d: %s\n", __FILE__, __LINE__, #expr);            \
        exit(EXIT_FAILURE);                                                  \
    }                                                                        \
} while (0)

static void streams(void) {
    CHECK(!os_valid(os_open("bytes", 0)));
    CHECK(!os_valid(os_open("bytes", 3)));
    os_handle out = os_open("bytes", 1);
    CHECK(os_valid(out));
    CHECK(os_write(out, "A") == 0);
    CHECK(os_write_byte(out, 0) == 0);
    CHECK(os_write_byte(out, -1) == -EINVAL);
    CHECK(os_write_byte(out, 256) == -EINVAL);
    CHECK(os_close(out) == 0);

    out = os_open("bytes", 2);
    CHECK(os_valid(out));
    CHECK(os_write_byte(out, 255) == 0);
    CHECK(os_close(out) == 0);
    CHECK(os_size("bytes") == 3);
    os_handle in = os_open("bytes", 0);
    CHECK(os_valid(in));
    CHECK(os_read(in) == 'A');
    CHECK(os_read(in) == 0);
    CHECK(os_read(in) == 255);
    CHECK(os_read(in) == -1);
    CHECK(os_close(in) == 0);

    out = os_open("bytes", 1);
    CHECK(os_valid(out));
    CHECK(os_close(out) == 0);
    CHECK(os_size("bytes") == 0);
    CHECK(os_remove("bytes") == 0);
}

static void replacement(void) {
    CHECK(os_mkdir("dir", 01000) == -EINVAL);
    CHECK(os_mkdir("dir", 0700) == 0);
    CHECK(os_mkdir("dir", 0700) == -EEXIST);
    CHECK(os_atomic_write("dir/file", "old", 0600) == 0);
    os_handle old = os_open("dir/file", 0);
    CHECK(os_valid(old));
    CHECK(os_atomic_write("dir/file", "x", 0640) == 0);
    // A reader opened before replacement must still see the original inode.
    CHECK(os_read(old) == 'o');
    CHECK(os_close(old) == 0);
    CHECK(os_atomic_write("dir/file", "bad", -1) == -EINVAL);
    CHECK(os_size("dir/file") == 1);
    CHECK(os_mode("dir/file") == 0640);
    CHECK(os_chmod("dir/file", 0600) == 0);
    CHECK(os_rename("dir/file", "dir/moved") == 0);
    CHECK(os_mode("dir/moved") == 0600);
    CHECK(os_size("dir/file") == -ENOENT);
    CHECK(os_remove("dir/moved") == 0);
    CHECK(os_remove("dir/moved") == -ENOENT);

    // Failed replacement of a directory must leave no temporary sibling.
    CHECK(os_mkdir("dir/sub", 0700) == 0);
    CHECK(os_atomic_write("dir/sub", "x", 0600) < 0);
    CHECK(os_remove("dir/sub") == 0);
    CHECK(os_remove("dir") == 0);
}

static void traversal(void) {
    CHECK(os_mkdir("tree", 0700) == 0);
    CHECK(os_mkdir("tree/sub", 0700) == 0);
    CHECK(os_atomic_write("tree/sub/file", "", 0600) == 0);
    CHECK(symlink("sub", "tree/link") == 0);
    CHECK(mkfifo("tree/pipe", 0600) == 0);

    os_handle walk = os_walk("tree");
    CHECK(os_valid(walk));
    CHECK(os_next(walk) == 1);
    CHECK(strcmp(os_path(walk), "tree") == 0);
    const char *paths[] = {"", "tree/sub", "tree/sub/file", "tree/link", "tree/pipe"};
    int seen[5] = {0};
    for (int i = 0; i < 4; ++i) {
        int kind = os_next(walk);
        CHECK(kind >= 1 && kind <= 4);
        CHECK(!seen[kind]);
        seen[kind] = 1;
        CHECK(strcmp(os_path(walk), paths[kind]) == 0);
    }
    CHECK(os_next(walk) == 0);
    CHECK(strcmp(os_path(walk), "") == 0);
    CHECK(os_walk_close(walk) == 0);
    walk = os_walk("tree/link///");
    CHECK(os_next(walk) == 3);
    CHECK(os_next(walk) == 0);
    CHECK(os_walk_close(walk) == 0);
    CHECK(os_remove("tree/link") == 0);
    CHECK(os_remove("tree/pipe") == 0);
    CHECK(os_remove("tree/sub/file") == 0);
    CHECK(os_remove("tree/sub") == 0);
    CHECK(os_remove("tree") == 0);

    walk = os_walk("tree");
    CHECK(os_valid(walk));
    CHECK(os_next(walk) == -ENOENT);
    CHECK(os_walk_close(walk) == 0);
}

int main(void) {
    streams();
    replacement();
    traversal();
    return EXIT_SUCCESS;
}
