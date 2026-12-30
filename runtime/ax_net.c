// Axiom Runtime: Concurrent POSIX HttpRouter, Net.http_post & kqueue/epoll Async Reactor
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
#include <sys/socket.h>
#include <unistd.h>

// A long-lived solver may be started while a loopback request is in flight.
static int ax_http_fd(int fd) {
    if (fd >= 0 && fcntl(fd, F_SETFD, FD_CLOEXEC) < 0) {
        close(fd);
        return -1;
    }
    return fd;
}

static void ax_http_reply(int fd, const char* hdr, size_t hlen, const char* body, size_t blen) {
    (void)send(fd, hdr, hlen, 0);
    (void)send(fd, body, blen, 0);
    // Signal EOF even if a concurrent fork still holds a copy of this descriptor.
    shutdown(fd, SHUT_WR);
}

typedef struct {
    int listen_fd;
    char* body;
    uint64_t max_reqs;
} AxHttpSrvArg;

static void* ax_http_srv_loop(void* raw) {
    AxHttpSrvArg* a = (AxHttpSrvArg*)raw;
    size_t blen = strlen(a->body);
    char hdr[256];
    int hlen = snprintf(
        hdr, sizeof(hdr),
        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: %zu\r\nConnection: close\r\n\r\n",
        blen
    );
    for (uint64_t handled = 0; handled < a->max_reqs; handled++) {
        int cfd = ax_http_fd(accept(a->listen_fd, NULL, NULL));
        if (cfd < 0) break;
        char req_buf[1024];
        ssize_t _rd = recv(cfd, req_buf, sizeof(req_buf) - 1, 0);
        (void)_rd;
        ax_http_reply(cfd, hdr, (size_t)hlen, a->body, blen);
        close(cfd);
    }
    close(a->listen_fd);
    free(a->body);
    free(a);
    return NULL;
}

uint64_t ax_real_net_http_serve_bg(void* ctx, uint64_t port, const char* body) {
    (void)ctx;
    int fd = ax_http_fd(socket(AF_INET, SOCK_STREAM, 0));
    if (fd < 0) return 0;
    int yes = 1;
    setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &yes, sizeof(yes));
    struct sockaddr_in addr;
    memset(&addr, 0, sizeof(addr));
    addr.sin_family = AF_INET;
    addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    addr.sin_port = htons((uint16_t)port);
    if (bind(fd, (struct sockaddr*)&addr, sizeof(addr)) != 0 || listen(fd, 64) != 0) {
        close(fd);
        return 0;
    }
    socklen_t alen = sizeof(addr);
    if (getsockname(fd, (struct sockaddr*)&addr, &alen) != 0) {
        close(fd);
        return 0;
    }
    uint64_t bound_port = (uint64_t)ntohs(addr.sin_port);
    AxHttpSrvArg* a = (AxHttpSrvArg*)malloc(sizeof(AxHttpSrvArg));
    a->listen_fd = fd;
    a->body = ax_strdup(body ? body : "");
    a->max_reqs = 64;
    pthread_t th;
    pthread_attr_t attr;
    pthread_attr_init(&attr);
    pthread_attr_setdetachstate(&attr, PTHREAD_CREATE_DETACHED);
    pthread_create(&th, &attr, ax_http_srv_loop, a);
    pthread_attr_destroy(&attr);
    return bound_port;
}

