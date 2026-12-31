#include "protocol.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>

enum { HEADER_LIMIT = 32768 };

static Request* start(Protocol* p, int32_t id) {
    if (p->count >= STREAMS) return NULL;
    Request* r = calloc(1, sizeof(*r));
    if (!r) return NULL;
    r->id = id;
    Request** tail = &p->requests;
    while (*tail) tail = &(*tail)->next;
    *tail = r;
    p->count++;
    return r;
}

static void release(Protocol* p, Request** slot) {
    Request* r = *slot;
    *slot = r->next;
    p->buffered -= r->size;
    p->count--;
    free(r->body);
    free(r);
}

static bool append(char* dst, size_t capacity, const char* src, size_t n) {
    size_t used = strlen(dst);
    if (n >= capacity - used || memchr(src, 0, n)) return false;
    memcpy(dst + used, src, n);
    dst[used + n] = 0;
    return true;
}

static bool body(Protocol* p, Request* r, const char* src, size_t n) {
    if (n > BODY_LIMIT - p->buffered || memchr(src, 0, n)) return false;
    if (r->size + n + 1 > r->capacity) {
        size_t cap = 2 * (r->size + n) + 1;
        if (cap > BODY_LIMIT + 1) cap = BODY_LIMIT + 1;
        char* bytes = realloc(r->body, cap);
        if (!bytes) return false;
        r->body = bytes;
        r->capacity = cap;
    }
    memcpy(r->body + r->size, src, n);
    r->size += n;
    p->buffered += n;
    r->body[r->size] = 0;
    return true;
}

static int url(llhttp_t* h, const char* at, size_t n) {
    Request* r = ((Protocol*)h->data)->requests;
    return append(r->path, sizeof(r->path), at, n) ? 0 : HPE_USER;
}

static int field(llhttp_t* h, const char* at, size_t n) {
    Protocol* p = h->data;
    if ((p->requests->headers += n + 1) > HEADER_LIMIT) return HPE_USER;
    if (p->field_size + n < sizeof(p->field)) memcpy(p->field + p->field_size, at, n);
    p->field_size += n;
    return 0;
}

static int value(llhttp_t* h, const char* at, size_t n) {
    Protocol* p = h->data;
    if ((p->requests->headers += n) > HEADER_LIMIT) return HPE_USER;
    if (p->field_size == 4 && !strncasecmp(p->field, "host", 4) && n) p->host_value = true;
    (void)at;
    return 0;
}

static int field_done(llhttp_t* h) {
    Protocol* p = h->data;
    if (p->field_size == 4 && !strncasecmp(p->field, "host", 4)) {
        if (p->host || !p->host_value) return -1;
        p->host = true;
    }
    if (p->field_size == 6 && !strncasecmp(p->field, "expect", 6)) p->expect = true;
    p->field_size = 0;
    return 0;
}

static int headers(llhttp_t* h) {
    Protocol* p = h->data;
    if (!p->host || h->http_major != 1 || h->http_minor != 1 || h->upgrade ||
        h->method == HTTP_CONNECT) return -1;
    p->interim = p->expect;
    return 0;
}

static int chunk(llhttp_t* h, const char* at, size_t n) {
    Protocol* p = h->data;
    return body(p, p->requests, at, n) ? 0 : HPE_USER;
}

static int complete(llhttp_t* h) {
    Protocol* p = h->data;
    Request* r = p->requests;
    const char* name = llhttp_method_name((llhttp_method_t)h->method);
    if (!append(r->method, sizeof(r->method), name, strlen(name))) return -1;
    p->closing = !llhttp_should_keep_alive(h);
    r->ready = true;
    return HPE_PAUSED;
}

static const llhttp_settings_t settings = {
    .on_url = url, .on_header_field = field, .on_header_value = value,
    .on_header_value_complete = field_done, .on_headers_complete = headers,
    .on_body = chunk, .on_message_complete = complete
};

static int begin_stream(nghttp2_session* s, const nghttp2_frame* f, void* data) {
    if (f->headers.cat != NGHTTP2_HCAT_REQUEST) return 0;
    Request* r = start(data, f->hd.stream_id);
    if (!r) return NGHTTP2_ERR_TEMPORAL_CALLBACK_FAILURE;
    return nghttp2_session_set_stream_user_data(s, r->id, r);
}

