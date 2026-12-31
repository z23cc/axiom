#ifdef __APPLE__
#define _DARWIN_C_SOURCE
#endif
#include "tls.h"
#include "protocol.h"
#include "../../runtime/axiom_core.h"
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <openssl/err.h>
#include <openssl/ssl.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/socket.h>
#include <unistd.h>

enum { CLIENTS = 128, IDLE_MS = 30000, HANDSHAKE_MS = 10000 };

typedef struct {
    int fd;
    SSL* ssl;
    Protocol http;
    uint64_t expires;
    bool connected, finishing, again;
} Peer;

typedef struct {
    SSL_CTX* context;
    int listener, port, status;
    size_t cursor;
    Peer* peers[CLIENTS];
    Peer* current;
    Request* request;
} Server;

static int alpn(SSL* ssl, const unsigned char** out, unsigned char* len,
                const unsigned char* offered, unsigned int size, void* data) {
    (void)ssl;
    (void)data;
    static const unsigned char protocols[] = "\x02h2\x08http/1.1";
    unsigned char* selected;
    if (SSL_select_next_proto(&selected, len, protocols, sizeof(protocols) - 1, offered, size)
        != OPENSSL_NPN_NEGOTIATED) return SSL_TLSEXT_ERR_ALERT_FATAL;
    *out = selected;
    return SSL_TLSEXT_ERR_OK;
}

static bool configure(int fd) {
#ifdef SO_NOSIGPIPE
    int yes = 1;
    if (setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &yes, sizeof(yes))) return false;
#endif
    return !fcntl(fd, F_SETFD, FD_CLOEXEC) && !fcntl(fd, F_SETFL, O_NONBLOCK);
}

static int no_password(char* buf, int size, int writing, void* userdata) {
    (void)buf;
    (void)size;
    (void)writing;
    (void)userdata;
    return 0;
}

void* axiom_tls_listen(uint64_t port, const char* cert, const char* key) {
    if (!cert || !key || port > UINT16_MAX) return NULL;
    Server* s = calloc(1, sizeof(*s));
    if (!s) return NULL;
    s->listener = -1;
    s->context = SSL_CTX_new(TLS_server_method());
    if (!s->context) goto fail;
    SSL_CTX_set_default_passwd_cb(s->context, no_password);
    if (!SSL_CTX_set_min_proto_version(s->context, TLS1_2_VERSION) ||
        !SSL_CTX_use_certificate_chain_file(s->context, cert) ||
        !SSL_CTX_use_PrivateKey_file(s->context, key, SSL_FILETYPE_PEM) ||
        !SSL_CTX_check_private_key(s->context)) goto fail;
    SSL_CTX_set_options(s->context, SSL_OP_NO_RENEGOTIATION);
    SSL_CTX_set_alpn_select_cb(s->context, alpn, NULL);
    struct sockaddr_in addr = {.sin_family = AF_INET, .sin_port = htons((uint16_t)port),
                               .sin_addr.s_addr = htonl(INADDR_LOOPBACK)};
    socklen_t len = sizeof(addr);
    s->listener = socket(AF_INET, SOCK_STREAM, 0);
    if (s->listener < 0 || !configure(s->listener) ||
        bind(s->listener, (struct sockaddr*)&addr, len) || listen(s->listener, CLIENTS) ||
        getsockname(s->listener, (struct sockaddr*)&addr, &len)) goto fail;
    s->port = ntohs(addr.sin_port);
    return s;
fail:
    axiom_tls_close(s);
    return NULL;
}

static void discard(Peer** slot) {
    Peer* c = *slot;
    if (!c) return;
    close(c->fd);
    SSL_free(c->ssl);
    protocol_free(&c->http);
    free(c);
    *slot = NULL;
}

static bool admit(Server* s, size_t slot) {
    int fd = accept(s->listener, NULL, NULL);
    if (fd < 0) return errno == EAGAIN || errno == EWOULDBLOCK || errno == EINTR || errno == ECONNABORTED;
    Peer* c = calloc(1, sizeof(*c));
    if (!c) { close(fd); return false; }
    c->fd = fd;
    s->peers[slot] = c;
    c->expires = ax_platform_timer_us() + HANDSHAKE_MS * 1000;
    c->ssl = SSL_new(s->context);
    BIO* in = BIO_new(BIO_s_mem());
    BIO* out = BIO_new(BIO_s_mem());
    if (!c->ssl || !in || !out || !configure(fd)) {
        BIO_free(in);
        BIO_free(out);
        discard(&s->peers[slot]);
        return false;
    }
    SSL_set_bio(c->ssl, in, out);
    SSL_set_accept_state(c->ssl);
    return true;
}

static bool receive(Peer* c) {
    char record[RECORD];
    ssize_t n = recv(c->fd, record, sizeof(record), 0);
    if (n < 0) return errno == EAGAIN || errno == EWOULDBLOCK || errno == EINTR;
    if (c->connected) c->expires = ax_platform_timer_us() + IDLE_MS * 1000;
    return n > 0 && BIO_write(SSL_get_rbio(c->ssl), record, (int)n) == n;
}

