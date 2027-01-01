// Axiom Runtime: Net.http_* client, TCP byte streams and HTTP servers on kqueue/epoll
#include "axiom_core.h"
#include "axiom_events.h"
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <poll.h>
#include <pthread.h>
#include <signal.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <sys/socket.h>
#include <unistd.h>

static int ax_cloexec(int fd) {
    // A long-lived solver may be started while a loopback request is in flight.
    if (fd >= 0 && fcntl(fd, F_SETFD, FD_CLOEXEC) < 0) {
        close(fd);
        return -1;
    }
    return fd;
}

static int ax_nonblocking(int fd) {
    int flags = fcntl(fd, F_GETFL, 0);
    return flags < 0 ? -1 : fcntl(fd, F_SETFL, flags | O_NONBLOCK);
}

// Every socket goes through here, whether it was made or accepted. Returns -1 and closes it if it
// cannot be used.
static int ax_socket(int fd) {
    if (ax_cloexec(fd) < 0) return -1;
    int bad = ax_nonblocking(fd) != 0;
#ifdef SO_NOSIGPIPE
    // This fails if the peer has reset the connection already, and then a write would end the process.
    int yes = 1;
    bad |= setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &yes, sizeof(yes)) != 0;
#endif
    if (bad) {
        close(fd);
        return -1;
    }
    return fd;
}

// The only place that calls send. A peer that has gone is an error, and never a signal.
static ssize_t ax_send_some(int fd, const char* bytes, size_t n) {
    int flags = 0;
#ifdef MSG_NOSIGNAL
    flags = MSG_NOSIGNAL;
#endif
    ssize_t sent;
    do sent = send(fd, bytes, n, flags);
    while (sent < 0 && errno == EINTR);
    return sent;
}

// === HttpRouter: the routes ===
typedef const char* (*AxHttpHandlerFn)(const char* param, const char* body);

// A handler with data of its own. The reply is from malloc, or NULL if the handler failed.
typedef struct {
    char* (*call)(void* data, const char* param, const char* body);
    void (*drop)(void* data);
    void* data;
} AxHttpHost;

typedef struct {
    char* methods[64];
    char* paths[64];
    char* bodies[64];
    AxHttpHandlerFn handlers[64];
    AxHttpHost hosts[64];
    uint64_t count;
    uint64_t refs;
    AxMemScope* owner;
    uint32_t jit_slot;
} AxHttpRouter;

static void ax_destroy_http_router(void* rp) {
    AxHttpRouter* r = (AxHttpRouter*)rp;
    if (!r) return;
    for (uint64_t i = 0; i < r->count; i++) {
        free(r->methods[i]);
        free(r->paths[i]);
        free(r->bodies[i]);
        if (r->hosts[i].drop) r->hosts[i].drop(r->hosts[i].data);
    }
    if (r->owner) {
        __atomic_sub_fetch(&r->owner->live, 1, __ATOMIC_RELAXED);
        __atomic_add_fetch(&r->owner->freed, 1, __ATOMIC_RELAXED);
    }
    ax_handle_give(r, &r->jit_slot);
    free(r);
}

void* axiom_http_router_new(void) {
    AxHttpRouter* r = (AxHttpRouter*)calloc(1, sizeof(AxHttpRouter));
    if (r) {
        r->refs = 1;
        r->owner = ax_cur_mem_scope();
        ax_mem_track_alloc();
        ax_handle_keep(r, &r->jit_slot, ax_destroy_http_router);
    }
    return r;
}

// A server keeps its routes, and serves them after the program has dropped the router.
static AxHttpRouter* ax_router_retain(AxHttpRouter* r) {
    __atomic_add_fetch(&r->refs, 1, __ATOMIC_RELAXED);
    return r;
}

void axiom_http_router_drop(void* rp) {
    AxHttpRouter* r = (AxHttpRouter*)rp;
    if (!r || __atomic_sub_fetch(&r->refs, 1, __ATOMIC_ACQ_REL)) return;
    ax_destroy_http_router(r);
}

void axiom_http_router_route_method(void* rp, const char* method, const char* path, const char* body) {
    AxHttpRouter* r = (AxHttpRouter*)rp;
    if (!r || !path || !body || r->count >= 64) return;
    r->methods[r->count] = ax_strdup(method ? method : "");
    r->paths[r->count] = ax_strdup(path);
    r->bodies[r->count] = ax_strdup(body);
    r->handlers[r->count] = NULL;
    r->count++;
}

void axiom_http_router_route_fn(void* rp, const char* method, const char* path, void* fn_ptr) {
    AxHttpRouter* r = (AxHttpRouter*)rp;
    if (!r || !path || !fn_ptr || r->count >= 64) return;
    r->methods[r->count] = ax_strdup(method ? method : "");
    r->paths[r->count] = ax_strdup(path);
    r->bodies[r->count] = ax_strdup("");
    r->handlers[r->count] = (AxHttpHandlerFn)fn_ptr;
    r->count++;
}

// Takes `data`.
void axiom_http_router_route_host(
    void* rp, const char* method, const char* path,
    char* (*call)(void* data, const char* param, const char* body), void (*drop)(void* data), void* data
) {
    AxHttpRouter* r = (AxHttpRouter*)rp;
    if (!r || r->count >= 64) {
        drop(data);
        return;
    }
    r->hosts[r->count] = (AxHttpHost){ .call = call, .drop = drop, .data = data };
    axiom_http_router_route_method(r, method, path, "");
}

void axiom_http_router_route(void* rp, const char* path, const char* body) {
    axiom_http_router_route_method(rp, "", path, body);
}

typedef struct {
    const char* text;
    size_t len;
} AxSpan;