static int header(nghttp2_session* s, const nghttp2_frame* f, const uint8_t* name,
                  size_t len, const uint8_t* val, size_t n, uint8_t flags, void* data) {
    (void)flags;
    (void)data;
    Request* r = nghttp2_session_get_stream_user_data(s, f->hd.stream_id);
    if (!r || (r->headers += len + n + 32) > HEADER_LIMIT) return NGHTTP2_ERR_TEMPORAL_CALLBACK_FAILURE;
    if (len == 7 && !memcmp(name, ":method", len) &&
        !append(r->method, sizeof(r->method), (const char*)val, n)) return NGHTTP2_ERR_TEMPORAL_CALLBACK_FAILURE;
    if (len == 5 && !memcmp(name, ":path", len) &&
        !append(r->path, sizeof(r->path), (const char*)val, n)) return NGHTTP2_ERR_TEMPORAL_CALLBACK_FAILURE;
    return 0;
}

static int data_chunk(nghttp2_session* s, uint8_t flags, int32_t id,
                      const uint8_t* bytes, size_t n, void* data) {
    (void)flags;
    Request* r = nghttp2_session_get_stream_user_data(s, id);
    if (!r || r->rejected) return 0;
    if (body(data, r, (const char*)bytes, n)) return 0;
    // The final DATA frame can still complete before the queued reset is sent.
    r->rejected = true;
    return nghttp2_submit_rst_stream(s, NGHTTP2_FLAG_NONE, id, NGHTTP2_CANCEL);
}

static int frame(nghttp2_session* s, const nghttp2_frame* f, void* data) {
    (void)data;
    if ((f->hd.type == NGHTTP2_HEADERS || f->hd.type == NGHTTP2_DATA) &&
        (f->hd.flags & NGHTTP2_FLAG_END_STREAM)) {
        Request* r = nghttp2_session_get_stream_user_data(s, f->hd.stream_id);
        if (!r || !*r->method || !*r->path)
            return nghttp2_submit_rst_stream(s, 0, f->hd.stream_id, NGHTTP2_PROTOCOL_ERROR);
        r->ready = !r->rejected;
    }
    return 0;
}

static int closed(nghttp2_session* s, int32_t id, uint32_t error, void* data) {
    (void)s;
    (void)error;
    Protocol* p = data;
    Request** slot = &p->requests;
    while (*slot && (*slot)->id != id) slot = &(*slot)->next;
    if (*slot) release(p, slot);
    return 0;
}

bool protocol_init(Protocol* p, bool h2) {
    if (!h2) {
        llhttp_init(&p->h1, HTTP_REQUEST, &settings);
        p->h1.data = p;
        return start(p, 0) != NULL;
    }
    nghttp2_session_callbacks* callbacks;
    if (nghttp2_session_callbacks_new(&callbacks)) return false;
    nghttp2_session_callbacks_set_on_begin_headers_callback(callbacks, begin_stream);
    nghttp2_session_callbacks_set_on_header_callback(callbacks, header);
    nghttp2_session_callbacks_set_on_data_chunk_recv_callback(callbacks, data_chunk);
    nghttp2_session_callbacks_set_on_frame_recv_callback(callbacks, frame);
    nghttp2_session_callbacks_set_on_stream_close_callback(callbacks, closed);
    int error = nghttp2_session_server_new(&p->h2, callbacks, p);
    nghttp2_session_callbacks_del(callbacks);
    nghttp2_settings_entry limits[] = {
        {NGHTTP2_SETTINGS_MAX_CONCURRENT_STREAMS, STREAMS},
        {NGHTTP2_SETTINGS_MAX_HEADER_LIST_SIZE, HEADER_LIMIT}
    };
    return !error && !nghttp2_submit_settings(p->h2, 0, limits, 2);
}

void protocol_free(Protocol* p) {
    if (p->h2) nghttp2_session_del(p->h2);
    while (p->requests) release(p, &p->requests);
    free(p->response);
}