static bool flush(Peer* c) {
    BIO* out = SSL_get_wbio(c->ssl);
    char* bytes;
    long size = BIO_get_mem_data(out, &bytes);
    int flags = 0;
#ifdef MSG_NOSIGNAL
    flags = MSG_NOSIGNAL;
#endif
    char consumed[RECORD];
    ssize_t n = send(c->fd, bytes, size > RECORD ? RECORD : (size_t)size, flags);
    if (n < 0) return errno == EAGAIN || errno == EWOULDBLOCK || errno == EINTR;
    if (c->connected) c->expires = ax_platform_timer_us() + IDLE_MS * 1000;
    return n > 0 && BIO_read(out, consumed, (int)n) == n;
}

static bool pending(Protocol* p) {
    for (Request* r = p->requests; r; r = r->next)
        if (r->replied) return true;
    return false;
}

// The memory BIOs keep socket I/O outside OpenSSL. Never feed another record
// while encrypted output is backed up. Yield after a bounded amount of work.
static bool pump(Peer* c, bool drain) {
    Protocol* p = &c->http;
    c->again = false;
    for (int step = 0; step < 32; ++step) {
        if (BIO_ctrl_pending(SSL_get_wbio(c->ssl))) {
            if (!flush(c)) return false;
            if (BIO_ctrl_pending(SSL_get_wbio(c->ssl))) return true;
        }
        if (c->finishing) return false;
        ERR_clear_error();
        if (!c->connected) {
            int rc = SSL_accept(c->ssl);
            if (rc != 1) return SSL_get_error(c->ssl, rc) == SSL_ERROR_WANT_READ;
            const unsigned char* name;
            unsigned int len;
            SSL_get0_alpn_selected(c->ssl, &name, &len);
            if (!protocol_init(p, len == 2 && !memcmp(name, "h2", 2))) return false;
            c->connected = true;
            c->expires = ax_platform_timer_us() + IDLE_MS * 1000;
            continue;
        }
        const uint8_t* bytes;
        ssize_t n = protocol_output(p, &bytes);
        if (n < 0) return false;
        if (n) {
            size_t sent;
            if (!SSL_write_ex(c->ssl, bytes, (size_t)n, &sent) || sent != (size_t)n) return false;
            continue;
        }
        if ((drain && !pending(p)) || (p->closing && p->response) ||
            (p->h2 && !nghttp2_session_want_read(p->h2) && !nghttp2_session_want_write(p->h2))) {
            c->finishing = true;
            SSL_shutdown(c->ssl);
            continue;
        }
        if (!p->h2 && p->requests->ready) return true;
        char record[RECORD];
        int got = SSL_read(c->ssl, record, sizeof(record));
        if (got <= 0) return SSL_get_error(c->ssl, got) == SSL_ERROR_WANT_READ;
        if (!protocol_feed(p, record, (size_t)got)) return false;
    }
    c->again = true;
    return true;
}

static int remaining(uint64_t end) {
    if (end == UINT64_MAX) return -1;
    uint64_t now = ax_platform_timer_us();
    if (end <= now) return 0;
    uint64_t ms = (end - now - 1) / 1000 + 1;
    return ms > INT_MAX ? INT_MAX : (int)ms;
}

static int sooner(int a, int b) {
    if (a < 0) return b;
    if (b < 0) return a;
    return a < b ? a : b;
}

static bool select_request(Server* s) {
    for (size_t i = 0; i < CLIENTS; ++i) {
        size_t slot = (s->cursor + i) % CLIENTS;
        Peer* c = s->peers[slot];
        if (!c) continue;
        for (Request* r = c->http.requests; r; r = r->next) {
            if (!r->ready || r->replied) continue;
            s->request = r;
            s->current = c;
            s->cursor = (slot + 1) % CLIENTS;
            return true;
        }
    }
    return false;
}

