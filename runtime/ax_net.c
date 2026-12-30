// Axiom Runtime: Net.http_* client, TCP byte streams and HTTP servers on kqueue/epoll
#include "axiom_core.h"
#include "axiom_events.h"
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <poll.h>
#include <pthread.h>
#include <signal.h>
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

// Returns 0 if there is nothing to wait for any more.
static int ax_socket_wait(int fd, short events) {
    struct pollfd p = { .fd = fd, .events = events };
    int n = 0;
    ax_ws_enter_blocking();
    while (n <= 0 && !ax_jit_io_ended()) {
        n = poll(&p, 1, ax_jit_run() ? 50 : -1);
        if (n < 0 && errno != EINTR) break;
    }
    ax_ws_leave_blocking();
    return n > 0;
}

static int ax_send_all(int fd, const char* bytes, size_t n) {
    while (n) {
        ssize_t sent = ax_send_some(fd, bytes, n);
        if (sent < 0) {
            if ((errno == EAGAIN || errno == EWOULDBLOCK) && ax_socket_wait(fd, POLLOUT)) continue;
            return 0;
        }
        bytes += sent;
        n -= (size_t)sent;
    }
    return 1;
}

static int ax_connect(const char* host, uint64_t port) {
    int fd = ax_socket(socket(AF_INET, SOCK_STREAM, 0));
    if (fd < 0) return -1;
    struct sockaddr_in addr = { .sin_family = AF_INET, .sin_port = htons((uint16_t)port) };
    if (inet_pton(AF_INET, host, &addr.sin_addr) != 1) {
        addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    }
    if (connect(fd, (struct sockaddr*)&addr, sizeof(addr)) == 0) return fd;
    int error = errno;
    socklen_t size = sizeof(error);
    if ((error == EINPROGRESS || error == EINTR) && ax_socket_wait(fd, POLLOUT)
        && getsockopt(fd, SOL_SOCKET, SO_ERROR, &error, &size) == 0 && error == 0) return fd;
    close(fd);
    return -1;
}