static int ax_name_char(char c) {
    return (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9') || c == '_';
}

// Whether the path has the shape of the pattern. If so, `value` is the first parameter, or with
// `name` the one whose key `name` starts with. A key ends there where a name ends, and the longest wins.
static int ax_route_match(const char* p, const char* s, const char* name, AxSpan* key, AxSpan* value) {
    while (*p && *s) {
        if (*p != ':') {
            if (*p++ != *s++) return 0;
            continue;
        }
        AxSpan k = { p + 1, strcspn(p + 1, "/") };
        AxSpan v = { s, strcspn(s, "/?") };
        if (!v.len) return 0;
        if (!name) {
            if (value && !value->text) *value = v;
        } else if (k.len > key->len && strncmp(name, k.text, k.len) == 0 && !ax_name_char(name[k.len])) {
            *key = k;
            *value = v;
        }
        p = k.text + k.len;
        s += v.len;
    }
    return !*p && (!*s || *s == '?');
}

static void ax_route_render(void* out, const char* tpl, const char* pattern, const char* path, const char* body) {
    for (;;) {
        size_t plain = strcspn(tpl, ":");
        axiom_strbuf_push_bytes(out, tpl, plain);
        tpl += plain;
        if (!*tpl) return;
        AxSpan key = { 0 }, value = { 0 };
        if (strncmp(tpl, ":body", 5) == 0 && !ax_name_char(tpl[5])) {
            axiom_strbuf_push_str(out, body);
            tpl += 5;
        } else if (ax_route_match(pattern, path, tpl + 1, &key, &value) && key.len) {
            axiom_strbuf_push_bytes(out, value.text, value.len);
            tpl += 1 + key.len;
        } else {
            axiom_strbuf_push_byte(out, ':');
            tpl++;
        }
    }
}


static uint64_t ax_deadline_us(uint64_t timeout_ms) {
    if (timeout_ms == UINT64_MAX) return UINT64_MAX;
    uint64_t now = ax_platform_timer_us();
    if (timeout_ms > (UINT64_MAX - 1 - now) / 1000) return UINT64_MAX - 1;
    return now + timeout_ms * 1000;
}

// Round up for the reactor and recheck the same deadline on every wake, including EINTR.
static int ax_remaining_ms(uint64_t deadline_us) {
    if (deadline_us == UINT64_MAX) return -1;
    uint64_t now = ax_platform_timer_us();
    if (now >= deadline_us) return 0;
    uint64_t left = (deadline_us - now - 1) / 1000 + 1;
    return left > INT_MAX ? INT_MAX : (int)left;
}

// Cancellation follows immutable parent links. Only active waits need a wakeup. The lock
// covers registration and the nonblocking write so a late wake cannot hit a reused fd.
typedef struct AxCancel {
    struct AxCancel* parent;
    uint64_t deadline_us; // Earliest deadline in the chain, fixed at creation.
    size_t refs;
    uint64_t triggered_us; // First explicit trigger, protected by ax_cancel_lock.
} AxCancel;

typedef struct AxCancelWait {
    AxCancel* scope;
    int fd;
    struct AxCancelWait *next, **link;
} AxCancelWait;

static pthread_mutex_t ax_cancel_lock = PTHREAD_MUTEX_INITIALIZER;
static AxCancelWait* ax_cancel_waits;

void* axiom_cancel_new(void) {
    AxCancel* scope = calloc(1, sizeof(*scope));
    if (!scope) return NULL;
    scope->refs = 1;
    scope->deadline_us = UINT64_MAX;
    scope->triggered_us = UINT64_MAX;
    return scope;
}

void* axiom_cancel_child(void* parent) {
    return axiom_cancel_after(parent, UINT64_MAX);
}

void* axiom_cancel_after(void* parent, uint64_t timeout_ms) {
    if (!parent) return NULL;
    AxCancel* scope = axiom_cancel_new();
    if (!scope) return NULL;
    scope->parent = parent;
    uint64_t deadline = ax_deadline_us(timeout_ms);
    scope->deadline_us = deadline < scope->parent->deadline_us ? deadline : scope->parent->deadline_us;
    pthread_mutex_lock(&ax_cancel_lock);
    scope->parent->refs++;
    pthread_mutex_unlock(&ax_cancel_lock);
    return scope;
}

void axiom_cancel_drop(void* raw) {
    AxCancel* scope = raw;
    pthread_mutex_lock(&ax_cancel_lock);
    while (scope && !--scope->refs) {
        AxCancel* parent = scope->parent;
        free(scope);
        scope = parent;
    }
    pthread_mutex_unlock(&ax_cancel_lock);
}

static int ax_cancel_triggered(AxCancel* scope) {
    pthread_mutex_lock(&ax_cancel_lock);
    while (scope && scope->triggered_us == UINT64_MAX) scope = scope->parent;
    pthread_mutex_unlock(&ax_cancel_lock);
    return scope != NULL;
}

uint64_t axiom_cancelled(void* raw) {
    AxCancel* scope = raw;
    return scope && (!ax_remaining_ms(scope->deadline_us) || ax_cancel_triggered(scope));
}

void axiom_cancel_trigger(void* raw) {
    AxCancel* scope = raw;
    if (!scope) return;
    pthread_mutex_lock(&ax_cancel_lock);
    if (scope->triggered_us == UINT64_MAX) {
        scope->triggered_us = ax_platform_timer_us();
        for (AxCancelWait* w = ax_cancel_waits; w; w = w->next) {
            AxCancel* p = w->scope;
            while (p && p != scope) p = p->parent;
            if (!p) continue;
            // A full pipe already wakes the reactor. Zero is reserved for stop.
            while (write(w->fd, "\1", 1) < 0 && errno == EINTR) {}
        }
    }
    pthread_mutex_unlock(&ax_cancel_lock);
}

static void ax_cancel_register(AxCancelWait* w) {
    pthread_mutex_lock(&ax_cancel_lock);
    w->link = &ax_cancel_waits;
    w->next = ax_cancel_waits;
    if (w->next) w->next->link = &w->next;
    ax_cancel_waits = w;
    pthread_mutex_unlock(&ax_cancel_lock);
}

static void ax_cancel_unregister(AxCancelWait* w) {
    pthread_mutex_lock(&ax_cancel_lock);
    *w->link = w->next;
    if (w->next) w->next->link = w->link;
    pthread_mutex_unlock(&ax_cancel_lock);
}

typedef struct {
    AxCancelWait wait;
    int reader;
} AxCancelWatch;

uint64_t axiom_cancel_deadline_us(void* raw) {
    AxCancel* scope = raw;
    if (!scope) return 0;
    uint64_t deadline = scope->deadline_us;
    pthread_mutex_lock(&ax_cancel_lock);
    // A nearer ancestor may have been triggered later than a more distant one.
    for (; scope; scope = scope->parent)
        if (scope->triggered_us < deadline) deadline = scope->triggered_us;
    pthread_mutex_unlock(&ax_cancel_lock);
    return deadline;
}

int axiom_cancel_remaining_ms(void* raw) {
    return ax_remaining_ms(axiom_cancel_deadline_us(raw));
}

void* axiom_cancel_watch(void* raw) {
    AxCancel* scope = raw;
    if (!scope) return NULL;
    AxCancelWatch* watch = calloc(1, sizeof(*watch));
    if (!watch) return NULL;
    int pair[2];
    if (pipe(pair) != 0) {
        free(watch);
        return NULL;
    }
    for (int i = 0; i < 2; i++) {
        if (fcntl(pair[i], F_SETFD, FD_CLOEXEC) || ax_nonblocking(pair[i])) {
            close(pair[0]);
            close(pair[1]);
            free(watch);
            return NULL;
        }
    }
    watch->reader = pair[0];
    watch->wait.fd = pair[1];
    watch->wait.scope = scope;
    pthread_mutex_lock(&ax_cancel_lock);
    scope->refs++;
    pthread_mutex_unlock(&ax_cancel_lock);
    ax_cancel_register(&watch->wait);
    // Register first so cancellation between creation and registration is observable too.
    if (ax_cancel_triggered(scope)) {
        while (write(pair[1], "\1", 1) < 0 && errno == EINTR) {}
    }
    return watch;
}

int axiom_cancel_fd(void* raw) {
    AxCancelWatch* watch = raw;
    return watch ? watch->reader : -1;
}

void axiom_cancel_unwatch(void* raw) {
    AxCancelWatch* watch = raw;
    if (!watch) return;
    ax_cancel_unregister(&watch->wait);
    close(watch->wait.fd);
    close(watch->reader);
    axiom_cancel_drop(watch->wait.scope);
    free(watch);
}

// === Keep-alive TCP byte streams, driven by the program ===
// The caller owns the loop and all protocol state. It waits for a connection with unread bytes,
// consumes what it can and replies. This code knows nothing about frames: bytes that were not
// consumed are given again, together with what the client sends next.
//
//   while ((n = axiom_tcp_wait(s))) { in = axiom_tcp_input(s); ...; axiom_tcp_reply(s, used, out); }
//
// Each wait needs one reply or hangup. One thread at a time can use a server. An input is a C string, so it ends at the first zero byte.
// The caller can tell by comparing its length with the result of `axiom_tcp_wait`.

enum {
    AX_TCP_CHUNK = 16 * 1024,
    AX_TCP_CLIENTS = 1024,
    AX_TCP_BUFFER_BYTES = 8 * 1024 * 1024,
    // Stop reading from a client that does not take its replies.
    AX_TCP_BACKLOG = 1024 * 1024,
    AX_TCP_EVENTS = 128,
    AX_TCP_FLUSH_MS = 1000,
    // An HTTP peer that moves no byte for so long is gone.
    AX_HTTP_IDLE_MS = 30 * 1000,
    // How long a refused client can go on sending before it is cut off.
    AX_HTTP_LINGER_MS = 2000,
};
enum { AX_TCP_READ = 1, AX_TCP_WRITE = 2 };

typedef struct AxTcpConn {
    int fd;
    unsigned interest;
    char* in;
    size_t in_len, in_cap;
    char* out;
    size_t out_start, out_len, out_cap;
    // Unread bytes may hold more frames, so they are given again without waiting for the client.
    uint8_t more;
    uint8_t ready;
    uint8_t eof;
    uint8_t closing;
    uint8_t dead;
    // The rest is for HTTP. A handler thread reads the input of a busy connection, so nothing touches it.
    uint8_t busy;
    // 1: the request was refused before all of it was read. Closing now would reset the connection
    // and lose the reply. 2: the reply is sent, and what still arrives is dropped.
    uint8_t linger;
    uint8_t continued;
    uint64_t deadline_ms;
    size_t scanned, head, size;  // Bytes searched for the end of the head, and the sizes once known.
    struct AxTcpConn *prev, *next, *next_ready;
} AxTcpConn;

typedef struct {
    AxTcpConn* conn;  // NULL for the listener and the wake pipe.
    int fd;
    unsigned ready;
} AxTcpEvent;

typedef struct {
    int listen_fd;
    int queue;
    int wake[2];
    uint64_t port;
    size_t clients, max_clients, max_input, max_output;
    unsigned status;
    uint8_t stop;
    uint8_t accepting;
    uint8_t handles_signals;
    uint8_t started;
    uint8_t http;
    uint64_t sweep_ms;
    struct sigaction old_int, old_term;
    AxTcpConn *conns, *current;
    AxTcpConn *ready_first, *ready_last;
} AxTcpServer;

static volatile sig_atomic_t ax_tcp_wake_fd = -1;

static void ax_tcp_on_signal(int sig) {
    (void)sig;
    int saved = errno;
    ssize_t n = write(ax_tcp_wake_fd, "", 1);
    (void)n;
    errno = saved;
}

#if defined(__APPLE__)
static int ax_tcp_watch(AxTcpServer* s, int fd, AxTcpConn* conn, unsigned was, unsigned want) {
    AxEvent changes[2];
    int n = 0;
    if ((was ^ want) & AX_TCP_READ)
        EV_SET(&changes[n++], (uintptr_t)fd, EVFILT_READ, want & AX_TCP_READ ? EV_ADD : EV_DELETE, 0, 0, conn);
    if ((was ^ want) & AX_TCP_WRITE)
        EV_SET(&changes[n++], (uintptr_t)fd, EVFILT_WRITE, want & AX_TCP_WRITE ? EV_ADD : EV_DELETE, 0, 0, conn);
    return n ? kevent(s->queue, changes, n, NULL, 0, NULL) : 0;
}

static int ax_tcp_events(AxTcpServer* s, AxTcpEvent* out, int timeout_ms) {
    AxEvent events[AX_TCP_EVENTS];
    struct timespec timeout = { timeout_ms / 1000, timeout_ms % 1000 * 1000000L };
    int n = kevent(s->queue, NULL, 0, events, AX_TCP_EVENTS, timeout_ms < 0 ? NULL : &timeout);
    for (int i = 0; i < n; i++) {
        unsigned ready = events[i].filter == EVFILT_WRITE ? AX_TCP_WRITE : AX_TCP_READ;
        out[i] = (AxTcpEvent){ events[i].udata, (int)events[i].ident, ready };
    }
    return n;
}
#elif defined(__linux__)
static int ax_tcp_watch(AxTcpServer* s, int fd, AxTcpConn* conn, unsigned was, unsigned want) {
    if (was == want) return 0;
    // The descriptor of the listener and the pipe is not in the event, only which of them it is.
    AxEvent event = { .events = (want & AX_TCP_READ ? EPOLLIN : 0u) | (want & AX_TCP_WRITE ? EPOLLOUT : 0u) };
    if (conn) event.data.ptr = conn;
    else event.data.u64 = fd == s->listen_fd ? 1 : 2;
    return epoll_ctl(s->queue, !was ? EPOLL_CTL_ADD : !want ? EPOLL_CTL_DEL : EPOLL_CTL_MOD, fd, &event);
}

static int ax_tcp_events(AxTcpServer* s, AxTcpEvent* out, int timeout_ms) {
    AxEvent events[AX_TCP_EVENTS];
    int n = epoll_wait(s->queue, events, AX_TCP_EVENTS, timeout_ms);
    for (int i = 0; i < n; i++) {
        uint64_t tag = events[i].data.u64;
        AxTcpConn* conn = tag > 2 ? events[i].data.ptr : NULL;
        unsigned ready = 0;
        // An error is found by whichever call the connection waits for.
        if (events[i].events & (EPOLLIN | EPOLLHUP | EPOLLERR)) ready |= AX_TCP_READ;
        if (events[i].events & (EPOLLOUT | EPOLLHUP | EPOLLERR)) ready |= AX_TCP_WRITE;
        out[i] = (AxTcpEvent){ conn, conn ? conn->fd : tag == 1 ? s->listen_fd : s->wake[0], ready };
    }
    return n;
}
#else
static int ax_tcp_watch(AxTcpServer* s, int fd, AxTcpConn* conn, unsigned was, unsigned want) {
    (void)s, (void)fd, (void)conn, (void)was, (void)want;
    return 0;
}

static int ax_tcp_events(AxTcpServer* s, AxTcpEvent* out, int timeout_ms) {
    size_t count = 2;
    for (AxTcpConn* c = s->conns; c; c = c->next) count++;
    struct pollfd* fds = malloc(count * sizeof(*fds));
    AxTcpConn** conns = malloc(count * sizeof(*conns));
    int found = -1;
    if (fds && conns) {
        fds[0] = (struct pollfd){ .fd = s->accepting ? s->listen_fd : -1, .events = POLLIN };
        fds[1] = (struct pollfd){ .fd = s->wake[0], .events = POLLIN };
        conns[0] = conns[1] = NULL;
        size_t i = 2;
        for (AxTcpConn* c = s->conns; c; c = c->next, i++) {
            short events = (short)((c->interest & AX_TCP_READ ? POLLIN : 0) | (c->interest & AX_TCP_WRITE ? POLLOUT : 0));
            fds[i] = (struct pollfd){ .fd = events ? c->fd : -1, .events = events };
            conns[i] = c;
        }
        found = poll(fds, (nfds_t)count, timeout_ms);
        if (found > 0) {
            found = 0;
            for (i = 0; i < count && found < AX_TCP_EVENTS; i++) {
                unsigned ready = 0;
                if (fds[i].revents & (POLLIN | POLLHUP | POLLERR)) ready |= AX_TCP_READ;
                if (fds[i].revents & (POLLOUT | POLLHUP | POLLERR)) ready |= AX_TCP_WRITE;
                if (ready) out[found++] = (AxTcpEvent){ conns[i], fds[i].fd, ready };
            }
        }
    }
    free(fds);
    free(conns);
    return found;
}
#endif

static uint64_t ax_now_ms(void) { return ax_platform_timer_us() / 1000; }

static size_t ax_tcp_unsent(const AxTcpConn* c) { return c->out_len - c->out_start; }

static void ax_tcp_free(AxTcpServer* s, AxTcpConn* c) {
    // A concurrent fork can still hold a copy of this descriptor. Then close neither signals EOF nor
    // takes it out of epoll, whose next event would name the freed connection.
    ax_tcp_watch(s, c->fd, c, c->interest, 0);
    c->interest = 0;
    shutdown(c->fd, SHUT_WR);
    // Closing with unread bytes resets the connection, and the client can lose the last replies.
    char rest[4096];
    for (int i = 0; i < 64 && recv(c->fd, rest, sizeof(rest), 0) > 0; i++) {}
    close(c->fd);
    if (c->prev) c->prev->next = c->next;
    else s->conns = c->next;
    if (c->next) c->next->prev = c->prev;
    if (c->in) ax_str_len_forget(c->in, c->in_cap);
    free(c->in);
    free(c->out);
    free(c);
    s->clients--;
    if (!s->accepting && !s->stop) {
        if (ax_tcp_watch(s, s->listen_fd, NULL, 0, AX_TCP_READ) == 0) s->accepting = 1;
        else if (!s->http) {
            s->status = AX_TCP_ERROR;
            s->stop = 1;
        }
    }
}

// Sends what the client takes now. Returns 0 if the connection is lost.
static int ax_tcp_flush(AxTcpConn* c) {
    while (ax_tcp_unsent(c)) {
        ssize_t n = ax_send_some(c->fd, c->out + c->out_start, ax_tcp_unsent(c));
        if (n < 0) return errno == EAGAIN || errno == EWOULDBLOCK;
        if (!n) return 0;
        c->out_start += (size_t)n;
    }
    c->out_start = c->out_len = 0;
    if (c->out_cap > 4 * AX_TCP_CHUNK) {
        free(c->out);
        c->out = NULL;
        c->out_cap = 0;
    }
    return 1;
}

static int ax_tcp_queue(AxTcpConn* c, const char* bytes, size_t n, size_t limit) {
    if (n > limit - ax_tcp_unsent(c)) return 0;
    if (c->out_start) {
        memmove(c->out, c->out + c->out_start, ax_tcp_unsent(c));
        c->out_len -= c->out_start;
        c->out_start = 0;
    }
    if (c->out_len + n > c->out_cap) {
        size_t cap = c->out_cap ? c->out_cap : AX_TCP_CHUNK;
        while (cap < c->out_len + n && cap <= limit / 2) cap *= 2;
        if (cap < c->out_len + n || cap > limit) cap = limit;
        char* grown = realloc(c->out, cap);
        if (!grown) return 0;
        c->out = grown;
        c->out_cap = cap;
    }
    memcpy(c->out + c->out_len, bytes, n);
    c->out_len += n;
    return 1;
}

static void ax_tcp_receive(AxTcpServer* s, AxTcpConn* c) {
    if (c->linger == 2) {
        char rest[4096];
        ssize_t n = recv(c->fd, rest, sizeof(rest), 0);
        if (n == 0 || (n < 0 && errno != EAGAIN && errno != EWOULDBLOCK && errno != EINTR)) c->dead = 1;
        return;
    }
    // Keep room for the terminator.
    if (c->in_len + 1 >= c->in_cap) {
        size_t cap = c->in_cap ? c->in_cap * 2 : AX_TCP_CHUNK;
        if (cap > s->max_input + 1) cap = s->max_input + 1;
        if (c->in) ax_str_len_forget(c->in, c->in_cap);
        char* grown = realloc(c->in, cap);
        if (!grown) {
            c->dead = 1;
            return;
        }
        c->in = grown;
        c->in_cap = cap;
    }
    // Read little at a time, however large the buffer is. What follows a large request then stays
    // small, and the other clients do not wait for it.
    size_t room = c->in_cap - c->in_len - 1;
    ssize_t n = recv(c->fd, c->in + c->in_len, room < AX_TCP_CHUNK ? room : AX_TCP_CHUNK - 1, 0);
    if (n > 0) {
        ax_str_len_forget(c->in, c->in_cap);
        c->in_len += (size_t)n;
        c->in[c->in_len] = '\0';
        c->more = 1;
    } else if (n == 0) {
        c->eof = 1;
        // A request that ends too early gets an answer.
        if (s->http && c->in_len) c->more = 1;
    } else if (errno != EAGAIN && errno != EWOULDBLOCK && errno != EINTR) {
        c->dead = 1;
    }
}

// Decides what the connection does next, after any change to it. It can be gone afterwards.
static void ax_tcp_settle(AxTcpServer* s, AxTcpConn* c) {
    if (c->eof && !c->more) c->closing = 1;
    int sent = c->closing && !ax_tcp_unsent(c);
    if (!c->busy && (c->dead || (sent && (!c->linger || c->eof)))) {
        ax_tcp_free(s, c);
        return;
    }
    if (sent && c->linger == 1) {
        shutdown(c->fd, SHUT_WR);
        c->linger = 2;
        c->deadline_ms = ax_now_ms() + AX_HTTP_LINGER_MS;
    }
    // A byte stream handles another frame only after its preceding reply has drained.
    int full = ax_tcp_unsent(c) >= (s->http ? AX_TCP_BACKLOG : 1);
    unsigned want = ax_tcp_unsent(c) ? AX_TCP_WRITE : 0;
    if (c->linger == 2 || (!c->closing && !c->eof && !full)) want |= AX_TCP_READ;
    if (c->busy) want = 0;
    if (ax_tcp_watch(s, c->fd, c, c->interest, want) != 0) {
        // Nothing would wake the connection again.
        if (c->busy) c->dead = 1;
        else {
            if (!s->http) s->status = AX_TCP_ERROR;
            ax_tcp_free(s, c);
        }
        return;
    }
    c->interest = want;
    if (c->more && !c->closing && !full && !c->ready) {
        c->ready = 1;
        c->next_ready = NULL;
        if (s->ready_last) s->ready_last->next_ready = c;
        else s->ready_first = c;
        s->ready_last = c;
    }
}

static void ax_tcp_accept(AxTcpServer* s) {
    // Bound a turn even if new clients arrive faster than we can accept them.
    for (int i = 0; i < AX_TCP_EVENTS; i++) {
        if (s->clients >= s->max_clients) break;
        int fd = accept(s->listen_fd, NULL, NULL);
        if (fd < 0) {
            if (errno == EINTR || errno == ECONNABORTED) continue;
            if (errno == EAGAIN || errno == EWOULDBLOCK) return;
            // Without a free descriptor the listener stays readable. Wait until a client leaves, or
            // for a moment if none can.
            if (!s->conns && !s->http) s->status = AX_TCP_ERROR;
            else if (!s->conns) poll(NULL, 0, 10);
            else if (ax_tcp_watch(s, s->listen_fd, NULL, AX_TCP_READ, 0) == 0) s->accepting = 0;
            return;
        }
        fd = ax_socket(fd);
        if (fd < 0) continue;
        int yes = 1;
        setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &yes, sizeof(yes));
        AxTcpConn* c = calloc(1, sizeof(*c));
        if (!c || ax_tcp_watch(s, fd, c, 0, AX_TCP_READ) != 0) {
            free(c);
            close(fd);
            continue;
        }
        c->fd = fd;
        c->deadline_ms = ax_now_ms() + AX_HTTP_IDLE_MS;
        c->interest = AX_TCP_READ;
        c->next = s->conns;
        if (s->conns) s->conns->prev = c;
        s->conns = c;
        s->clients++;
    }
    if (s->clients == s->max_clients) {
        if (ax_tcp_watch(s, s->listen_fd, NULL, AX_TCP_READ, 0) == 0) s->accepting = 0;
        else s->status = AX_TCP_ERROR;
    }
}

