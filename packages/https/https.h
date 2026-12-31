#ifndef AXIOM_HTTPS_H
#define AXIOM_HTTPS_H

typedef void *https_response;
https_response https_open(const char *url, const char *ca_file);
https_response https_tls13(const char *url, const char *ca_file);
https_response https_h2(const char *url, const char *ca_file);
https_response https_websocket(const char *url, const char *ca_file, const char *message);

typedef struct https_request_state *https_request;
https_request https_start(const char *url, const char *ca_file, void *scope, long long timeout_ms);
https_request https_start_tls13(const char *url, const char *ca_file, void *scope, long long timeout_ms);
https_request https_start_h2(const char *url, const char *ca_file, void *scope, long long timeout_ms);
long long https_poll(https_request request);
long long https_wait_for(https_request request, long long wait_ms);
https_response https_take_response(https_request request);
void https_request_release(https_request request);

typedef struct ws_state *https_session;
https_session https_ws_connect(const char *url, const char *ca_file, long long timeout_ms);
long long https_ws_error(https_session session);
long long https_ws_send(https_session session, const char *message);
https_response https_ws_receive(https_session session);
long long https_ws_close(https_session session);
void https_ws_release(https_session session);

long long https_error(https_response response);
long long https_status(https_response response);
long long https_size(https_response response);
long long https_byte(https_response response, long long index);
void https_release(https_response response);

#endif