static const char* ax_http_fetch(const char* method, const char* host, uint64_t port, const char* path,
                                 const char* length, const char* body) {
    static const char format[] = "%s %s HTTP/1.1\r\nHost: %s\r\n%sConnection: close\r\n\r\n";
    if (!host || !path || port == 0 || port > 65535) return "";
    int head = snprintf(NULL, 0, format, method, path, host, length);
    if (head < 0) return "";
    // One piece, because some small servers expect a request from a single read.
    size_t size = (size_t)head + strlen(body);
    char* req = malloc(size + 1);
    if (!req) return "";
    snprintf(req, (size_t)head + 1, format, method, path, host, length);
    memcpy(req + head, body, size - (size_t)head);
    int fd = ax_connect(host, port);
    // A server can refuse a request before it has read all of it. The reply says why.
    if (fd >= 0) ax_send_all(fd, req, size);
    free(req);
    if (fd < 0) {
        ax_jit_propagate_fault();
        return "";
    }
    size_t cap = 4096, len = 0;
    char* buf = malloc(cap);
    while (buf) {
        if (len + 1024 >= cap) {
            char* grown = realloc(buf, cap *= 2);
            if (!grown) {
                free(buf);
                buf = NULL;
                break;
            }
            buf = grown;
        }
        ssize_t n = recv(fd, buf + len, cap - len - 1, 0);
        if (n > 0) len += (size_t)n;
        else if (n == 0) break;
        else if (errno == EINTR) continue;
        else if ((errno != EAGAIN && errno != EWOULDBLOCK) || !ax_socket_wait(fd, POLLIN)) break;
    }
    close(fd);
    if (ax_jit_has_fault()) {
        free(buf);
        ax_jit_propagate_fault();
    }
    if (!buf) return "";
    buf[len] = '\0';
    const char* sep = strstr(buf, "\r\n\r\n");
    if (sep) {
        char* out = ax_strdup(sep + 4);
        free(buf);
        return out ? out : "";
    }
    return buf;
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

// === HttpRouter: the routes ===
typedef const char* (*AxHttpHandlerFn)(const char* param, const char* body);

typedef struct {
    char* methods[64];
    char* paths[64];
    char* bodies[64];
    AxHttpHandlerFn handlers[64];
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
    // Stop reading from a client that does not take its replies.
    AX_TCP_BACKLOG = 1024 * 1024,
    AX_TCP_EVENTS = 128,
    AX_TCP_FLUSH_MS = 1000,
    // An HTTP client that moves no byte for so long is gone.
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
    AxJitServer jit;
    int listen_fd;
    int queue;
    int wake[2];
    uint64_t port;
    uint8_t stop;
    uint8_t accepting;
    uint8_t handles_signals;
    uint8_t flushed_stdout;
    uint8_t http;
    uint8_t jit_owned;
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
    if (!s->accepting && !s->stop && ax_tcp_watch(s, s->listen_fd, NULL, 0, AX_TCP_READ) == 0) s->accepting = 1;
}

// Sends what the client takes now. Returns 0 if the connection is lost.
static int ax_tcp_flush(AxTcpConn* c) {
    while (ax_tcp_unsent(c)) {
        ssize_t n = ax_send_some(c->fd, c->out + c->out_start, ax_tcp_unsent(c));
        if (n < 0) return errno == EAGAIN || errno == EWOULDBLOCK;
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

static int ax_tcp_queue(AxTcpConn* c, const char* bytes, size_t n) {
    if (c->out_start) {
        memmove(c->out, c->out + c->out_start, ax_tcp_unsent(c));
        c->out_len -= c->out_start;
        c->out_start = 0;
    }
    if (c->out_len + n > c->out_cap) {
        size_t cap = c->out_cap ? c->out_cap : AX_TCP_CHUNK;
        while (cap < c->out_len + n) cap *= 2;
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
    int full = ax_tcp_unsent(c) >= AX_TCP_BACKLOG;
    unsigned want = ax_tcp_unsent(c) ? AX_TCP_WRITE : 0;
    if (c->linger == 2 || (!c->closing && !c->eof && !full)) want |= AX_TCP_READ;
    if (c->busy) want = 0;
    if (ax_tcp_watch(s, c->fd, c, c->interest, want) != 0) {
        // Nothing would wake the connection again.
        if (c->busy) c->dead = 1;
        else ax_tcp_free(s, c);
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
    for (;;) {
        int fd = accept(s->listen_fd, NULL, NULL);
        if (fd < 0) {
            if (errno == EINTR || errno == ECONNABORTED) continue;
            if (errno == EAGAIN || errno == EWOULDBLOCK) return;
            // Without a free descriptor the listener stays readable. Wait until a client leaves, or
            // for a moment if none can.
            if (!s->conns) poll(NULL, 0, 10);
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
    }
}

void axiom_tcp_close(void* sp);

// Listens on the loopback address. Port 0 takes a free one. Returns NULL if that is not possible.
static AxTcpServer* ax_tcp_open(uint64_t port) {
    if (port > 65535) return NULL;
    AxTcpServer* s = calloc(1, sizeof(*s));
    if (!s) return NULL;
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

static void ax_tcp_jit_stop(AxJitServer* jit) {
    AxTcpServer* s = (AxTcpServer*)jit;
    s->jit_owned = 0;
    axiom_tcp_close(s);
}

void* axiom_tcp_listen(uint64_t port) {
    AxTcpServer* s = ax_tcp_open(port);
    if (!s) return NULL;
    // The first server of a native process ends on Ctrl-C. A second signal has its usual effect.
    // A JIT invocation must not replace the host process's signal handlers.
    if (!ax_jit_run() && ax_tcp_wake_fd < 0) {
        ax_tcp_wake_fd = s->wake[1];
        s->handles_signals = 1;
        struct sigaction action = { .sa_handler = ax_tcp_on_signal, .sa_flags = (int)SA_RESETHAND };
        sigemptyset(&action.sa_mask);
        sigaction(SIGINT, &action, &s->old_int);
        sigaction(SIGTERM, &action, &s->old_term);
    }
    if (ax_jit_run()) {
        s->jit.stop = ax_tcp_jit_stop;
        s->jit_owned = 1;
        ax_jit_own(&s->jit);
    }
    return s;
}

// The port, or 0 if the server does not listen.
uint64_t axiom_tcp_port(void* sp) {
    return sp ? ((AxTcpServer*)sp)->port : 0;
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
static int ax_tcp_step(AxTcpServer* s) {
    // Each event names its connection, so none is freed before the last one is handled.
    AxTcpEvent events[AX_TCP_EVENTS];
    int n = ax_tcp_events(s, events, s->http && s->conns ? 1000 : -1);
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
        if ((events[i].ready & AX_TCP_WRITE) && !ax_tcp_flush(c)) c->dead = 1;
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

// Waits for a connection with unread bytes and makes it the current one. Returns how many bytes
// there are, or 0 when a signal ended the server.
uint64_t axiom_tcp_wait(void* sp) {
    AxTcpServer* s = sp;
    if (!s) return 0;
    if (!s->flushed_stdout) {
        // Whoever started the program may read the port from a pipe.
        s->flushed_stdout = 1;
        fflush(stdout);
    }
    AxTcpConn* c;
    ax_ws_enter_blocking();
    while (!(c = ax_tcp_next(s)) && !s->stop && ax_tcp_step(s)) {}
    ax_ws_leave_blocking();
    if (!c) return 0;
    s->current = c;
    return c->in_len;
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
    if (!c) return;
    s->current = NULL;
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
    size_t n = reply ? strlen(reply) : 0;
    if (n && (!ax_tcp_queue(c, reply, n) || !ax_tcp_flush(c))) c->dead = 1;
    ax_tcp_settle(s, c);
}

// Sends a last reply to the current connection and closes it.
void axiom_tcp_hangup(void* sp, const char* reply) {
    AxTcpServer* s = sp;
    if (!s || !s->current) return;
    s->current->closing = 1;
    axiom_tcp_reply(s, 0, reply);
}

// Gives all clients the same moment to take their replies. One that does not read delays the end,
// and not what the others get.
static void ax_tcp_flush_all(AxTcpServer* s) {
    size_t count = 0;
    for (AxTcpConn* c = s->conns; c; c = c->next) count++;
    struct pollfd* fds = malloc((count ? count : 1) * sizeof(*fds));
    uint64_t deadline = ax_now_ms() + AX_TCP_FLUSH_MS;
    for (;;) {
        nfds_t left = 0;
        for (AxTcpConn *c = s->conns, *next; c; c = next) {
            next = c->next;
            if (c->dead || !ax_tcp_flush(c) || !ax_tcp_unsent(c)) ax_tcp_free(s, c);
            else if (fds) fds[left++] = (struct pollfd){ .fd = c->fd, .events = POLLOUT };
        }
        uint64_t now = ax_now_ms();
        if (!left || now >= deadline) break;
        if (poll(fds, left, (int)(deadline - now)) < 0 && errno != EINTR) break;
    }
    free(fds);
}

// Closes all connections and frees the server.
void axiom_tcp_close(void* sp) {
    AxTcpServer* s = sp;
    if (!s) return;
    s->stop = 1;
    if (s->handles_signals) {
        sigaction(SIGINT, &s->old_int, NULL);
        sigaction(SIGTERM, &s->old_term, NULL);
        ax_tcp_wake_fd = -1;
    }
    ax_tcp_flush_all(s);
    while (s->conns) ax_tcp_free(s, s->conns);
    if (s->queue >= 0) close(s->queue);
    if (s->wake[0] >= 0) close(s->wake[0]);
    if (s->wake[1] >= 0) close(s->wake[1]);
    if (s->listen_fd >= 0) close(s->listen_fd);
    if (s->jit_owned) {
        s->jit_owned = 0;
        ax_jit_disown(&s->jit);
    }
    free(s);
}

// === HTTP servers ===
// One thread per server reads requests and writes replies, on the connections above. It hands a
// request on when all of it is there, so a slow client costs a descriptor and no thread.
// `serve_async` calls handlers on that thread, and `serve` on others.
//
// A server in a native program runs until the process ends. One that JIT code started ends with its
// invocation: ax_http_stop joins all its threads, and then the code can be unmapped.

enum {
    AX_HTTP_LINE = 8 * 1024,
    AX_HTTP_HEAD = 64 * 1024,
    AX_HTTP_BODY = 16 * 1024 * 1024,
    AX_HTTP_WORKERS = 256,
};

typedef struct AxHttpJob {
    AxTcpConn* conn;
    AxHttpHandlerFn handler;
    char* param;
    const char* body;
    char* reply;  // NULL if the handler failed.
    struct AxHttpJob* next;
} AxHttpJob;

typedef struct {
    AxJitServer jit;
    void* run;
    AxMemScope* scope;
    AxTcpServer* tcp;
    AxHttpRouter* router;
    char* fixed;  // Without a router, the reply to every request.
    uint8_t server_counted;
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

// Reads the head, which is complete and has no zero byte. Returns the status if it is refused.
static const char* ax_http_parse_head(AxTcpConn* c) {
    static const char bad[] = "400 Bad Request";
    char* method_end = c->in + strcspn(c->in, " ");
    char* target = method_end + 1;
    char* target_end = target + strcspn(target, " \t\r");
    if (*target != '/' && *target != '*' && strncasecmp(target, "http", 4) != 0) return bad;
    if (strncmp(target_end, " HTTP/1.", 8) != 0 || target_end[8] < '0' || target_end[8] > '9'
        || strncmp(target_end + 9, "\r\n", 2) != 0) return bad;

    int has_length = 0, coded = 0, expects = 0;
    size_t length = 0;
    for (char *line = target_end + 11, *end; strncmp(line, "\r\n", 2) != 0; line = end + 2) {
        end = strstr(line, "\r\n");
        size_t name = 0;
        while (ax_http_token_char(line[name])) name++;
        if (!name || line[name] != ':') return bad;
        char *value = line + name + 1, *value_end = end;
        while (*value == ' ' || *value == '\t') value++;
        while (value_end > value && (value_end[-1] == ' ' || value_end[-1] == '\t')) value_end--;
        if (name == 14 && strncasecmp(line, "Content-Length", name) == 0) {
            size_t n = 0;
            if (value == value_end) return bad;
            for (; value < value_end; value++) {
                if (*value < '0' || *value > '9') return bad;
                // Larger ones are all the same: too large.
                if (n <= AX_HTTP_BODY) n = n * 10 + (size_t)(*value - '0');
            }
            if (has_length && n != length) return bad;
            has_length = 1;
            length = n;
        } else if (name == 17 && strncasecmp(line, "Transfer-Encoding", name) == 0) {
            coded = 1;
        } else if (name == 6 && strncasecmp(line, "Expect", name) == 0) {
            expects = value_end - value == 12 && strncasecmp(value, "100-continue", 12) == 0;
        }
    }
    if (coded) return has_length ? bad : "501 Not Implemented";
    if (length > AX_HTTP_BODY) return "413 Content Too Large";
    *method_end = *target_end = '\0';
    c->size = c->head + length;
    c->continued = !expects;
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
        for (; c->scanned < c->in_len && !c->head; c->scanned++) {
            size_t i = c->scanned;
            if (!in[i]) return bad;
            if (in[i] != '\n') continue;
            if (in[i - 1] != '\r') return bad;
            if (in[i - 2] == '\n') c->head = i + 1;
        }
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
    if (!ax_tcp_queue(c, head, (size_t)n) || !ax_tcp_queue(c, body, size) || !ax_tcp_flush(c)) c->dead = 1;
    c->closing = 1;
    c->deadline_ms = ax_now_ms() + AX_HTTP_IDLE_MS;
    ax_tcp_settle(s, c);
}

static void ax_http_handle(void* raw) {
    AxHttpJob* job = raw;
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
        && pthread_create(&h->threads[h->workers], NULL, ax_http_worker, h) == 0) h->workers++;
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
    } else if (r->handlers[i]) {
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
        *job = (AxHttpJob){ .conn = c, .handler = r->handlers[i], .param = text, .body = body };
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
            if (!ax_tcp_queue(c, go_on, sizeof(go_on) - 1) || !ax_tcp_flush(c)) c->dead = 1;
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
    if (h->server_counted) {
        h->server_counted = 0;
        ax_net_server_stopped(h->scope);
    }
    if (h->tcp) axiom_tcp_close(h->tcp);
    axiom_http_router_drop(h->router);
    free(h->fixed);
    pthread_cond_destroy(&h->work);
    pthread_mutex_destroy(&h->lock);
    free(h);
}

static void* ax_http_loop(void* raw) {
    AxHttpServer* h = raw;
    AxTcpServer* s = h->tcp;
    while (!s->stop) {
        AxTcpConn* c = ax_tcp_next(s);
        if (c) {
            ax_http_request(h, c);
            continue;
        }
        if (!ax_tcp_step(s)) break;
        ax_http_collect(h);
    }

    // Take no more requests, and drop the connections that no handler works for. One that waits for a
    // reply of this server sees its connection close.
    s->stop = 1;
    if (s->accepting) ax_tcp_watch(s, s->listen_fd, NULL, AX_TCP_READ, 0);
    s->accepting = 0;
    close(s->listen_fd);
    s->listen_fd = -1;
    s->ready_first = s->ready_last = NULL;
    for (AxTcpConn *c = s->conns, *next; c; c = next) {
        next = c->next;
        c->ready = 0;
        if (c->busy) continue;
        c->closing = 1;
        c->linger = 0;
        ax_tcp_settle(s, c);
    }
    while (h->busy && ax_tcp_step(s)) ax_http_collect(h);
    pthread_mutex_lock(&h->lock);
    h->ending = 1;
    pthread_cond_broadcast(&h->work);
    pthread_mutex_unlock(&h->lock);
    for (size_t i = 0; i < h->workers; i++) pthread_join(h->threads[i], NULL);
    ax_http_collect(h);
    if (!h->run) ax_http_free(h);
    return NULL;
}

static void ax_http_stop(AxJitServer* jit) {
    AxHttpServer* h = (AxHttpServer*)jit;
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
    h->jit.stop = ax_http_stop;
    h->run = ax_jit_run();
    h->scope = ax_cur_mem_scope();
    h->concurrent = concurrent;
    if (router) h->router = ax_router_retain(router);
    else h->fixed = ax_strdup(fixed);
    h->tcp = ax_tcp_open(port);
    pthread_t loop;
    if (h->tcp && (router || h->fixed)) {
        h->tcp->http = 1;
        port = h->tcp->port;
        void* run = h->run;
        h->server_counted = 1;
        ax_net_server_started(h->scope);
        if (pthread_create(&loop, NULL, ax_http_loop, h) == 0) {
            // Without an invocation nobody joins the thread, and it can free the server at any time.
            if (!run) {
                pthread_detach(loop);
            } else {
                h->loop = loop;
                ax_jit_own(&h->jit);
            }
            return port;
        }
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
