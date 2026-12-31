#pragma once
#include <llhttp.h>
#include <nghttp2/nghttp2.h>
#include <stdbool.h>

enum { BODY_LIMIT = 1024 * 1024, STREAMS = 16, RECORD = 16384 };

typedef struct Request {
    int32_t id;
    bool ready, replied, rejected;
    char method[32], path[8193];
    size_t headers, size, capacity, sent;
    char* body;
    struct Request* next;
} Request;

typedef struct {
    nghttp2_session* h2;
    Request* requests;
    size_t count, buffered;
    llhttp_t h1;
    char field[16];
    size_t field_size;
    bool host, host_value, expect, interim, closing;
    char tail[RECORD];
    size_t tail_size;
    char* response;
    size_t response_size;
} Protocol;

bool protocol_init(Protocol* p, bool h2);
void protocol_free(Protocol* p);
bool protocol_feed(Protocol* p, const char* data, size_t size);
bool protocol_reply(Protocol* p, Request* r, unsigned status, const char* text, size_t size);
ssize_t protocol_output(Protocol* p, const uint8_t** bytes);