const char* ax_real_net_http_get(void* ctx, const char* host, uint64_t port, const char* path) {
    (void)ctx;
    if (!host || !path || port == 0) return "";
    int fd = ax_http_fd(socket(AF_INET, SOCK_STREAM, 0));
    if (fd < 0) return "";
    struct sockaddr_in addr;
    memset(&addr, 0, sizeof(addr));
    addr.sin_family = AF_INET;
    addr.sin_port = htons((uint16_t)port);
    if (inet_pton(AF_INET, host, &addr.sin_addr) != 1) {
        addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    }
    if (connect(fd, (struct sockaddr*)&addr, sizeof(addr)) != 0) {
        close(fd);
        return "";
    }
    char req[512];
    int rlen = snprintf(
        req, sizeof(req),
        "GET %s HTTP/1.1\r\nHost: %s\r\nConnection: close\r\n\r\n",
        path, host
    );
    ssize_t _ws = send(fd, req, (size_t)rlen, 0);
    (void)_ws;
    size_t cap = 4096, len = 0;
    char* buf = (char*)malloc(cap);
    if (!buf) { close(fd); return ""; }
    for (;;) {
        if (len + 1024 >= cap) {
            cap *= 2;
            buf = (char*)realloc(buf, cap);
            if (!buf) { close(fd); return ""; }
        }
        ssize_t n = recv(fd, buf + len, cap - len - 1, 0);
        if (n <= 0) break;
        len += (size_t)n;
    }
    close(fd);
    buf[len] = '\0';
    const char* sep = strstr(buf, "\r\n\r\n");
    if (sep) {
        char* body = ax_strdup(sep + 4);
        free(buf);
        return body ? body : "";
    }
    return buf;
}


// === v1.9 Concurrent Parameterized POSIX Socket `HttpRouter` & `Net.http_post` ===
typedef const char* (*AxHttpHandlerFn)(const char* param, const char* body);

typedef struct {
    char* methods[64];
    char* paths[64];
    char* bodies[64];
    AxHttpHandlerFn handlers[64];
    uint64_t count;
    uint64_t refs;
    AxMemScope* owner;
} AxHttpRouter;

void* axiom_http_router_new(void) {
    AxHttpRouter* r = (AxHttpRouter*)calloc(1, sizeof(AxHttpRouter));
    if (r) {
        r->refs = 1;
        r->owner = ax_cur_mem_scope();
        ax_mem_track_alloc();
    }
    return r;
}

// Detached listeners and their workers can outlive the Axiom caller.
static AxHttpRouter* ax_router_retain(AxHttpRouter* r) {
    __atomic_add_fetch(&r->refs, 1, __ATOMIC_RELAXED);
    return r;
}