static int drive(Server* s, void* scope, int wake, uint64_t timeout_ms) {
    uint64_t now = ax_platform_timer_us();
    uint64_t end = timeout_ms > (UINT64_MAX - now) / 1000 ? UINT64_MAX : now + timeout_ms * 1000;
    bool drain = s->listener < 0, polled = false;
    for (;;) {
        int budget = scope ? axiom_cancel_remaining_ms(scope) : -1;
        if (!budget) return AX_TCP_CANCELLED;
        if (!drain && select_request(s)) return AX_TCP_OK;
        int ms = sooner(remaining(end), budget);
        struct pollfd fds[CLIENTS + 2];
        size_t available = CLIENTS;
        bool active = false;
        for (size_t i = 0; i < CLIENTS; ++i) {
            Peer* c = s->peers[i];
            fds[i] = (struct pollfd){.fd = -1};
            if (c && !drain && !remaining(c->expires)) {
                discard(&s->peers[i]);
                c = NULL;
            }
            if (!c) { available = i; continue; }
            active = true;
            if (!drain) ms = sooner(ms, remaining(c->expires));
            if (c->again) ms = 0;
            fds[i].fd = c->fd;
            fds[i].events = BIO_ctrl_pending(SSL_get_wbio(c->ssl)) ? POLLOUT : POLLIN;
        }
        if (drain && !active) return AX_TCP_OK;
        if ((drain || polled) && !remaining(end)) return AX_TCP_TIMEOUT;
        fds[CLIENTS] = (struct pollfd){.fd = available == CLIENTS ? -1 : s->listener, .events = POLLIN};
        fds[CLIENTS + 1] = (struct pollfd){.fd = wake, .events = POLLIN};
        int rc = poll(fds, CLIENTS + 2, ms);
        if (rc < 0) {
            if (errno == EINTR) continue;
            return AX_TCP_ERROR;
        }
        polled = true;
        if (fds[CLIENTS + 1].revents || (scope && !axiom_cancel_remaining_ms(scope)))
            return AX_TCP_CANCELLED;
        if (fds[CLIENTS].revents && !admit(s, available)) return AX_TCP_ERROR;
        for (size_t i = 0; i < CLIENTS; ++i) {
            Peer* c = s->peers[i];
            short events = fds[i].revents;
            if (!c || (!events && !c->again)) continue;
            if ((events & (POLLERR | POLLNVAL)) ||
                ((events & (POLLIN | POLLHUP)) && !receive(c)) || !pump(c, drain)) {
                bool lost = drain && !c->finishing &&
                            (pending(&c->http) || BIO_ctrl_pending(SSL_get_wbio(c->ssl)));
                discard(&s->peers[i]);
                if (lost) return AX_TCP_ERROR;
            }
        }
    }
}

uint64_t axiom_tls_port(void* raw) {
    return raw ? ((Server*)raw)->port : 0;
}

uint64_t axiom_tls_status(void* raw) {
    return raw ? ((Server*)raw)->status : AX_TCP_ERROR;
}

uint64_t axiom_tls_wait_for(void* raw, void* scope, uint64_t timeout_ms) {
    Server* s = raw;
    if (!s) return 0;
    s->status = AX_TCP_ERROR;
    if (s->listener < 0) { s->status = AX_TCP_STOPPED; return 0; }
    if (!scope || s->current) return 0;
    void* watch = axiom_cancel_watch(scope);
    if (!watch) return 0;
    fflush(stdout);
    ax_ws_enter_blocking();
    s->status = drive(s, scope, axiom_cancel_fd(watch), timeout_ms);
    ax_ws_leave_blocking();
    axiom_cancel_unwatch(watch);
    return s->current ? (s->current->http.h2 ? 2 : 1) : 0;
}

const char* axiom_tls_method(void* raw) {
    Server* s = raw;
    return s && s->request ? s->request->method : "";
}

const char* axiom_tls_path(void* raw) {
    Server* s = raw;
    return s && s->request ? s->request->path : "";
}

const char* axiom_tls_body(void* raw) {
    Server* s = raw;
    return s && s->request && s->request->body ? s->request->body : "";
}

uint64_t axiom_tls_reply(void* raw, uint64_t status, const char* text) {
    Server* s = raw;
    if (!s) return 0;
    s->status = AX_TCP_ERROR;
    if (!s->current) return 0;
    Peer* c = s->current;
    Request* r = s->request;
    s->current = NULL;
    s->request = NULL;
    size_t size = text ? strlen(text) : 0;
    if (size > BODY_LIMIT) s->status = AX_TCP_LIMIT;
    else if (text && status >= 200 && status <= 599 &&
             protocol_reply(&c->http, r, (unsigned)status, text, size)) {
        c->again = true;
        s->status = AX_TCP_OK;
        return 1;
    }
    discard(&s->peers[(s->cursor + CLIENTS - 1) % CLIENTS]);
    return 0;
}

uint64_t axiom_tls_shutdown(void* raw, uint64_t timeout_ms) {
    Server* s = raw;
    if (!s || s->listener < 0) return 0;
    close(s->listener);
    s->listener = -1;
    s->current = NULL;
    s->request = NULL;
    for (size_t i = 0; i < CLIENTS; ++i) {
        Peer* c = s->peers[i];
        if (!c) continue;
        if (!c->connected) discard(&s->peers[i]);
        else c->again = true;
    }
    ax_ws_enter_blocking();
    s->status = drive(s, NULL, -1, timeout_ms);
    ax_ws_leave_blocking();
    for (size_t i = 0; i < CLIENTS; ++i) discard(&s->peers[i]);
    return s->status == AX_TCP_OK;
}

void axiom_tls_close(void* raw) {
    Server* s = raw;
    if (!s) return;
    if (s->listener >= 0) close(s->listener);
    for (size_t i = 0; i < CLIENTS; ++i) discard(&s->peers[i]);
    SSL_CTX_free(s->context);
    free(s);
}