// Listens on the loopback address. Port 0 takes a free one. Returns NULL if that is not possible.
static AxTcpServer* ax_tcp_open(uint64_t port) {
    if (port > 65535) return NULL;
    AxTcpServer* s = calloc(1, sizeof(*s));
    if (!s) return NULL;
    // HTTP enforces its own protocol limits.
    s->max_clients = s->max_output = SIZE_MAX;
    s->max_input = SIZE_MAX - 1;
    s->queue = s->wake[0] = s->wake[1] = -1;
    s->listen_fd = ax_socket(socket(AF_INET, SOCK_STREAM, 0));
    int yes = 1;
    struct sockaddr_in addr = { .sin_family = AF_INET, .sin_port = htons((uint16_t)port) };
    addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    socklen_t size = sizeof(addr);
    if (s->listen_fd < 0 || setsockopt(s->listen_fd, SOL_SOCKET, SO_REUSEADDR, &yes, sizeof(yes)) != 0
        || bind(s->listen_fd, (struct sockaddr*)&addr, sizeof(addr)) != 0 || listen(s->listen_fd, 511) != 0
        || getsockname(s->listen_fd, (struct sockaddr*)&addr, &size) != 0
        || pipe(s->wake) != 0) goto fail;
    s->port = ntohs(addr.sin_port);
    for (int i = 0; i < 2; i++) {
        if (fcntl(s->wake[i], F_SETFD, FD_CLOEXEC) != 0 || ax_nonblocking(s->wake[i]) != 0) goto fail;
    }
#ifdef AX_EVENT_QUEUE
    s->queue = ax_cloexec(ax_queue_open());
    if (s->queue < 0) goto fail;
#endif
    if (ax_tcp_watch(s, s->listen_fd, NULL, 0, AX_TCP_READ) != 0
        || ax_tcp_watch(s, s->wake[0], NULL, 0, AX_TCP_READ) != 0) goto fail;
    s->accepting = 1;
    return s;
fail:
    axiom_tcp_close(s);
    return NULL;
}