void axiom_http_router_drop(void* rp) {
    AxHttpRouter* r = (AxHttpRouter*)rp;
    if (!r || __atomic_sub_fetch(&r->refs, 1, __ATOMIC_ACQ_REL)) return;
    for (uint64_t i = 0; i < r->count; i++) {
        free(r->methods[i]);
        free(r->paths[i]);
        free(r->bodies[i]);
    }
    if (r->owner) {
        __atomic_sub_fetch(&r->owner->live, 1, __ATOMIC_RELAXED);
        __atomic_add_fetch(&r->owner->freed, 1, __ATOMIC_RELAXED);
    }
    free(r);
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

static int ax_match_route_params(
    const char* pattern,
    const char* path,
    char param_keys[4][32],
    char param_vals[4][128],
    int* out_count
) {
    *out_count = 0;
    const char* p = pattern;
    const char* s = path;
    while (*p && *s) {
        if (*p == ':') {
            p++;
            int ki = 0;
            char kbuf[32];
            while (*p && *p != '/' && ki < 31) kbuf[ki++] = *p++;
            kbuf[ki] = '\0';
            int vi = 0;
            char vbuf[128];
            while (*s && *s != '/' && *s != '?' && vi < 127) vbuf[vi++] = *s++;
            vbuf[vi] = '\0';
            if (vi == 0) return 0;
            if (*out_count < 4) {
                memcpy(param_keys[*out_count], kbuf, (size_t)ki + 1);
                memcpy(param_vals[*out_count], vbuf, (size_t)vi + 1);
                (*out_count)++;
            }
        } else {
            if (*p != *s) return 0;
            p++;
            s++;
        }
    }
    return (*p == '\0' && (*s == '\0' || *s == '?')) ? 1 : 0;
}

static void ax_render_route_body(
    const char* tpl,
    char param_keys[4][32],
    char param_vals[4][128],
    int pcount,
    const char* req_body,
    char* out_buf,
    size_t out_cap
) {
    size_t oi = 0;
    for (size_t i = 0; tpl[i] && oi + 1 < out_cap; ) {
        if (tpl[i] == ':') {
            int matched = 0;
            if (strncmp(tpl + i + 1, "body", 4) == 0 &&
                !(tpl[i + 5] >= 'a' && tpl[i + 5] <= 'z')) {
                const char* rb = req_body ? req_body : "";
                size_t rl = strlen(rb);
                if (oi + rl >= out_cap) rl = out_cap - 1 - oi;
                memcpy(out_buf + oi, rb, rl);
                oi += rl;
                i += 5;
                matched = 1;
            }
            for (int k = 0; !matched && k < pcount; k++) {
                size_t kl = strlen(param_keys[k]);
                if (strncmp(tpl + i + 1, param_keys[k], kl) == 0) {
                    size_t vl = strlen(param_vals[k]);
                    if (oi + vl >= out_cap) vl = out_cap - 1 - oi;
                    memcpy(out_buf + oi, param_vals[k], vl);
                    oi += vl;
                    i += 1 + kl;
                    matched = 1;
                }
            }
            if (!matched) out_buf[oi++] = tpl[i++];
        } else {
            out_buf[oi++] = tpl[i++];
        }
    }
    out_buf[oi] = '\0';
}

// Both strings are on the stack, where the next request on this thread has its own.
static const char* ax_http_call(AxHttpHandlerFn handler, const char* param, const char* body) {
    const char* reply = handler(param, body);
    ax_str_len_forget(param, strlen(param) + 1);
    ax_str_len_forget(body, strlen(body) + 1);
    return reply ? reply : "";
}

typedef struct {
    int cfd;
    AxHttpRouter* router;
} AxHttpConnArg;

static void* ax_http_router_worker(void* raw) {
    AxHttpConnArg* c = (AxHttpConnArg*)raw;
    int cfd = c->cfd;
    AxHttpRouter* router = c->router;
    free(c);
    char req_buf[2048];
    ssize_t n = recv(cfd, req_buf, sizeof(req_buf) - 1, 0);
    char req_method[16] = "GET";
    char req_path[256] = "/";
    const char* req_body = "";
    if (n > 0) {
        req_buf[n] = '\0';
        char* sp1 = strchr(req_buf, ' ');
        if (sp1) {
            size_t mlen = (size_t)(sp1 - req_buf);
            if (mlen > 0 && mlen < sizeof(req_method)) {
                memcpy(req_method, req_buf, mlen);
                req_method[mlen] = '\0';
            }
            char* sp2 = strchr(sp1 + 1, ' ');
            size_t plen = sp2 ? (size_t)(sp2 - (sp1 + 1)) : 0;
            if (plen > 0 && plen < sizeof(req_path)) {
                memcpy(req_path, sp1 + 1, plen);
                req_path[plen] = '\0';
            }
        }
        char* bsep = strstr(req_buf, "\r\n\r\n");
        if (bsep) req_body = bsep + 4;
    }
    char rendered[1024];
    const char* body = "Not Found";
    const char* status = "404 Not Found";
    char pkeys[4][32];
    char pvals[4][128];
    int pcnt = 0;
    for (uint64_t i = 0; i < router->count; i++) {
        if (router->methods[i][0] != '\0' && strcmp(router->methods[i], req_method) != 0) continue;
        if (ax_match_route_params(router->paths[i], req_path, pkeys, pvals, &pcnt)) {
            if (router->handlers[i] != NULL) {
                body = ax_http_call(router->handlers[i], pcnt > 0 ? pvals[0] : "", req_body);
            } else {
                ax_render_route_body(router->bodies[i], pkeys, pvals, pcnt, req_body, rendered, sizeof(rendered));
                body = rendered;
            }
            status = "200 OK";
            break;
        }
    }
    size_t blen = strlen(body);
    char hdr[256];
    int hlen = snprintf(
        hdr, sizeof(hdr),
        "HTTP/1.1 %s\r\nContent-Type: text/plain\r\nContent-Length: %zu\r\nConnection: close\r\n\r\n",
        status, blen
    );
    ax_http_reply(cfd, hdr, (size_t)hlen, body, blen);
    close(cfd);
    axiom_http_router_drop(router);
    return NULL;
}

typedef struct {
    int listen_fd;
    AxHttpRouter* router;
    uint64_t max_reqs;
} AxHttpRouterSrvArg;

static void* ax_http_router_loop(void* raw) {
    AxHttpRouterSrvArg* a = (AxHttpRouterSrvArg*)raw;
    for (uint64_t handled = 0; handled < a->max_reqs; handled++) {
        int cfd = ax_http_fd(accept(a->listen_fd, NULL, NULL));
        if (cfd < 0) break;
        AxHttpConnArg* ca = (AxHttpConnArg*)malloc(sizeof(AxHttpConnArg));
        if (!ca) { close(cfd); break; }
        ca->cfd = cfd;
        ca->router = ax_router_retain(a->router);
        pthread_t wth;
        pthread_attr_t attr;
        pthread_attr_init(&attr);
        pthread_attr_setdetachstate(&attr, PTHREAD_CREATE_DETACHED);
        if (pthread_create(&wth, &attr, ax_http_router_worker, ca) != 0) {
            ax_http_router_worker(ca);
        }
        pthread_attr_destroy(&attr);
    }
    close(a->listen_fd);
    axiom_http_router_drop(a->router);
    free(a);
    return NULL;
}

uint64_t axiom_http_router_serve(void* rp, uint64_t port) {
    AxHttpRouter* r = (AxHttpRouter*)rp;
    if (!r) return 0;
    int fd = ax_http_fd(socket(AF_INET, SOCK_STREAM, 0));
    if (fd < 0) return 0;
    int yes = 1;
    setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &yes, sizeof(yes));
    struct sockaddr_in addr;
    memset(&addr, 0, sizeof(addr));
    addr.sin_family = AF_INET;
    addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    addr.sin_port = htons((uint16_t)port);
    if (bind(fd, (struct sockaddr*)&addr, sizeof(addr)) != 0 || listen(fd, 64) != 0) {
        close(fd);
        return 0;
    }
    socklen_t alen = sizeof(addr);
    if (getsockname(fd, (struct sockaddr*)&addr, &alen) != 0) {
        close(fd);
        return 0;
    }
    uint64_t bound_port = (uint64_t)ntohs(addr.sin_port);
    AxHttpRouterSrvArg* a = (AxHttpRouterSrvArg*)malloc(sizeof(AxHttpRouterSrvArg));
    if (!a) { close(fd); return 0; }
    a->listen_fd = fd;
    a->router = ax_router_retain(r);
    a->max_reqs = 256;
    pthread_t th;
    pthread_attr_t attr;
    pthread_attr_init(&attr);
    pthread_attr_setdetachstate(&attr, PTHREAD_CREATE_DETACHED);
    int rc = pthread_create(&th, &attr, ax_http_router_loop, a);
    pthread_attr_destroy(&attr);
    if (rc != 0) {
        axiom_http_router_drop(a->router);
        close(fd);
        free(a);
        return 0;
    }
    return bound_port;
}

