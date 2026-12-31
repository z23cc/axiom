// Copy the first field before returning the connection. Result IDs are
// independent of pool lifetime and never recycled within the process.
#include <limits.h>
#include <pthread.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
    long long id;
    int length;
    unsigned char *data;
} Field;

static pthread_mutex_t field_lock = PTHREAD_MUTEX_INITIALIZER;
static Field fields[64];
// Keep all value handles outside the range of i32 pool IDs.
static long long last_id = INT_MAX;

static Field *lookup(long long id) {
    if (id > 0)
        for (size_t i = 0; i < sizeof fields / sizeof *fields; i++)
            if (fields[i].id == id) return &fields[i];
    return NULL;
}

static long long copy_field(const void *data, size_t length) {
    if (length > INT_MAX) return -2;
    pthread_mutex_lock(&field_lock);
    long long result = -3;
    for (size_t i = 0; i < sizeof fields / sizeof *fields && last_id < LLONG_MAX; i++) {
        if (fields[i].id) continue;
        unsigned char *bytes = (unsigned char *)malloc(length ? length : 1);
        if (!bytes) {
            result = -2;
            break;
        }
        if (length) memcpy(bytes, data, length);
        result = ++last_id;
        fields[i] = (Field){result, (int)length, bytes};
        break;
    }
    pthread_mutex_unlock(&field_lock);
    return result;
}

static int field_length(long long id) {
    pthread_mutex_lock(&field_lock);
    Field *field = lookup(id);
    int result = field ? field->length : -1;
    pthread_mutex_unlock(&field_lock);
    return result;
}

static int field_byte(long long id, int index) {
    pthread_mutex_lock(&field_lock);
    Field *field = lookup(id);
    int result = -1;
    if (field) result = index >= 0 && index < field->length ? field->data[index] : -2;
    pthread_mutex_unlock(&field_lock);
    return result;
}

static int field_free(long long id) {
    pthread_mutex_lock(&field_lock);
    Field *field = lookup(id);
    int result = -1;
    if (field) {
        free(field->data);
        *field = (Field){0};
        result = 0;
    }
    pthread_mutex_unlock(&field_lock);
    return result;
}
