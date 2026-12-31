#ifndef AXIOM_HTTPS_INTERNAL_H
#define AXIOM_HTTPS_INTERNAL_H

#include "https.h"
#include <curl/curl.h>

struct response {
    CURLcode error;
    long status;
    unsigned char *body;
    size_t size, capacity;
};

enum transport { DEFAULT_GET, TLS13_GET, H2_GET, WSS };

CURLcode https_configure(CURL **handle, const char *url, const char *ca_file,
                         enum transport mode, long timeout_ms, struct response *r);
CURLcode https_result(CURL *curl, enum transport mode, struct response *r);
void https_disconnect(CURL *curl);

#endif