void* axiom_tcp_listen(uint64_t port) {
    AxTcpServer* s = ax_tcp_open(port);
    if (!s) return NULL;
    s->max_clients = AX_TCP_CLIENTS;
    s->max_input = s->max_output = AX_TCP_BUFFER_BYTES;
    // The first server of a native process ends on Ctrl-C. A second signal has its usual effect.
    // Another program must not replace the signal handlers of the process that runs it.
    if (!ax_io_can_end() && ax_tcp_wake_fd < 0) {
        ax_tcp_wake_fd = s->wake[1];
        s->handles_signals = 1;
        struct sigaction action = { .sa_handler = ax_tcp_on_signal, .sa_flags = (int)SA_RESETHAND };
        sigemptyset(&action.sa_mask);
        sigaction(SIGINT, &action, &s->old_int);
        sigaction(SIGTERM, &action, &s->old_term);
    }
    return s;
}

// The port, or 0 if the server does not listen.
uint64_t axiom_tcp_port(void* sp) {
    return sp ? ((AxTcpServer*)sp)->port : 0;
}

uint64_t axiom_tcp_limits(void* sp, uint64_t clients, uint64_t input, uint64_t output) {
    AxTcpServer* s = sp;
    if (!s) return 0;
    if (s->started || s->stop || !clients || !input || !output ||
        clients > SIZE_MAX || input >= SIZE_MAX / 2 || output > SIZE_MAX) {
        s->status = AX_TCP_ERROR;
        return 0;
    }
    s->max_clients = (size_t)clients;
    s->max_input = (size_t)input;
    s->max_output = (size_t)output;
    s->status = AX_TCP_OK;
    return 1;
}

uint64_t axiom_tcp_status(void* sp) {
    return sp ? ((AxTcpServer*)sp)->status : AX_TCP_ERROR;
}

static AxTcpConn* ax_tcp_next(AxTcpServer* s) {
    AxTcpConn* c = s->ready_first;
    if (!c) return NULL;
    s->ready_first = c->next_ready;
    if (!s->ready_first) s->ready_last = NULL;
    c->ready = 0;
    return c;
}

// Waits until something happens and handles it. Returns 0 if the server cannot go on.
static int ax_tcp_step(AxTcpServer* s, int timeout_ms) {
    // Each event names its connection, so none is freed before the last one is handled.
    AxTcpEvent events[AX_TCP_EVENTS];
    int n = ax_tcp_events(s, events, timeout_ms);
    if (n < 0 && errno != EINTR) return 0;
    uint64_t now = s->http ? ax_now_ms() : 0;
    for (int i = 0; i < n; i++) {
        AxTcpConn* c = events[i].conn;
        if (!c) {
            char wakes[16];
            ssize_t got;
            if (events[i].fd == s->listen_fd) ax_tcp_accept(s);
            // A zero ends the server. Any other byte only wakes it.
            else while ((got = read(s->wake[0], wakes, sizeof(wakes))) > 0)
                if (memchr(wakes, 0, (size_t)got)) s->stop = 1;
            continue;
        }
        if (c->busy) continue;
        if (!c->linger) c->deadline_ms = now + AX_HTTP_IDLE_MS;
        if ((events[i].ready & AX_TCP_WRITE) && !ax_tcp_flush(c)) {
            c->dead = 1;
            if (s->stop) s->status = AX_TCP_ERROR;
        }
        if ((events[i].ready & AX_TCP_READ) && (c->interest & AX_TCP_READ) && !c->dead) ax_tcp_receive(s, c);
    }
    for (int i = 0; i < n; i++) {
        AxTcpConn* c = events[i].conn;
        for (int j = 0; c && j < i; j++) {
            if (events[j].conn == c) c = NULL;
        }
        if (c) ax_tcp_settle(s, c);
    }
    if (s->http && now >= s->sweep_ms) {
        s->sweep_ms = now + 1000;
        for (AxTcpConn *c = s->conns, *next; c; c = next) {
            next = c->next;
            if (!c->busy && !c->ready && now >= c->deadline_ms) ax_tcp_free(s, c);
        }
        // Another part of the program may have closed a descriptor.
        if (!s->accepting && !s->stop && ax_tcp_watch(s, s->listen_fd, NULL, 0, AX_TCP_READ) == 0) s->accepting = 1;
    }
    return 1;
}

