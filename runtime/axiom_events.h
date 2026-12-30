#pragma once

#if defined(__linux__)
#include <sys/epoll.h>
#define AX_EVENT_QUEUE
typedef struct epoll_event AxEvent;

static inline int ax_queue_open(void) { return epoll_create1(0); }
#elif defined(__APPLE__)
#include <sys/event.h>
#include <sys/time.h>
#define AX_EVENT_QUEUE
typedef struct kevent AxEvent;

static inline int ax_queue_open(void) { return kqueue(); }
#else
#include <poll.h>
#endif
