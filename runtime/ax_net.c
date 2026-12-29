// Axiom Runtime: Concurrent POSIX HttpRouter, Net.http_post & kqueue/epoll Async Reactor
#include "axiom_core.h"
#include "axiom_events.h"
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <netinet/in.h>
#include <pthread.h>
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