bool protocol_feed(Protocol* p, const char* data, size_t size) {
    if (p->h2)
        return nghttp2_session_mem_recv(p->h2, (const uint8_t*)data, size) == (ssize_t)size;
    llhttp_errno_t result = llhttp_execute(&p->h1, data, size);
    if (result == HPE_OK) return true;
    if (result != HPE_PAUSED) return false;
    // Do not expose a pipelined request until its predecessor has been answered.
    const char* end = llhttp_get_error_pos(&p->h1);
    p->tail_size = data + size - end;
    memmove(p->tail, end, p->tail_size);
    return true;
}

static ssize_t provide(nghttp2_session* s, int32_t id, uint8_t* dst, size_t n,
                       uint32_t* flags, nghttp2_data_source* source, void* data) {
    (void)s;
    (void)id;
    (void)data;
    Request* r = source->ptr;
    if (n >= r->size - r->sent) {
        n = r->size - r->sent;
        *flags |= NGHTTP2_DATA_FLAG_EOF;
    }
    memcpy(dst, r->body + r->sent, n);
    r->sent += n;
    return (ssize_t)n;
}

bool protocol_reply(Protocol* p, Request* r, unsigned status, const char* text, size_t size) {
    bool empty = status == 204 || status == 304 || status == 205;
    size_t length = empty ? 0 : size;
    if (!strcmp(r->method, "HEAD")) size = 0;
    else size = length;
    r->replied = true;
    if (!p->h2) {
        char head[192], content[64] = "";
        if (status != 204 && status != 304) snprintf(content, sizeof(content), "Content-Length: %zu\r\n", length);
        int n = snprintf(head, sizeof(head), "HTTP/1.1 %u %s\r\nContent-Type: text/plain\r\n%s%s\r\n",
                         status, status == 200 ? "OK" : "", content, p->closing ? "Connection: close\r\n" : "");
        p->response_size = n + size;
        p->response = malloc(p->response_size);
        if (!p->response) return false;
        memcpy(p->response, head, n);
        memcpy(p->response + n, text, size);
        return true;
    }
    char code[4], len[32];
    snprintf(code, sizeof(code), "%u", status);
    snprintf(len, sizeof(len), "%zu", length);
    nghttp2_nv fields[] = {
        {(uint8_t*)":status", (uint8_t*)code, 7, 3, 0},
        {(uint8_t*)"content-type", (uint8_t*)"text/plain", 12, 10, 0},
        {(uint8_t*)"content-length", (uint8_t*)len, 14, strlen(len), 0}
    };
    // text can borrow the current request. Copy it before releasing the input.
    if (size > BODY_LIMIT - (p->buffered - r->size)) return false;
    char* reply = size ? malloc(size) : NULL;
    if (size && !reply) return false;
    if (size) memcpy(reply, text, size);
    free(r->body);
    p->buffered = p->buffered - r->size + size;
    r->body = reply;
    r->size = r->capacity = size;
    nghttp2_data_provider provider = {.source.ptr = r, .read_callback = provide};
    return !nghttp2_submit_response(p->h2, r->id, fields, status == 204 || status == 304 ? 2 : 3,
                                    size ? &provider : NULL);
}

ssize_t protocol_output(Protocol* p, const uint8_t** bytes) {
    if (p->h2) return nghttp2_session_mem_send(p->h2, bytes);
    if (p->interim) {
        p->interim = false;
        *bytes = (const uint8_t*)"HTTP/1.1 100 Continue\r\n\r\n";
        return 25;
    }
    if (p->response_size) {
        *bytes = (uint8_t*)p->response;
        size_t size = p->response_size;
        p->response_size = 0;
        return (ssize_t)size;
    }
    if (p->response && !p->closing) {
        free(p->response);
        p->response = NULL;
        release(p, &p->requests);
        llhttp_reset(&p->h1);
        p->host = p->host_value = p->expect = false;
        size_t size = p->tail_size;
        p->tail_size = 0;
        if (!start(p, 0) || (size && !protocol_feed(p, p->tail, size))) return -1;
        if (p->interim) return protocol_output(p, bytes);
    }
    return 0;
}
