#ifndef AXIOM_HTTPS_H
#define AXIOM_HTTPS_H

typedef void *https_response;
https_response https_open(const char *url, const char *ca_file);
long long https_error(https_response response);
long long https_status(https_response response);
long long https_size(https_response response);
long long https_byte(https_response response, long long index);
void https_release(https_response response);

#endif
