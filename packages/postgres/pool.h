// Private to each adapter translation unit. Only the holder of a busy slot
// may use its connection. Never wait for an operation during close.
#include <limits.h>
#include <pthread.h>
#include <stddef.h>

enum { MAX_CONNECTIONS = 32 };
typedef struct {
    void *conn;
    int busy;
} Slot;

static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static Slot slots[MAX_CONNECTIONS];
static int generation, capacity, next_slot, broken;

// The driver owns endpoint. It is borrowed only while opening the pool.
static void *connect_one(const void *endpoint, int option);
static void disconnect_one(void *conn);

static void drain(void) {
    while (capacity) disconnect_one(slots[--capacity].conn);
}

static int pool_open(const void *endpoint, int option, int size) {
    if (!endpoint || size < 1 || size > MAX_CONNECTIONS) return -1;
    pthread_mutex_lock(&lock);
    int result = -3;
    if (!capacity && generation < INT_MAX) {
        next_slot = broken = 0;
        while (capacity < size) {
            void *conn = connect_one(endpoint, option);
            if (!conn) {
                drain();
                result = -1;
                break;
            }
            slots[capacity++] = (Slot){conn, 0};
        }
        if (capacity) result = ++generation;
    }
    pthread_mutex_unlock(&lock);
    return result;
}

static int pool_close(int id) {
    pthread_mutex_lock(&lock);
    int result = -1;
    if (capacity && id == generation) {
        result = 0;
        for (int i = 0; i < capacity; i++)
            if (slots[i].busy) result = -3;
        if (!result) drain();
    }
    pthread_mutex_unlock(&lock);
    return result;
}

static int acquire(int id, Slot **out) {
    pthread_mutex_lock(&lock);
    int result = -1;
    if (capacity && id == generation && !broken) {
        result = -3;
        for (int i = 0; i < capacity; i++) {
            Slot *slot = &slots[next_slot];
            next_slot = (next_slot + 1) % capacity;
            if (!slot->busy) {
                slot->busy = 1;
                *out = slot;
                result = 0;
                break;
            }
        }
    }
    pthread_mutex_unlock(&lock);
    return result;
}

static void release(Slot *slot, int failed) {
    pthread_mutex_lock(&lock);
    broken |= failed;
    slot->busy = 0;
    pthread_mutex_unlock(&lock);
}
