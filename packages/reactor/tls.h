#pragma once
#include <stdint.h>

void* axiom_tls_listen(uint64_t port, const char* cert, const char* key);
uint64_t axiom_tls_port(void* server);
uint64_t axiom_tls_wait_for(void* server, void* scope, uint64_t timeout_ms);
uint64_t axiom_tls_status(void* server);
const char* axiom_tls_method(void* server);
const char* axiom_tls_path(void* server);
const char* axiom_tls_body(void* server);
uint64_t axiom_tls_reply(void* server, uint64_t status, const char* text);
uint64_t axiom_tls_shutdown(void* server, uint64_t timeout_ms);
void axiom_tls_close(void* server);