static uint64_t ax_tcp_wait(AxTcpServer* s, AxCancel* scope, uint64_t timeout_ms) {
    if (!s) return 0;
    if (s->current) {
        s->status = AX_TCP_ERROR;
        return 0;
    }
    uint64_t deadline = ax_deadline_us(timeout_ms);
    // Decide before sleeping so a late wake cannot turn an earlier timeout into cancellation.
    int cancel_first = scope && scope->deadline_us <= deadline;
    if (cancel_first) deadline = scope->deadline_us;
    if (!s->started) {
        // Whoever started the program may read the port from a pipe.
        s->started = 1;
        fflush(stdout);
    }
    AxCancelWait wait = { .scope = scope, .fd = s->wake[1] };
    if (scope) ax_cancel_register(&wait);
    s->status = AX_TCP_OK;
    int polled = 0;
    ax_ws_enter_blocking();
    while (s->status == AX_TCP_OK) {
        int remaining = ax_remaining_ms(deadline);
        if (s->stop) s->status = AX_TCP_STOPPED;
        else if ((cancel_first && !remaining) || (scope && ax_cancel_triggered(scope))) s->status = AX_TCP_CANCELLED;
        else if ((s->current = ax_tcp_next(s))) break;
        else if (!remaining && polled) s->status = AX_TCP_TIMEOUT;
        else {
            if (!ax_tcp_step(s, remaining)) s->status = AX_TCP_ERROR;
            polled = 1;
        }
    }
    ax_ws_leave_blocking();
    if (scope) ax_cancel_unregister(&wait);
    return s->current ? s->current->in_len : 0;
}

uint64_t axiom_tcp_wait_for(void* sp, void* scope, uint64_t timeout_ms) {
    AxTcpServer* s = sp;
    if (!scope) {
        if (s) s->status = AX_TCP_ERROR;
        return 0;
    }
    return ax_tcp_wait(s, scope, timeout_ms);
}

uint64_t axiom_tcp_wait(void* sp) {
    return ax_tcp_wait(sp, NULL, UINT64_MAX);
}

// The unread bytes of the current connection, until the next call with this server.
const char* axiom_tcp_input(void* sp) {
    AxTcpServer* s = sp;
    return s && s->current ? s->current->in : "";
}

// Consumes `used` bytes of the current connection and sends `reply`. The rest of the input is given
// again right away if anything was consumed, and otherwise when more arrives.
void axiom_tcp_reply(void* sp, uint64_t used, const char* reply) {
    AxTcpServer* s = sp;
    AxTcpConn* c = s ? s->current : NULL;
    if (!c) {
        if (s) s->status = AX_TCP_ERROR;
        return;
    }
    s->current = NULL;
    // The reply can borrow all or part of the input, which consumption moves or shrinks.
    size_t n = reply ? strnlen(reply, s->max_output == SIZE_MAX ? SIZE_MAX : s->max_output + 1) : 0;
    s->status = AX_TCP_OK;
    if ((!used && !c->closing && c->in_len == s->max_input) || n > s->max_output) {
        s->status = AX_TCP_LIMIT;
    } else if (n && (!ax_tcp_queue(c, reply, n, s->max_output) || !ax_tcp_flush(c))) {
        s->status = AX_TCP_ERROR;
    }
    if (s->status != AX_TCP_OK) {
        ax_tcp_free(s, c);
        return;
    }
    if (used > c->in_len) used = c->in_len;
    if (used) {
        ax_str_len_forget(c->in, c->in_cap);
        c->in_len -= used;
        memmove(c->in, c->in + used, c->in_len + 1);
        if (c->in_cap > AX_TCP_CHUNK && c->in_len < AX_TCP_CHUNK) {
            char* smaller = realloc(c->in, AX_TCP_CHUNK);
            if (smaller) {
                c->in = smaller;
                c->in_cap = AX_TCP_CHUNK;
            }
        }
    }
    c->more = used && c->in_len;
    ax_tcp_settle(s, c);
}

// Sends a last reply to the current connection and closes it.
void axiom_tcp_hangup(void* sp, const char* reply) {
    AxTcpServer* s = sp;
    if (!s || !s->current) return;
    s->current->closing = 1;
    axiom_tcp_reply(s, 0, reply);
}

static void ax_tcp_stop_accepting(AxTcpServer* s) {
    s->stop = 1;
    if (s->accepting) ax_tcp_watch(s, s->listen_fd, NULL, AX_TCP_READ, 0);
    s->accepting = 0;
    if (s->listen_fd >= 0) close(s->listen_fd);
    s->listen_fd = -1;
    s->port = 0;
    s->ready_first = s->ready_last = s->current = NULL;
}

// Drain writes on the same reactor, with one deadline shared by all peers.
uint64_t axiom_tcp_shutdown(void* sp, uint64_t timeout_ms) {
    AxTcpServer* s = sp;
    if (!s) return 0;
    uint64_t deadline = ax_deadline_us(timeout_ms);
    ax_tcp_stop_accepting(s);
    if (s->handles_signals) {
        sigaction(SIGINT, &s->old_int, NULL);
        sigaction(SIGTERM, &s->old_term, NULL);
        ax_tcp_wake_fd = -1;
        s->handles_signals = 0;
    }
    s->status = AX_TCP_STOPPED;
    s->http = 0; // No HTTP jobs remain and the drain deadline replaces idle timeouts.
    for (AxTcpConn *c = s->conns, *next; c; c = next) {
        next = c->next;
        c->ready = c->linger = 0;
        c->closing = 1;
        ax_tcp_settle(s, c);
    }
    ax_ws_enter_blocking();
    while (s->conns) {
        int remaining = ax_remaining_ms(deadline);
        if (!remaining) {
            s->status = AX_TCP_TIMEOUT;
            break;
        }
        if (!ax_tcp_step(s, remaining)) {
            s->status = AX_TCP_ERROR;
            break;
        }
    }
    ax_ws_leave_blocking();
    while (s->conns) ax_tcp_free(s, s->conns);
    return s->status == AX_TCP_STOPPED;
}

void axiom_tcp_close(void* sp) {
    AxTcpServer* s = sp;
    if (!s) return;
    axiom_tcp_shutdown(s, AX_TCP_FLUSH_MS);
    if (s->queue >= 0) close(s->queue);
    if (s->wake[0] >= 0) close(s->wake[0]);
    if (s->wake[1] >= 0) close(s->wake[1]);
    free(s);
}

// === HTTP servers ===
// One thread per server reads requests and writes replies, on the connections above. It hands a
// request on when all of it is there, so a slow client costs a descriptor and no thread.
// `serve_async` calls handlers on that thread, and `serve` on others.
//
// A server in a native program runs until the process ends. Another one ends with its program:
// ax_http_stop joins all its threads, and then the code and the memory of the program can go away.

enum {
    AX_HTTP_LINE = 8 * 1024,
    AX_HTTP_HEAD = 64 * 1024,
    AX_HTTP_BODY = 16 * 1024 * 1024,
    AX_HTTP_WORKERS = 256,
};

typedef struct AxHttpJob {
    AxTcpConn* conn;
    AxHttpHandlerFn handler;
    AxHttpHost host;
    char* param;
    const char* body;
    char* reply;  // NULL if the handler failed.
    struct AxHttpJob* next;
} AxHttpJob;

typedef struct {
    AxServer server;
    AxMemScope* scope;
    AxTcpServer* tcp;
    AxHttpRouter* router;
    char* fixed;  // Without a router, the reply to every request.
    int concurrent;
    pthread_t loop;
    size_t busy;  // Requests that a handler has. Only the loop uses it.

    pthread_mutex_t lock;
    pthread_cond_t work;
    AxHttpJob *first, *last, *done;
    size_t queued, idle, workers;
    int ending;
    pthread_t threads[AX_HTTP_WORKERS];
} AxHttpServer;

static int ax_http_token_char(char c) { return ax_name_char(c) || (c && strchr("!#$%&'*+-.^`|~", c)); }

// Looks from `*scanned` on for the empty line that ends a head. Then `*head` is the size of the head.
// Returns 0 if a line is broken.
static int ax_http_find_head(const char* in, size_t len, size_t* scanned, size_t* head) {
    for (; *scanned < len && !*head; ++*scanned) {
        size_t i = *scanned;
        if (!in[i]) return 0;
        if (in[i] != '\n') continue;
        if (i == 0 || in[i - 1] != '\r') return 0;
        if (i > 1 && in[i - 2] == '\n') *head = i + 1;
    }
    return 1;
}

typedef struct {
    size_t length;
    int has_length, coded, expects;
    int chunked;  // `coded`, and in no other way.
} AxHttpFields;

