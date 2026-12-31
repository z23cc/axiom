#define _POSIX_C_SOURCE 200809L
#include "https.h"
#include <errno.h>
#include <poll.h>
#include <time.h>
#include <curl/curl.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>

enum { BODY_LIMIT = 8 * 1024 * 1024 };

struct response {
    CURLcode error;
    long status;
    unsigned char *body;
    size_t size, capacity;
};

static size_t collect(char *data, size_t width, size_t count, void *context) {
    struct response *r = context;
    if (!width || count > (BODY_LIMIT - r->size) / width)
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

enum transport { DEFAULT_GET, TLS13_GET, H2_GET, WSS };

static long long millis(void) {
    struct timespec now;
    clock_gettime(CLOCK_MONOTONIC, &now);
    return (long long)now.tv_sec * 1000 + now.tv_nsec / 1000000;
}

// CONNECT_ONLY leaves nonblocking I/O and the exchange deadline to us.
static CURLcode exchange(CURL *curl, struct response *r, const char *message) {
    curl_socket_t socket;
    CURLcode code = curl_easy_getinfo(curl, CURLINFO_ACTIVESOCKET, &socket);
    if (code || socket == CURL_SOCKET_BAD)
        return code ? code : CURLE_RECV_ERROR;
    struct pollfd fd = {socket, POLLOUT, 0};
    size_t remaining = strlen(message);
    if (remaining > BODY_LIMIT)
        return CURLE_FILESIZE_EXCEEDED;
    long long deadline = millis() + 30000;
    while (millis() < deadline) {
        size_t n = 0;
        if (fd.events == POLLOUT) {
            code = curl_ws_send(curl, message, remaining, &n, 0, CURLWS_TEXT);
            message += n;
            remaining -= n;
            if (!code && !remaining)
                fd.events = POLLIN;
        } else {
            char data[16384];
            const struct curl_ws_frame *frame;
            code = curl_ws_recv(curl, data, sizeof data, &n, &frame);
            if (!code) {
                if (frame->flags & CURLWS_CLOSE)
                    return CURLE_GOT_NOTHING;
                if (frame->flags & (CURLWS_PING | CURLWS_PONG))
                    continue;
                if (n && collect(data, 1, n, r) != n)
                    return CURLE_WRITE_ERROR;
                if (!frame->bytesleft && !(frame->flags & CURLWS_CONT)) {
                    curl_ws_send(curl, "", 0, &n, 0, CURLWS_CLOSE);
                    return CURLE_OK;
                }
            }
        }
        if (code == CURLE_AGAIN) {
            long long wait = deadline - millis();
            if (wait <= 0)
                break;
            int ready = poll(&fd, 1, (int)wait);
            if (ready < 0 && errno == EINTR)
                continue;
            if (ready < 0)
                return CURLE_RECV_ERROR;
            if (!ready)
                break;
        } else if (code)
            return code;
    }
    return CURLE_OPERATION_TIMEDOUT;
}

static https_response request(const char *url, const char *ca_file,
                              enum transport mode, const char *message) {
    const char *prefix = mode == WSS ? "wss://" : "https://";
    struct response *r = calloc(1, sizeof *r);
    if (!r)
        return NULL;
    if (!url || strncasecmp(url, prefix, strlen(prefix)) || (mode == WSS && !message)) {
        r->error = CURLE_UNSUPPORTED_PROTOCOL;
        return r;
    }
    r->error = curl_global_init(CURL_GLOBAL_DEFAULT);
    if (r->error)
        return r;
    CURL *curl = curl_easy_init();
    if (!curl) {
        r->error = CURLE_FAILED_INIT;
        goto done;
    }
#define SET(option, value) do {                                 \
    r->error = curl_easy_setopt(curl, CURLOPT_##option, value);  \
    if (r->error) goto done;                                    \
} while (0)
    SET(PROTOCOLS_STR, mode == WSS ? "wss" : "https");
    if (mode == TLS13_GET)
        SET(SSLVERSION, (long)(CURL_SSLVERSION_TLSv1_3 | CURL_SSLVERSION_MAX_TLSv1_3));
    if (mode == H2_GET)
        SET(HTTP_VERSION, (long)CURL_HTTP_VERSION_2_PRIOR_KNOWLEDGE);
    if (mode == WSS)
        SET(CONNECT_ONLY, 2L);
    SET(URL, url);
    SET(SSL_VERIFYPEER, 1L);
    SET(SSL_VERIFYHOST, 2L);
    if (ca_file && *ca_file)
        SET(CAINFO, ca_file);
    SET(NOSIGNAL, 1L);
    SET(TIMEOUT, 30L);
    SET(WRITEFUNCTION, collect);
    SET(WRITEDATA, r);
#undef SET
    r->error = curl_easy_perform(curl);
    if (!r->error)
        r->error = curl_easy_getinfo(curl, CURLINFO_RESPONSE_CODE, &r->status);
    if (!r->error && mode == H2_GET) {
        long version;
        r->error = curl_easy_getinfo(curl, CURLINFO_HTTP_VERSION, &version);
        if (!r->error && version != CURL_HTTP_VERSION_2_0)
            r->error = CURLE_HTTP2;
    }
    if (!r->error && mode == WSS)
        r->error = exchange(curl, r, message);
done:
    if (curl)
        curl_easy_cleanup(curl);
    curl_global_cleanup();
    return r;
}

https_response https_open(const char *url, const char *ca_file) {
    return request(url, ca_file, DEFAULT_GET, NULL);
}

https_response https_tls13(const char *url, const char *ca_file) {
    return request(url, ca_file, TLS13_GET, NULL);
}

https_response https_h2(const char *url, const char *ca_file) {
    return request(url, ca_file, H2_GET, NULL);
}

https_response https_websocket(const char *url, const char *ca_file, const char *message) {
    return request(url, ca_file, WSS, message);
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