const char* ax_real_net_http_post(void* ctx, const char* host, uint64_t port, const char* path, const char* body) {
    (void)ctx;
    if (!host || !path || port == 0) return "";
    int fd = ax_http_fd(socket(AF_INET, SOCK_STREAM, 0));
    if (fd < 0) return "";
    struct sockaddr_in addr;
    memset(&addr, 0, sizeof(addr));
    addr.sin_family = AF_INET;
    addr.sin_port = htons((uint16_t)port);
    if (inet_pton(AF_INET, host, &addr.sin_addr) != 1) {
        addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    }
    if (connect(fd, (struct sockaddr*)&addr, sizeof(addr)) != 0) {
        close(fd);
        return "";
    }
    const char* b = body ? body : "";
    size_t blen = strlen(b);
    char req[2048];
    int rlen = snprintf(
        req, sizeof(req),
        "POST %s HTTP/1.1\r\nHost: %s\r\nContent-Length: %zu\r\nConnection: close\r\n\r\n%s",
        path, host, blen, b
    );
    ssize_t _ws = send(fd, req, (size_t)rlen, 0);
    (void)_ws;
    size_t cap = 4096, len = 0;
    char* buf = (char*)malloc(cap);
    if (!buf) { close(fd); return ""; }
    for (;;) {
        if (len + 1024 >= cap) {
            cap *= 2;
            buf = (char*)realloc(buf, cap);
            if (!buf) { close(fd); return ""; }
        }
        ssize_t n = recv(fd, buf + len, cap - len - 1, 0);
        if (n <= 0) break;
        len += (size_t)n;
    }
    buf[len] = '\0';
    close(fd);
    const char* sep = strstr(buf, "\r\n\r\n");
    if (sep) {
        char* out = ax_strdup(sep + 4);
        free(buf);
        return out ? out : "";
    }
    return buf;
}