// Reads the lines after the first one, up to the empty line that `ax_http_find_head` found. Returns 0
// if one of them is broken.
static int ax_http_read_fields(const char* line, AxHttpFields* f) {
    *f = (AxHttpFields){ 0 };
    for (const char* end; strncmp(line, "\r\n", 2) != 0; line = end + 2) {
        end = strstr(line, "\r\n");
        size_t name = 0;
        while (ax_http_token_char(line[name])) name++;
        if (!name || line[name] != ':') return 0;
        const char *value = line + name + 1, *value_end = end;
        while (*value == ' ' || *value == '\t') value++;
        while (value_end > value && (value_end[-1] == ' ' || value_end[-1] == '\t')) value_end--;
        if (name == 14 && strncasecmp(line, "Content-Length", name) == 0) {
            size_t n = 0;
            if (value == value_end) return 0;
            for (; value < value_end; value++) {
                if (*value < '0' || *value > '9') return 0;
                // Larger ones are all the same: too large.
                if (n <= AX_HTTP_BODY) n = n * 10 + (size_t)(*value - '0');
            }
            if (f->has_length && n != f->length) return 0;
            f->has_length = 1;
            f->length = n;
        } else if (name == 17 && strncasecmp(line, "Transfer-Encoding", name) == 0) {
            f->chunked = !f->coded && value_end - value == 7 && strncasecmp(value, "chunked", 7) == 0;
            f->coded = 1;
        } else if (name == 6 && strncasecmp(line, "Expect", name) == 0) {
            f->expects = value_end - value == 12 && strncasecmp(value, "100-continue", 12) == 0;
        }
    }
    return !(f->coded && f->has_length);
}

// Reads the head, which is complete and has no zero byte. Returns the status if it is refused.
static const char* ax_http_parse_head(AxTcpConn* c) {
    static const char bad[] = "400 Bad Request";
    char* method_end = c->in + strcspn(c->in, " ");
    char* target = method_end + 1;
    char* target_end = target + strcspn(target, " \t\r");
    if (*target != '/' && *target != '*' && strncasecmp(target, "http", 4) != 0) return bad;
    if (strncmp(target_end, " HTTP/1.", 8) != 0 || target_end[8] < '0' || target_end[8] > '9'
        || strncmp(target_end + 9, "\r\n", 2) != 0) return bad;

    AxHttpFields f;
    if (!ax_http_read_fields(target_end + 11, &f)) return bad;
    if (f.coded) return "501 Not Implemented";
    if (f.length > AX_HTTP_BODY) return "413 Content Too Large";
    *method_end = *target_end = '\0';
    c->size = c->head + f.length;
    c->continued = !f.expects;
    return NULL;
}

// Looks at the unread bytes of a connection. Returns "200 OK" when a whole request is there, NULL
// when more has to arrive, and otherwise the status that refuses it.
static const char* ax_http_parse(AxTcpConn* c) {
    static const char bad[] = "400 Bad Request";
    char* in = c->in;
    if (!c->head) {
        // Something that is not HTTP may never send the end of a line.
        size_t method = 0;
        while (method < c->in_len && ax_http_token_char(in[method])) method++;
        if (method > 32 || (method < c->in_len && (!method || in[method] != ' '))) return bad;
        if (!ax_http_find_head(in, c->in_len, &c->scanned, &c->head)) return bad;
        size_t line = c->in_len < AX_HTTP_LINE ? c->in_len : AX_HTTP_LINE;
        if (line == AX_HTTP_LINE && !memchr(in, '\n', line)) return "414 URI Too Long";
        if ((c->head ? c->head : c->in_len) > AX_HTTP_HEAD) return "431 Request Header Fields Too Large";
        if (!c->head) return NULL;
        const char* refused = ax_http_parse_head(c);
        if (refused) return refused;
    }
    if (c->in_len < c->size) return NULL;
    // A handler gets a C string, and would see only a part of this body.
    if (memchr(in + c->head, 0, c->size - c->head)) return bad;
    in[c->size] = '\0';
    return "200 OK";
}

// Sends the reply and closes the connection, which can be gone afterwards.
static void ax_http_answer(AxTcpServer* s, AxTcpConn* c, const char* status, const char* body, size_t size) {
    char head[256];
    int n = snprintf(
        head, sizeof(head),
        "HTTP/1.1 %s\r\nContent-Type: text/plain\r\nContent-Length: %zu\r\nConnection: close\r\n\r\n",
        status, size
    );
    if (!ax_tcp_queue(c, head, (size_t)n, SIZE_MAX) || !ax_tcp_queue(c, body, size, SIZE_MAX)
        || !ax_tcp_flush(c)) c->dead = 1;
    c->closing = 1;
    c->deadline_ms = ax_now_ms() + AX_HTTP_IDLE_MS;
    ax_tcp_settle(s, c);
}

static void ax_http_handle(void* raw) {
    AxHttpJob* job = raw;
    if (job->host.call) {
        job->reply = job->host.call(job->host.data, job->param, job->body);
        return;
    }
    const char* reply = job->handler(job->param, job->body);
    // It can be in memory that the next handler on this thread uses.
    job->reply = ax_strdup(reply ? reply : "");
}

static void ax_http_finish(AxHttpServer* h, AxHttpJob* job) {
    AxTcpConn* c = job->conn;
    c->busy = 0;
    h->busy--;
    if (job->reply) ax_http_answer(h->tcp, c, "200 OK", job->reply, strlen(job->reply));
    else ax_http_answer(h->tcp, c, "500 Internal Server Error", "", 0);
    free(job->reply);
    free(job->param);
    free(job);
}

static void ax_http_collect(AxHttpServer* h) {
    pthread_mutex_lock(&h->lock);
    AxHttpJob* job = h->done;
    h->done = NULL;
    pthread_mutex_unlock(&h->lock);
    for (AxHttpJob* next; job; job = next) {
        next = job->next;
        ax_http_finish(h, job);
    }
}

static void* ax_http_worker(void* raw) {
    _Alignas(16) char signal_stack[AX_SIGNAL_STACK];
    ax_signal_stack(signal_stack);
    AxHttpServer* h = raw;
    pthread_mutex_lock(&h->lock);
    for (;;) {
        while (!h->first && !h->ending) {
            h->idle++;
            pthread_cond_wait(&h->work, &h->lock);
            h->idle--;
        }
        AxHttpJob* job = h->first;
        if (!job) break;
        h->first = job->next;
        h->queued--;
        pthread_mutex_unlock(&h->lock);
        ax_call_handler(h->scope, ax_http_handle, job);
        pthread_mutex_lock(&h->lock);
        job->next = h->done;
        h->done = job;
        // One byte until the loop looks, so the pipe is never full.
        if (!job->next) {
            ssize_t n = write(h->tcp->wake[1], "\1", 1);
            (void)n;
        }
    }
    pthread_mutex_unlock(&h->lock);
    return NULL;
}

static int ax_http_enqueue(AxHttpServer* h, AxHttpJob* job) {
    pthread_mutex_lock(&h->lock);
    // Handlers can wait for each other, so a request does not wait for one of them to end.
    if (h->queued >= h->idle && h->workers < AX_HTTP_WORKERS
        && ax_thread_start(&h->threads[h->workers], 0, ax_http_worker, h) == 0) h->workers++;
    int taken = h->workers > 0;
    if (taken) {
        if (h->first) h->last->next = job;
        else h->first = job;
        h->last = job;
        h->queued++;
        pthread_cond_signal(&h->work);
    }
    pthread_mutex_unlock(&h->lock);
    return taken;
}

static void ax_http_route(AxHttpServer* h, AxTcpConn* c) {
    const char* method = c->in;
    const char* path = method + strlen(method) + 1;
    const char* body = c->in + c->head;
    AxHttpRouter* r = h->router;
    uint64_t i = 0;
    while (r && i < r->count && ((r->methods[i][0] && strcmp(r->methods[i], method) != 0)
                                 || !ax_route_match(r->paths[i], path, NULL, NULL, NULL))) i++;
    if (!r) {
        ax_http_answer(h->tcp, c, "200 OK", h->fixed, strlen(h->fixed));
    } else if (i == r->count) {
        ax_http_answer(h->tcp, c, "404 Not Found", "Not Found", 9);
    } else if (r->handlers[i] || r->hosts[i].call) {
        AxSpan param = { 0 };
        ax_route_match(r->paths[i], path, NULL, NULL, &param);
        AxHttpJob* job = calloc(1, sizeof(*job));
        char* text = malloc(param.len + 1);
        if (!job || !text) {
            free(job);
            free(text);
            ax_http_answer(h->tcp, c, "500 Internal Server Error", "", 0);
            return;
        }
        if (param.len) memcpy(text, param.text, param.len);
        text[param.len] = '\0';
        *job = (AxHttpJob){
            .conn = c, .handler = r->handlers[i], .host = r->hosts[i], .param = text, .body = body
        };
        c->busy = 1;
        h->busy++;
        if (h->concurrent && ax_http_enqueue(h, job)) {
            ax_tcp_settle(h->tcp, c);
        } else {
            ax_call_handler(h->scope, ax_http_handle, job);
            ax_http_finish(h, job);
        }
    } else {
        void* page = axiom_strbuf_new();
        ax_route_render(page, r->bodies[i], r->paths[i], path, body);
        ax_http_answer(h->tcp, c, "200 OK", axiom_strbuf_borrow_str(page), axiom_strbuf_len(page));
        axiom_strbuf_drop(page);
    }
}

