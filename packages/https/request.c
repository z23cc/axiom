#define _POSIX_C_SOURCE 200809L
#include "https_internal.h"
#include <limits.h>
#include <stdlib.h>
#include <time.h>

// Native runtime ABI. A watch retains the scope and owns the cancellation fd.
extern void *axiom_cancel_watch(void *scope);
extern int axiom_cancel_fd(void *watch);
extern int axiom_cancel_remaining_ms(void *scope);
extern void axiom_cancel_unwatch(void *watch);
extern void ax_ws_enter_blocking(void);
extern void ax_ws_leave_blocking(void);

struct https_request_state {
    CURL *curl;
    CURLM *multi;
    enum transport mode;
    struct response *result;
    void *scope, *watch;
    long long deadline;
    int scope_first;
};

static long long now_ns(void) {
    struct timespec now;
    clock_gettime(CLOCK_MONOTONIC, &now);
    return (long long)now.tv_sec * 1000000000 + now.tv_nsec;
}

static int remaining_ms(long long deadline) {
    long long left = deadline - now_ns();
    return left <= 0 ? 0 : (int)((left + 999999) / 1000000);
}

// A non-null multi owns exactly one attached easy handle until completion or drop.
static void complete(https_request q, CURLcode code) {
    q->result->error = code;
    if (q->multi) {
        curl_multi_remove_handle(q->multi, q->curl);
        curl_multi_cleanup(q->multi);
        q->multi = NULL;
    }
    https_disconnect(q->curl);
    q->curl = NULL;
    axiom_cancel_unwatch(q->watch);
    q->watch = NULL;
}

static CURLcode prepare(https_request q, const char *url, const char *ca_file,
                        void *scope, long long timeout_ms) {
    if (!scope || timeout_ms < 0 || timeout_ms > INT_MAX)
        return CURLE_BAD_FUNCTION_ARGUMENT;
    q->scope = scope;
    int cap = axiom_cancel_remaining_ms(scope);
    q->deadline = now_ns() + timeout_ms * 1000000;
    q->scope_first = cap >= 0 && cap <= timeout_ms;
    if (!cap)
        return CURLE_ABORTED_BY_CALLBACK;
    if (!timeout_ms)
        return CURLE_OPERATION_TIMEDOUT;
    q->watch = axiom_cancel_watch(scope);
    if (!q->watch)
        return CURLE_FAILED_INIT;
    CURLcode code = https_configure(&q->curl, url, ca_file, q->mode, (long)timeout_ms, q->result);
    if (code)
        return code;
    // Without asynchronous DNS even curl_multi_perform can block inside getaddrinfo.
    if (!(curl_version_info(CURLVERSION_NOW)->features & CURL_VERSION_ASYNCHDNS))
        return CURLE_NOT_BUILT_IN;
    CURLM *multi = curl_multi_init();
    if (!multi)
        return CURLE_OUT_OF_MEMORY;
    if (curl_multi_add_handle(multi, q->curl) != CURLM_OK) {
        curl_multi_cleanup(multi);
        return CURLE_FAILED_INIT;
    }
    q->multi = multi;
    return CURLE_OK;
}

static https_request start(const char *url, const char *ca_file, void *scope,
                           long long timeout_ms, enum transport mode) {
    https_request q = calloc(1, sizeof *q);
    if (!q)
        return NULL;
    q->mode = mode;
    q->result = calloc(1, sizeof *q->result);
    if (!q->result) {
        free(q);
        return NULL;
    }
    CURLcode code = prepare(q, url, ca_file, scope, timeout_ms);
    if (code)
        complete(q, code);
    return q;
}

https_request https_start(const char *url, const char *ca_file, void *scope, long long timeout_ms) {
    return start(url, ca_file, scope, timeout_ms, DEFAULT_GET);
}

https_request https_start_tls13(const char *url, const char *ca_file, void *scope, long long timeout_ms) {
    return start(url, ca_file, scope, timeout_ms, TLS13_GET);
}

https_request https_start_h2(const char *url, const char *ca_file, void *scope, long long timeout_ms) {
    return start(url, ca_file, scope, timeout_ms, H2_GET);
}

// Preserve which deadline wins even if the caller polls after both have passed.
static int budget(https_request q) {
    int cap = axiom_cancel_remaining_ms(q->scope);
    int left = remaining_ms(q->deadline);
    if (!cap && (q->scope_first || left))
        complete(q, CURLE_ABORTED_BY_CALLBACK);
    else if (!left)
        complete(q, CURLE_OPERATION_TIMEDOUT);
    else
        return cap < 0 || left < cap ? left : cap;
    return 0;
}

long long https_poll(https_request q) {
    if (!q || !q->multi || !budget(q))
        return 1;
    int running;
    CURLMcode status = curl_multi_perform(q->multi, &running);
    if (!budget(q))
        return 1;
    if (status != CURLM_OK) {
        complete(q, CURLE_FAILED_INIT);
        return 1;
    }
    if (running)
        return 0;
    int queued;
    CURLMsg *msg = curl_multi_info_read(q->multi, &queued);
    CURLcode code = msg && msg->msg == CURLMSG_DONE ? msg->data.result : CURLE_FAILED_INIT;
    if (!code)
        code = https_result(q->curl, q->mode, q->result);
    complete(q, code);
    return 1;
}

long long https_wait_for(https_request q, long long wait_ms) {
    if (wait_ms <= 0)
        return https_poll(q);
    if (wait_ms > INT_MAX)
        wait_ms = INT_MAX;
    long long until = now_ns() + wait_ms * 1000000;
    while (!https_poll(q)) {
        int left = budget(q);
        if (!left)
            return 1;
        int wait = remaining_ms(until);
        if (!wait)
            return 0;
        struct curl_waitfd wake = {axiom_cancel_fd(q->watch), CURL_WAIT_POLLIN, 0};
        ax_ws_enter_blocking();
        CURLMcode status = curl_multi_poll(q->multi, &wake, 1, wait < left ? wait : left, NULL);
        ax_ws_leave_blocking();
        if (status != CURLM_OK) {
            complete(q, CURLE_FAILED_INIT);
            return 1;
        }
    }
    return 1;
}

https_response https_take_response(https_request q) {
    if (!q)
        return NULL;
    if (q->multi || !q->result) {
        struct response *error = calloc(1, sizeof *error);
        if (error)
            error->error = q->multi ? CURLE_AGAIN : CURLE_BAD_FUNCTION_ARGUMENT;
        return error;
    }
    struct response *result = q->result;
    q->result = NULL;
    return result;
}

void https_request_release(https_request q) {
    if (q) {
        if (q->multi)
            complete(q, CURLE_ABORTED_BY_CALLBACK);
        https_release(q->result);
        free(q);
    }
}