// === v3.1 Production epoll (Linux) / kqueue (macOS) Non-Blocking Async HTTP Event-Loop Reactor ===
static void ax_http_dispatch_buffer(AxHttpRouter* router, int cfd, const char* req_buf, ssize_t n) {
    char req_method[16] = "GET";
    char req_path[256] = "/";
    const char* req_body = "";
    char copy_buf[2048];
    if (n > 0) {
        size_t clen = (size_t)n < sizeof(copy_buf) - 1 ? (size_t)n : sizeof(copy_buf) - 1;
        memcpy(copy_buf, req_buf, clen);
        copy_buf[clen] = '\0';
        char* sp1 = strchr(copy_buf, ' ');
        if (sp1) {
            size_t mlen = (size_t)(sp1 - copy_buf);
            if (mlen > 0 && mlen < sizeof(req_method)) {
                memcpy(req_method, copy_buf, mlen);
                req_method[mlen] = '\0';
            }
            char* sp2 = strchr(sp1 + 1, ' ');
            size_t plen = sp2 ? (size_t)(sp2 - (sp1 + 1)) : 0;
            if (plen > 0 && plen < sizeof(req_path)) {
                memcpy(req_path, sp1 + 1, plen);
                req_path[plen] = '\0';
            }
        }
        char* bsep = strstr(copy_buf, "\r\n\r\n");
        if (bsep) req_body = bsep + 4;
    }
    char rendered[1024];
    const char* body = "Not Found";
    const char* status = "404 Not Found";
    char pkeys[4][32];
    char pvals[4][128];
    int pcnt = 0;
    for (uint64_t i = 0; i < router->count; i++) {
        if (router->methods[i][0] != '\0' && strcmp(router->methods[i], req_method) != 0) continue;
        if (ax_match_route_params(router->paths[i], req_path, pkeys, pvals, &pcnt)) {
            if (router->handlers[i] != NULL) {
                body = ax_http_call(router->handlers[i], pcnt > 0 ? pvals[0] : "", req_body);
            } else {
                ax_render_route_body(router->bodies[i], pkeys, pvals, pcnt, req_body, rendered, sizeof(rendered));
                body = rendered;
            }
            status = "200 OK";
            break;
        }
    }
    size_t blen = strlen(body);
    char hdr[256];
    int hlen = snprintf(
        hdr, sizeof(hdr),
        "HTTP/1.1 %s\r\nContent-Type: text/plain\r\nContent-Length: %zu\r\nConnection: close\r\n\r\n",
        status, blen
    );
    ax_http_reply(cfd, hdr, (size_t)hlen, body, blen);
}

