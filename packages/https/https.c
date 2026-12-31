#define _POSIX_C_SOURCE 200809L
#include "https_internal.h"
#include <errno.h>
#include <limits.h>
#include <poll.h>
#include <time.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>

enum { BODY_LIMIT = 8 * 1024 * 1024 };

static size_t collect(char *data, size_t width, size_t count, void *context) {
    struct response *r = context;
    if (!r || !width || count > (BODY_LIMIT - r->size) / width)
        return 0;
    size_t n = width * count;
    if (!n)
        return 0;
    if (r->size + n > r->capacity) {
        size_t capacity = r->capacity ? r->capacity : 4096;
        while (capacity < r->size + n)
            capacity *= 2;
        unsigned char *body = realloc(r->body, capacity);
        if (!body)
            return 0;
        r->body = body;
        r->capacity = capacity;
    }
    memcpy(r->body + r->size, data, n);
    r->size += n;
    return n;
}

static long long millis(void) {
    struct timespec now;
    clock_gettime(CLOCK_MONOTONIC, &now);
    return (long long)now.tv_sec * 1000 + now.tv_nsec / 1000000;
}

// Each successful global init belongs to one easy handle, including live sessions.
void https_disconnect(CURL *curl) {
    if (curl) {
        curl_easy_cleanup(curl);
        curl_global_cleanup();
    }
}

CURLcode https_configure(CURL **handle, const char *url, const char *ca_file,
                         enum transport mode, long timeout_ms, struct response *r) {
    const char *prefix = mode == WSS ? "wss://" : "https://";
    if (!url || strncasecmp(url, prefix, strlen(prefix)))
        return CURLE_UNSUPPORTED_PROTOCOL;
    CURLcode code = curl_global_init(CURL_GLOBAL_DEFAULT);
    if (code)
        return code;
    CURL *curl = *handle = curl_easy_init();
    if (!curl) {
        curl_global_cleanup();
        return CURLE_FAILED_INIT;
    }
#define SET(option, value) do {                                   \
    code = curl_easy_setopt(curl, CURLOPT_##option, value);        \
    if (code) return code;                                        \
} while (0)
    SET(PROTOCOLS_STR, mode == WSS ? "wss" : "https");
    if (mode == TLS13_GET)
        SET(SSLVERSION, (long)(CURL_SSLVERSION_TLSv1_3 | CURL_SSLVERSION_MAX_TLSv1_3));
    if (mode == H2_GET)
        SET(HTTP_VERSION, (long)CURL_HTTP_VERSION_2_PRIOR_KNOWLEDGE);
    if (mode == WSS) {
        if (!https_async_dns())
            return CURLE_NOT_BUILT_IN;
        SET(CONNECT_ONLY, 2L);
        // An automatic PONG may stay queued while the peer awaits it.
        SET(WS_OPTIONS, (long)CURLWS_NOAUTOPONG);
    }
    SET(URL, url);
    SET(SSL_VERIFYPEER, 1L);
    SET(SSL_VERIFYHOST, 2L);
    if (ca_file && *ca_file)
        SET(CAINFO, ca_file);
    SET(NOSIGNAL, 1L);
    SET(TIMEOUT_MS, timeout_ms);
    SET(WRITEFUNCTION, collect);
    SET(WRITEDATA, r);
#undef SET
    return CURLE_OK;
}

CURLcode https_result(CURL *curl, enum transport mode, struct response *r) {
    long status;
    CURLcode code = curl_easy_getinfo(curl, CURLINFO_RESPONSE_CODE, &status);
    if (code)
        return code;
    if (mode == WSS)
        return status == 101 ? CURLE_OK : CURLE_WEIRD_SERVER_REPLY;
    r->status = status;
    if (mode == H2_GET) {
        long version;
        code = curl_easy_getinfo(curl, CURLINFO_HTTP_VERSION, &version);
        if (!code && version != CURL_HTTP_VERSION_2_0)
            return CURLE_HTTP2;
    }
    return code;
}