static void ax_http_request(AxHttpServer* h, AxTcpConn* c) {
    c->more = 0;
    const char* status = ax_http_parse(c);
    if (!status && c->eof) status = "400 Bad Request";
    if (!status) {
        static const char go_on[] = "HTTP/1.1 100 Continue\r\n\r\n";
        if (c->head && !c->continued) {
            c->continued = 1;
            if (!ax_tcp_queue(c, go_on, sizeof(go_on) - 1, SIZE_MAX) || !ax_tcp_flush(c)) c->dead = 1;
        }
        ax_tcp_settle(h->tcp, c);
    } else if (strcmp(status, "200 OK") == 0) {
        ax_http_route(h, c);
    } else {
        c->linger = 1;
        ax_http_answer(h->tcp, c, status, status + 4, strlen(status + 4));
    }
}

static void ax_http_free(AxHttpServer* h) {
    if (h->tcp) axiom_tcp_close(h->tcp);
    axiom_http_router_drop(h->router);
    free(h->fixed);
    pthread_cond_destroy(&h->work);
    pthread_mutex_destroy(&h->lock);
    free(h);
}

static void* ax_http_loop(void* raw) {
    _Alignas(16) char signal_stack[AX_SIGNAL_STACK];
    ax_signal_stack(signal_stack);
    AxHttpServer* h = raw;
    AxTcpServer* s = h->tcp;
    while (!s->stop) {
        AxTcpConn* c = ax_tcp_next(s);
        if (c) {
            ax_http_request(h, c);
            continue;
        }
        if (!ax_tcp_step(s, s->conns ? 1000 : -1)) break;
        ax_http_collect(h);
    }

    // Take no more requests, and drop the connections that no handler works for. One that waits for a
    // reply of this server sees its connection close.
    ax_tcp_stop_accepting(s);
    for (AxTcpConn *c = s->conns, *next; c; c = next) {
        next = c->next;
        c->ready = 0;
        if (c->busy) continue;
        c->closing = 1;
        c->linger = 0;
        ax_tcp_settle(s, c);
    }
    while (h->busy && ax_tcp_step(s, 1000)) ax_http_collect(h);
    pthread_mutex_lock(&h->lock);
    h->ending = 1;
    pthread_cond_broadcast(&h->work);
    pthread_mutex_unlock(&h->lock);
    for (size_t i = 0; i < h->workers; i++) pthread_join(h->threads[i], NULL);
    ax_http_collect(h);
    ax_net_server_stopped(h->scope);
    return NULL;
}

static void ax_http_stop(AxServer* server) {
    AxHttpServer* h = (AxHttpServer*)server;
    ssize_t n = write(h->tcp->wake[1], "", 1);
    (void)n;
    pthread_join(h->loop, NULL);
    ax_http_free(h);
}

// Returns the port, or 0 if the server could not start.
static uint64_t ax_http_start(AxHttpRouter* router, const char* fixed, uint64_t port, int concurrent) {
    AxHttpServer* h = calloc(1, sizeof(*h));
    if (!h) return 0;
    pthread_mutex_init(&h->lock, NULL);
    pthread_cond_init(&h->work, NULL);
    h->server.stop = ax_http_stop;
    h->scope = ax_cur_mem_scope();
    h->concurrent = concurrent;
    if (router) h->router = ax_router_retain(router);
    else h->fixed = ax_strdup(fixed);
    h->tcp = ax_tcp_open(port);
    if (h->tcp && (router || h->fixed)) {
        h->tcp->http = 1;
        port = h->tcp->port;
        ax_net_server_started(h->scope);
        if (ax_thread_start(&h->loop, 0, ax_http_loop, h) == 0) {
            ax_server_own(&h->server);
            return port;
        }
        ax_net_server_stopped(h->scope);
    }
    ax_http_free(h);
    return 0;
}

uint64_t ax_real_net_http_serve_bg(void* ctx, uint64_t port, const char* body) {
    (void)ctx;
    return ax_http_start(NULL, body ? body : "", port, 0);
}

uint64_t axiom_http_router_serve(void* router, uint64_t port) {
    return router ? ax_http_start(router, NULL, port, 1) : 0;
}

uint64_t axiom_http_router_serve_async(void* router, uint64_t port) {
    return router ? ax_http_start(router, NULL, port, 0) : 0;
}

// === HTTP client ===
// A request that fails gives "", and one line on stderr says why. The line has no query, because that
// can hold a secret. Only a reply that is there from the first byte to the last is one.

static __thread uint64_t tl_http_idle_ms = AX_HTTP_IDLE_MS;

// For tests of the runtime. It holds for the requests of this thread.
void axiom_net_set_client_idle_ms(uint64_t ms) { tl_http_idle_ms = ms ? ms : AX_HTTP_IDLE_MS; }

typedef struct {
    int fd;
    int ended;      // The program ends, and nobody wants the reply any more.
    char why[160];  // Empty until the request has failed.

    char* in;       // A zero follows the bytes that are here.
    size_t len, cap;
    size_t scanned;
    size_t head;    // 0 until the whole head is here.
    size_t extra;   // Bytes of other heads before it, and of what the chunks have besides their data.
    int cut;        // The server took only a part of the request.
    AxHttpFields fields;
    // The body is from `head` to `end`. In a chunked one the bytes after that are still coded.
    size_t end;
    int last_chunk;
} AxHttpCall;

__attribute__((format(printf, 2, 3)))
static int ax_http_fail(AxHttpCall* c, const char* format, ...) {
    va_list args;
    va_start(args, format);
    vsnprintf(c->why, sizeof(c->why), format, args);
    va_end(args);
    return 0;
}

static int ax_http_fail_part(AxHttpCall* c, const char* reason) {
    static const char part[] = "the reply is not complete";
    size_t got = c->end - c->head;
    if (!c->head) return ax_http_fail(c, "%s: got %zu bytes and not the end of its head%s", part, c->len, reason);
    if (c->fields.has_length)
        return ax_http_fail(c, "%s: got %zu of %zu bytes%s", part, got, c->fields.length, reason);
    if (c->fields.coded) return ax_http_fail(c, "%s: got %zu bytes and not the last chunk%s", part, got, reason);
    return ax_http_fail(c, "%s: got %zu bytes%s", part, got, reason);
}

static int ax_http_fail_size(AxHttpCall* c) {
    return ax_http_fail(c, "the reply is too large: more than %d MiB", AX_HTTP_BODY / (1024 * 1024));
}

static int ax_http_fail_extra(AxHttpCall* c) {
    return ax_http_fail(c, "the reply is too large: more than %d KiB besides its body", AX_HTTP_HEAD / 1024);
}

// "connection refused", as part of a sentence.
static const char* ax_http_error(int error, char* text, size_t size) {
    snprintf(text, size, "%s", strerror(error));
    if (text[0] >= 'A' && text[0] <= 'Z') text[0] = (char)(text[0] - 'A' + 'a');
    return text;
}

// Waits until the socket is ready. Otherwise it returns 0, and the request is over.
static int ax_http_wait(AxHttpCall* c, short events) {
    struct pollfd p = { .fd = c->fd, .events = events };
    // Round elapsed time once. Rounding both timestamps down can end a
    // multi-poll wait almost a millisecond before the configured timeout.
    const uint64_t start_us = ax_platform_timer_us();
    int n = 0;
    ax_ws_enter_blocking();
    while (!(c->ended = ax_io_ended())) {
        uint64_t elapsed_ms = (ax_platform_timer_us() - start_us) / 1000;
        if (elapsed_ms >= tl_http_idle_ms) break;
        uint64_t remaining = tl_http_idle_ms - elapsed_ms;
        int left = remaining > INT_MAX ? INT_MAX : (int)remaining;
        n = poll(&p, 1, ax_io_can_end() && left > 50 ? 50 : left);
        if (n > 0 || (n < 0 && errno != EINTR)) break;
    }
    ax_ws_leave_blocking();
    if (n > 0) return 1;
    if (c->ended) return 0;
    return ax_http_fail(c, "no byte for %g s", (double)tl_http_idle_ms / 1000);
}

static int ax_http_connect(AxHttpCall* c, const char* host, uint64_t port) {
    char text[96];
    int error = EADDRNOTAVAIL;
    if (port && port <= 65535) {
        c->fd = ax_socket(socket(AF_INET, SOCK_STREAM, 0));
        struct sockaddr_in addr = { .sin_family = AF_INET, .sin_port = htons((uint16_t)port) };
        if (inet_pton(AF_INET, host, &addr.sin_addr) != 1) addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
        if (c->fd >= 0 && connect(c->fd, (struct sockaddr*)&addr, sizeof(addr)) == 0) return 1;
        error = errno;
        socklen_t size = sizeof(error);
        if (c->fd >= 0 && (error == EINPROGRESS || error == EINTR)) {
            if (!ax_http_wait(c, POLLOUT)) {
                if (!c->ended) ax_http_fail(c, "cannot connect: no answer for %g s", (double)tl_http_idle_ms / 1000);
                return 0;
            }
            if (getsockopt(c->fd, SOL_SOCKET, SO_ERROR, &error, &size) != 0) error = errno;
            if (!error) return 1;
        }
    }
    return ax_http_fail(c, "cannot connect: %s", ax_http_error(error, text, sizeof(text)));
}