static void* ax_http_async_reactor(void* raw) {
    AxHttpRouterSrvArg* a = (AxHttpRouterSrvArg*)raw;
    int lflags = fcntl(a->listen_fd, F_GETFL, 0);
    if (lflags >= 0) fcntl(a->listen_fd, F_SETFL, lflags | O_NONBLOCK);
    uint64_t handled = 0;

#ifdef AX_EVENT_QUEUE
    int queue = ax_queue_open();
    if (queue >= 0 && ax_watch(queue, a->listen_fd, AX_LISTENER) == 0) {
        AxEvent events[64];
        while (handled < a->max_reqs) {
            int nev = ax_wait(queue, events, 64);
            if (nev <= 0) break;
            for (int i = 0; i < nev && handled < a->max_reqs; i++) {
                int fd = ax_event_fd(events[i]);
                if (fd == a->listen_fd) {
                    for (;;) {
                        int cfd = ax_http_fd(accept(a->listen_fd, NULL, NULL));
                        if (cfd < 0) break;
                        int cfl = fcntl(cfd, F_GETFL, 0);
                        if (cfl >= 0) fcntl(cfd, F_SETFL, cfl | O_NONBLOCK);
                        if (ax_watch(queue, cfd, AX_CLIENT) != 0) close(cfd);
                    }
                } else {
                    char buf[2048];
                    ssize_t n = recv(fd, buf, sizeof(buf) - 1, 0);
                    if (n < 0 && (errno == EAGAIN || errno == EWOULDBLOCK)) {
                        if (ax_watch(queue, fd, AX_REARM) != 0) close(fd);
                        continue;
                    }
                    ax_http_dispatch_buffer(a->router, fd, buf, n);
                    close(fd);
                    handled++;
                }
            }
        }
    }
    if (queue >= 0) close(queue);
#else
    struct pollfd pfd;
    pfd.fd = a->listen_fd;
    pfd.events = POLLIN;
    while (handled < a->max_reqs && poll(&pfd, 1, 5000) > 0) {
        int cfd = ax_http_fd(accept(a->listen_fd, NULL, NULL));
        if (cfd < 0) continue;
        char buf[2048];
        ssize_t n = recv(cfd, buf, sizeof(buf) - 1, 0);
        ax_http_dispatch_buffer(a->router, cfd, buf, n);
        close(cfd);
        handled++;
    }
#endif
    close(a->listen_fd);
    axiom_http_router_drop(a->router);
    free(a);
    return NULL;
}

uint64_t axiom_http_router_serve_async(void* rp, uint64_t port) {
    AxHttpRouter* r = (AxHttpRouter*)rp;
    if (!r) return 0;
    int fd = ax_http_fd(socket(AF_INET, SOCK_STREAM, 0));
    if (fd < 0) return 0;
    int yes = 1;
    setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &yes, sizeof(yes));
    struct sockaddr_in addr;
    memset(&addr, 0, sizeof(addr));
    addr.sin_family = AF_INET;
    addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    addr.sin_port = htons((uint16_t)port);
    if (bind(fd, (struct sockaddr*)&addr, sizeof(addr)) != 0 || listen(fd, 128) != 0) {
        close(fd);
        return 0;
    }
    socklen_t alen = sizeof(addr);
    if (getsockname(fd, (struct sockaddr*)&addr, &alen) != 0) {
        close(fd);
        return 0;
    }
    uint64_t bound_port = (uint64_t)ntohs(addr.sin_port);
    AxHttpRouterSrvArg* a = (AxHttpRouterSrvArg*)malloc(sizeof(AxHttpRouterSrvArg));
    if (!a) { close(fd); return 0; }
    a->listen_fd = fd;
    a->router = ax_router_retain(r);
    a->max_reqs = 512;
    pthread_t th;
    pthread_attr_t attr;
    pthread_attr_init(&attr);
    pthread_attr_setdetachstate(&attr, PTHREAD_CREATE_DETACHED);
    int rc = pthread_create(&th, &attr, ax_http_async_reactor, a);
    pthread_attr_destroy(&attr);
    if (rc != 0) {
        axiom_http_router_drop(a->router);
        close(fd);
        free(a);
        return 0;
    }
    return bound_port;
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
    uint8_t stop;
    uint8_t accepting;
    uint8_t handles_signals;
    uint8_t flushed_stdout;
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