static CURLcode perform(CURL **handle, const char *url, const char *ca_file,
                        enum transport mode, long timeout_ms, struct response *r) {
    CURLcode code = https_configure(handle, url, ca_file, mode, timeout_ms, r);
    if (!code)
        code = curl_easy_perform(*handle);
    return code ? code : https_result(*handle, mode, r);
}

static https_response request(const char *url, const char *ca_file, enum transport mode) {
    struct response *r = calloc(1, sizeof *r);
    if (r) {
        CURL *curl = NULL;
        r->error = perform(&curl, url, ca_file, mode, 30000, r);
        https_disconnect(curl);
    }
    return r;
}

https_response https_open(const char *url, const char *ca_file) {
    return request(url, ca_file, DEFAULT_GET);
}

https_response https_tls13(const char *url, const char *ca_file) {
    return request(url, ca_file, TLS13_GET);
}

https_response https_h2(const char *url, const char *ca_file) {
    return request(url, ca_file, H2_GET);
}

struct ws_state {
    CURL *curl;
    CURLcode error;
    curl_socket_t socket;
    long timeout_ms;
};

static CURLcode finish(https_session s, CURLcode code) {
    https_disconnect(s->curl);
    s->curl = NULL;
    s->error = code;
    return code;
}

https_session https_ws_connect(const char *url, const char *ca_file, long long timeout_ms) {
    https_session s = calloc(1, sizeof *s);
    if (!s)
        return NULL;
    if (timeout_ms <= 0 || timeout_ms > INT_MAX) {
        s->error = CURLE_BAD_FUNCTION_ARGUMENT;
        return s;
    }
    s->timeout_ms = (long)timeout_ms;
    CURLcode code = perform(&s->curl, url, ca_file, WSS, s->timeout_ms, NULL);
    if (!code)
        code = curl_easy_getinfo(s->curl, CURLINFO_ACTIVESOCKET, &s->socket);
    if (code || s->socket == CURL_SOCKET_BAD)
        finish(s, code ? code : CURLE_RECV_ERROR);
    return s;
}

long long https_ws_error(https_session s) {
    return s ? s->error : CURLE_OUT_OF_MEMORY;
}

// CONNECT_ONLY leaves nonblocking I/O to us. Never renew the deadline on progress.
static CURLcode wait_ready(https_session s, short events, long long deadline) {
    struct pollfd fd = {s->socket, events, 0};
    for (;;) {
        long long left = deadline - millis();
        if (left <= 0)
            return CURLE_OPERATION_TIMEDOUT;
        int ready = poll(&fd, 1, (int)left);
        if (ready > 0)
            return CURLE_OK;
        if (!ready)
            return CURLE_OPERATION_TIMEDOUT;
        if (errno != EINTR)
            return events == POLLIN ? CURLE_RECV_ERROR : CURLE_SEND_ERROR;
    }
}

static CURLcode send_frame(https_session s, const char *data, size_t len,
                           unsigned flags, long long deadline) {
    while (millis() < deadline) {
        size_t sent = 0;
        CURLcode code = curl_ws_send(s->curl, data, len, &sent, 0, flags);
        if (code == CURLE_AGAIN) {
            code = wait_ready(s, POLLOUT, deadline);
            if (code)
                return code;
            continue;
        }
        if (code)
            return code;
        if (sent == len)
            return CURLE_OK;
        data += sent;
        len -= sent;
    }
    return CURLE_OPERATION_TIMEDOUT;
}