// A server can refuse a request before it has read all of it, and then the reply says why. So a
// connection that takes no more bytes is not a failure yet.
static int ax_http_send(AxHttpCall* c, const char* bytes, size_t n) {
    while (n) {
        ssize_t sent = ax_send_some(c->fd, bytes, n);
        if (sent < 0) {
            if (errno != EAGAIN && errno != EWOULDBLOCK) return c->cut = 1;
            if (!ax_http_wait(c, POLLOUT)) return 0;
            continue;
        }
        bytes += sent;
        n -= (size_t)sent;
    }
    return 1;
}

// Finds the end of the head and reads it. Returns whether the reply can go on.
static int ax_http_read_head(AxHttpCall* c) {
    static const char broken[] = "the reply is not complete: its head is broken";
    for (;;) {
        if (!ax_http_find_head(c->in, c->len, &c->scanned, &c->head)) return ax_http_fail(c, broken);
        if (c->extra + (c->head ? c->head : c->len) > AX_HTTP_HEAD) return ax_http_fail_extra(c);
        if (!c->head) return 1;
        const char *line = c->in, *status = line + 9;
        if (strncmp(line, "HTTP/1.", 7) != 0 || line[7] < '0' || line[7] > '9' || line[8] != ' '
            || strspn(status, "0123456789") != 3 || (status[3] != ' ' && status[3] != '\r')
            || !ax_http_read_fields(strchr(status, '\n') + 1, &c->fields)) return ax_http_fail(c, broken);
        if (*status != '1') {
            c->end = c->head;
            if (strncmp(status, "204", 3) == 0 || strncmp(status, "304", 3) == 0)
                c->fields = (AxHttpFields){ .has_length = 1 };
            if (c->fields.coded && !c->fields.chunked)
                return ax_http_fail(c, "the reply has a transfer encoding that is not chunked");
            return c->fields.length <= AX_HTTP_BODY || ax_http_fail_size(c);
        }
        // Before the reply there can be others that only say that it will come. Nobody asked for 101.
        if (strncmp(status, "101", 3) == 0) return ax_http_fail(c, broken);
        c->extra += c->head;
        c->len -= c->head;
        memmove(c->in, c->in + c->head, c->len + 1);
        c->head = c->scanned = 0;
        c->fields = (AxHttpFields){ 0 };
    }
}

// Moves the bytes of the chunks that are here to the end of the body. Returns 1 after the last chunk.
static int ax_http_read_chunks(AxHttpCall* c) {
    static const char broken[] = "the reply is not complete: a chunk is broken";
    size_t next = c->end;
    int done = 0;
    while (!done) {
        const char* line = c->in + next;
        const char* line_end = memchr(line, '\n', c->len - next);
        size_t here = line_end ? (size_t)(line_end + 1 - line) : c->len - next;
        if (here > AX_HTTP_LINE) return ax_http_fail(c, broken);
        if (!line_end) break;
        if (here < 2 || line_end[-1] != '\r') return ax_http_fail(c, broken);
        size_t size = 0, digits = 0;
        if (c->last_chunk) {
            done = here == 2;
        } else {
            digits = strspn(line, "0123456789abcdefABCDEF");
            for (size_t i = 0; i < digits && size <= AX_HTTP_BODY; i++) {
                size = size * 16 + (size_t)(line[i] <= '9' ? line[i] - '0' : (line[i] | 32) - 'a' + 10);
            }
            // The line has the size, or the size and an extension.
            if (!digits || (digits + 2 != here && (!line[digits] || !strchr(" \t;", line[digits]))))
                return ax_http_fail(c, broken);
            if (size > AX_HTTP_BODY - (c->end - c->head)) return ax_http_fail_size(c);
            if (size) {
                if (c->len - next - here < size + 2) break;
                if (memcmp(line + here + size, "\r\n", 2) != 0) return ax_http_fail(c, broken);
                memmove(c->in + c->end, line + here, size);
                c->end += size;
                next += size + 2;
            } else {
                c->last_chunk = 1;
            }
        }
        next += here;
        c->extra += here - 2 - (digits < 16 ? digits : 16);
        if (c->extra > AX_HTTP_HEAD) return ax_http_fail_extra(c);
    }
    memmove(c->in + c->end, c->in + next, c->len - next + 1);
    c->len -= next - c->end;
    return done;
}

// Looks at the bytes that are here. Returns whether the reply is complete.
static int ax_http_read(AxHttpCall* c) {
    if (!c->head && (!ax_http_read_head(c) || !c->head)) return 0;
    if (c->fields.coded) return ax_http_read_chunks(c);
    c->end = c->len;
    if (c->fields.has_length && c->end - c->head > c->fields.length) c->end = c->head + c->fields.length;
    if (c->end - c->head > AX_HTTP_BODY) return ax_http_fail_size(c);
    return c->fields.has_length && c->end - c->head == c->fields.length;
}

static int ax_http_receive(AxHttpCall* c) {
    for (;;) {
        if (c->cap - c->len <= AX_TCP_CHUNK) {
            size_t cap = c->cap ? c->cap * 2 : 2 * AX_TCP_CHUNK;
            char* in = realloc(c->in, cap);
            if (!in) return ax_http_fail(c, "no memory for the reply");
            c->in = in;
            c->cap = cap;
        }
        ssize_t n = recv(c->fd, c->in + c->len, AX_TCP_CHUNK, 0);
        if (n > 0) {
            c->len += (size_t)n;
            c->in[c->len] = '\0';
            if (ax_http_read(c)) return 1;
            if (c->why[0]) return 0;
        } else if (n == 0) {
            // Without a length the reply ends with the connection, unless that was reset. Linux tells
            // only the first call that comes, and that can be the one that sends.
            if (c->head && !c->fields.has_length && !c->fields.coded && !c->cut) return 1;
            return ax_http_fail_part(c, c->cut ? ", and the server did not take the whole request" : "");
        } else if (errno == EAGAIN || errno == EWOULDBLOCK) {
            if (!ax_http_wait(c, POLLIN)) return 0;
        } else if (errno != EINTR) {
            char text[64] = ", ";
            ax_http_error(errno, text + 2, sizeof(text) - 2);
            return ax_http_fail_part(c, text);
        }
    }
}

// Prints a host or a path without what can be a secret: the query, and in `http://user:key@host/` what
// is before the `@`. A character that could end the line is a `?`.
static void ax_http_print(const char* s) {
    const char* end = s + strcspn(s, "?#");
    for (const char* p = s; *s != '/' && p < end; p++) {
        if (*p == '@') s = p + 1;
    }
    for (; s < end; s++) fputc((unsigned char)*s < 32 || *s == 127 ? '?' : *s, stderr);
}

static const char* ax_http_fetch(const char* method, const char* host, uint64_t port, const char* path,
                                 const char* length, const char* body) {
    static const char format[] = "%s %s HTTP/1.1\r\nHost: %s\r\n%sConnection: close\r\n\r\n";
    if (!host || !path) return "";
    AxHttpCall c = { .fd = -1 };
    // One piece, because some small servers expect a request from a single read.
    int fits = snprintf(NULL, 0, format, method, path, host, length);
    size_t head = fits < 0 ? 0 : (size_t)fits, size = head + strlen(body);
    char* request = fits < 0 ? NULL : malloc(size + 1);
    char* reply = NULL;
    if (request) {
        snprintf(request, head + 1, format, method, path, host, length);
        memcpy(request + head, body, size - head);
        if (ax_http_connect(&c, host, port) && ax_http_send(&c, request, size) && ax_http_receive(&c)) {
            // The program gets a C string, and would see only a part of this body.
            if (memchr(c.in + c.head, 0, c.end - c.head)) {
                ax_http_fail(&c, "the reply has a zero byte");
            } else {
                c.in[c.end] = '\0';
                reply = ax_strdup(c.in + c.head);
                if (!reply) ax_http_fail(&c, "no memory for the reply");
            }
        }
    } else {
        ax_http_fail(&c, "no memory for the request");
    }
    if (c.fd >= 0) close(c.fd);
    free(request);
    free(c.in);
    if (ax_jit_has_fault()) {
        free(reply);
        ax_jit_propagate_fault();
    }
    if (reply) return reply;
    if (c.why[0]) {
        flockfile(stderr);
        fprintf(stderr, "Net.http_%s ", strcmp(method, "GET") == 0 ? "get" : "post");
        ax_http_print(host);
        fprintf(stderr, ":%llu%s", (unsigned long long)port, *path == '/' ? "" : "/");
        ax_http_print(path);
        fprintf(stderr, ": %s\n", c.why);
        funlockfile(stderr);
    }
    return "";
}

const char* ax_real_net_http_get(void* ctx, const char* host, uint64_t port, const char* path) {
    (void)ctx;
    return ax_http_fetch("GET", host, port, path, "", "");
}

const char* ax_real_net_http_post(void* ctx, const char* host, uint64_t port, const char* path, const char* body) {
    (void)ctx;
    char length[48];
    snprintf(length, sizeof(length), "Content-Length: %zu\r\n", strlen(body ? body : ""));
    return ax_http_fetch("POST", host, port, path, length, body ? body : "");
}