static int ax_tcp_events(AxTcpServer* s, AxTcpEvent* out) {
    AxEvent events[AX_TCP_EVENTS];
    int n = kevent(s->queue, NULL, 0, events, AX_TCP_EVENTS, NULL);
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

static int ax_tcp_events(AxTcpServer* s, AxTcpEvent* out) {
    AxEvent events[AX_TCP_EVENTS];
    int n = epoll_wait(s->queue, events, AX_TCP_EVENTS, -1);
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

static int ax_tcp_events(AxTcpServer* s, AxTcpEvent* out) {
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
        found = poll(fds, (nfds_t)count, -1);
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

static int ax_tcp_nonblocking(int fd) {
    int flags = fcntl(fd, F_GETFL, 0);
    return flags < 0 ? -1 : fcntl(fd, F_SETFL, flags | O_NONBLOCK);
}

static size_t ax_tcp_unsent(const AxTcpConn* c) { return c->out_len - c->out_start; }

static void ax_tcp_free(AxTcpServer* s, AxTcpConn* c) {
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
    int flags = 0;
#ifdef MSG_NOSIGNAL
    flags = MSG_NOSIGNAL;
#endif
    while (ax_tcp_unsent(c)) {
        ssize_t n = send(c->fd, c->out + c->out_start, ax_tcp_unsent(c), flags);
        if (n < 0) {
            if (errno == EINTR) continue;
            return errno == EAGAIN || errno == EWOULDBLOCK;
        }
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

static void ax_tcp_receive(AxTcpConn* c) {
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
    } else if (errno != EAGAIN && errno != EWOULDBLOCK && errno != EINTR) {
        c->dead = 1;
    }
}

// Decides what the connection does next, after any change to it. It can be gone afterwards.
static void ax_tcp_settle(AxTcpServer* s, AxTcpConn* c) {
    if (c->eof && !c->more) c->closing = 1;
    if (c->dead || (c->closing && !ax_tcp_unsent(c))) {
        ax_tcp_free(s, c);
        return;
    }
    int full = ax_tcp_unsent(c) >= AX_TCP_BACKLOG;
    unsigned want = ax_tcp_unsent(c) ? AX_TCP_WRITE : 0;
    if (!c->closing && !c->eof && !full) want |= AX_TCP_READ;
    if (ax_tcp_watch(s, c->fd, c, c->interest, want) != 0) {
        // Nothing would wake the connection again.
        ax_tcp_free(s, c);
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
        int fd = ax_http_fd(accept(s->listen_fd, NULL, NULL));
        if (fd < 0) {
            if (errno == EINTR || errno == ECONNABORTED) continue;
            // Without a free descriptor the listener stays readable. Wait until a client leaves.
            if (s->conns && errno != EAGAIN && errno != EWOULDBLOCK
                && ax_tcp_watch(s, s->listen_fd, NULL, AX_TCP_READ, 0) == 0) s->accepting = 0;
            return;
        }
        int yes = 1;
        setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &yes, sizeof(yes));
#ifdef SO_NOSIGPIPE
        setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &yes, sizeof(yes));
#endif
        AxTcpConn* c = calloc(1, sizeof(*c));
        if (!c || ax_tcp_nonblocking(fd) != 0 || ax_tcp_watch(s, fd, c, 0, AX_TCP_READ) != 0) {
            free(c);
            close(fd);
            continue;
        }
        c->fd = fd;
        c->interest = AX_TCP_READ;
        c->next = s->conns;
        if (s->conns) s->conns->prev = c;
        s->conns = c;
    }
}

void axiom_tcp_close(void* sp);

// Listens on the loopback address. Port 0 takes a free one. Returns NULL if that is not possible.
void* axiom_tcp_listen(uint64_t port) {
    if (port > 65535) return NULL;
    AxTcpServer* s = calloc(1, sizeof(*s));
    if (!s) return NULL;
    s->queue = s->wake[0] = s->wake[1] = -1;
    s->listen_fd = ax_http_fd(socket(AF_INET, SOCK_STREAM, 0));
    int yes = 1;
    struct sockaddr_in addr = { .sin_family = AF_INET, .sin_port = htons((uint16_t)port) };
    addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    socklen_t size = sizeof(addr);
    if (s->listen_fd < 0 || setsockopt(s->listen_fd, SOL_SOCKET, SO_REUSEADDR, &yes, sizeof(yes)) != 0
        || bind(s->listen_fd, (struct sockaddr*)&addr, sizeof(addr)) != 0 || listen(s->listen_fd, 511) != 0
        || getsockname(s->listen_fd, (struct sockaddr*)&addr, &size) != 0
        || ax_tcp_nonblocking(s->listen_fd) != 0 || pipe(s->wake) != 0) goto fail;
    s->port = ntohs(addr.sin_port);
    for (int i = 0; i < 2; i++) {
        if (fcntl(s->wake[i], F_SETFD, FD_CLOEXEC) != 0 || ax_tcp_nonblocking(s->wake[i]) != 0) goto fail;
    }
#ifdef AX_EVENT_QUEUE
    s->queue = ax_http_fd(ax_queue_open());
    if (s->queue < 0) goto fail;
#endif
    if (ax_tcp_watch(s, s->listen_fd, NULL, 0, AX_TCP_READ) != 0
        || ax_tcp_watch(s, s->wake[0], NULL, 0, AX_TCP_READ) != 0) goto fail;
    s->accepting = 1;
    // The first server of the process ends on Ctrl-C. A second signal has its usual effect.
    if (ax_tcp_wake_fd < 0) {
        ax_tcp_wake_fd = s->wake[1];
        s->handles_signals = 1;
        struct sigaction action = { .sa_handler = ax_tcp_on_signal, .sa_flags = (int)SA_RESETHAND };
        sigemptyset(&action.sa_mask);
        sigaction(SIGINT, &action, &s->old_int);
        sigaction(SIGTERM, &action, &s->old_term);
    }
    return s;
fail:
    axiom_tcp_close(s);
    return NULL;
}

// The port, or 0 if the server does not listen.
uint64_t axiom_tcp_port(void* sp) {
    return sp ? ((AxTcpServer*)sp)->port : 0;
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
    for (;;) {
        AxTcpConn* c = s->ready_first;
        if (c) {
            s->ready_first = c->next_ready;
            if (!s->ready_first) s->ready_last = NULL;
            c->ready = 0;
            s->current = c;
            return c->in_len;
        }
        if (s->stop) return 0;
        // Each event names its connection, so none is freed before the last one is handled.
        AxTcpEvent events[AX_TCP_EVENTS];
        int n = ax_tcp_events(s, events);
        if (n < 0 && errno != EINTR) return 0;
        for (int i = 0; i < n; i++) {
            c = events[i].conn;
            if (!c) {
                if (events[i].fd == s->listen_fd) ax_tcp_accept(s);
                else s->stop = 1;
                continue;
            }
            if ((events[i].ready & AX_TCP_WRITE) && !ax_tcp_flush(c)) c->dead = 1;
            if ((events[i].ready & AX_TCP_READ) && (c->interest & AX_TCP_READ) && !c->dead) ax_tcp_receive(c);
        }
        for (int i = 0; i < n; i++) {
            c = events[i].conn;
            for (int j = 0; c && j < i; j++) {
                if (events[j].conn == c) c = NULL;
            }
            if (c) ax_tcp_settle(s, c);
        }
    }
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
    uint64_t deadline = ax_platform_timer_us() / 1000 + AX_TCP_FLUSH_MS;
    for (;;) {
        nfds_t left = 0;
        for (AxTcpConn *c = s->conns, *next; c; c = next) {
            next = c->next;
            if (c->dead || !ax_tcp_flush(c) || !ax_tcp_unsent(c)) ax_tcp_free(s, c);
            else if (fds) fds[left++] = (struct pollfd){ .fd = c->fd, .events = POLLOUT };
        }
        uint64_t now = ax_platform_timer_us() / 1000;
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
    free(s);
}