// A NULL response means we already sent CLOSE and are waiting for its peer.
static CURLcode read_message(https_session s, struct response *r, long long deadline) {
    char ping[125];
    size_t ping_len = 0;
    while (millis() < deadline) {
        char data[16384];
        size_t n;
        const struct curl_ws_frame *frame;
        CURLcode code = curl_ws_recv(s->curl, data, sizeof data, &n, &frame);
        if (code == CURLE_AGAIN) {
            code = wait_ready(s, POLLIN, deadline);
            if (code)
                return code;
            continue;
        }
        if (code)
            return code;
        if (frame->flags & CURLWS_CLOSE) {
            if (frame->bytesleft)
                continue;
            if (!r)
                return CURLE_OK;
            send_frame(s, "", 0, CURLWS_CLOSE, deadline);
            return CURLE_GOT_NOTHING;
        }
        if (frame->flags & CURLWS_PING) {
            if (n > sizeof ping - ping_len)
                return CURLE_WEIRD_SERVER_REPLY;
            memcpy(ping + ping_len, data, n);
            ping_len += n;
            if (!frame->bytesleft) {
                code = send_frame(s, ping, ping_len, CURLWS_PONG, deadline);
                if (code)
                    return code;
                ping_len = 0;
            }
            continue;
        }
        if (!r || (frame->flags & CURLWS_PONG))
            continue;
        if (n > BODY_LIMIT - r->size ||
            frame->bytesleft > (curl_off_t)(BODY_LIMIT - r->size - n))
            return CURLE_FILESIZE_EXCEEDED;
        if (n && collect(data, 1, n, r) != n)
            return CURLE_OUT_OF_MEMORY;
        if (!frame->bytesleft && !(frame->flags & CURLWS_CONT))
            return CURLE_OK;
    }
    return CURLE_OPERATION_TIMEDOUT;
}

static CURLcode send_text(https_session s, const char *message, long long deadline) {
    if (!s || s->error)
        return https_ws_error(s);
    if (!s->curl)
        return CURLE_GOT_NOTHING;
    if (!message)
        return finish(s, CURLE_BAD_FUNCTION_ARGUMENT);
    size_t len = strnlen(message, BODY_LIMIT + 1);
    if (len > BODY_LIMIT)
        return finish(s, CURLE_FILESIZE_EXCEEDED);
    CURLcode code = send_frame(s, message, len, CURLWS_TEXT, deadline);
    return code ? finish(s, code) : CURLE_OK;
}

long long https_ws_send(https_session s, const char *message) {
    return send_text(s, message, millis() + (s ? s->timeout_ms : 0));
}

static https_response receive(https_session s, long long deadline) {
    struct response *r = calloc(1, sizeof *r);
    if (!r)
        return NULL;
    r->status = 101;
    if (!s || s->error)
        r->error = https_ws_error(s);
    else if (!s->curl)
        r->error = CURLE_GOT_NOTHING;
    else {
        r->error = read_message(s, r, deadline);
        if (r->error)
            finish(s, r->error);
    }
    return r;
}

https_response https_ws_receive(https_session s) {
    return receive(s, millis() + (s ? s->timeout_ms : 0));
}

long long https_ws_close(https_session s) {
    if (!s || !s->curl)
        return https_ws_error(s);
    long long deadline = millis() + s->timeout_ms;
    CURLcode code = send_frame(s, "", 0, CURLWS_CLOSE, deadline);
    if (!code)
        code = read_message(s, NULL, deadline);
    return finish(s, code);
}

void https_ws_release(https_session s) {
    if (s && s->curl) {
        size_t sent;
        curl_ws_send(s->curl, "", 0, &sent, 0, CURLWS_CLOSE);
        https_disconnect(s->curl);
    }
    free(s);
}

https_response https_websocket(const char *url, const char *ca_file, const char *message) {
    https_session s = https_ws_connect(message ? url : NULL, ca_file, 30000);
    long long deadline = millis() + 30000;
    send_text(s, message, deadline);
    https_response r = receive(s, deadline);
    https_ws_release(s);
    return r;
}

long long https_error(https_response response) {
    struct response *r = response;
    return r ? r->error : CURLE_OUT_OF_MEMORY;
}

long long https_status(https_response response) {
    struct response *r = response;
    return r && !r->error ? r->status : 0;
}

long long https_size(https_response response) {
    struct response *r = response;
    return r && !r->error ? r->size : 0;
}

long long https_byte(https_response response, long long index) {
    struct response *r = response;
    if (index < 0 || index >= https_size(r))
        return -1;
    return r->body[index];
}

void https_release(https_response response) {
    struct response *r = response;
    if (r) {
        free(r->body);
        free(r);
    }
}
