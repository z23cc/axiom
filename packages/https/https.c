#include "https.h"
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

https_response https_open(const char *url, const char *ca_file) {
    struct response *r = calloc(1, sizeof *r);
    if (!r)
        return NULL;
    if (!url || strncasecmp(url, "https://", 8)) {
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
    SET(PROTOCOLS_STR, "https");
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
done:
    if (curl)
        curl_easy_cleanup(curl);
    curl_global_cleanup();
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
