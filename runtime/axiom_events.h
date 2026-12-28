#pragma once

enum AxWatch { AX_LISTENER, AX_CLIENT, AX_REARM };

#if defined(__linux__)
#include <sys/epoll.h>
#define AX_EVENT_QUEUE
typedef struct epoll_event AxEvent;

static int ax_queue_open(void) { return epoll_create1(0); }
static int ax_event_fd(AxEvent event) { return event.data.fd; }
static int ax_watch(int queue, int fd, enum AxWatch mode) {
    AxEvent event = { .events = EPOLLIN, .data.fd = fd };
    if (mode != AX_LISTENER) event.events |= EPOLLONESHOT;
    return epoll_ctl(queue, mode == AX_REARM ? EPOLL_CTL_MOD : EPOLL_CTL_ADD, fd, &event);
}
static int ax_wait(int queue, AxEvent* events, int count) {
    return epoll_wait(queue, events, count, 5000);
}
#elif defined(__APPLE__)
#include <sys/event.h>
#include <sys/time.h>
#define AX_EVENT_QUEUE
typedef struct kevent AxEvent;

static int ax_queue_open(void) { return kqueue(); }
static int ax_event_fd(AxEvent event) { return (int)event.ident; }
static int ax_watch(int queue, int fd, enum AxWatch mode) {
    AxEvent event;
    int flags = EV_ADD | EV_ENABLE;
    if (mode != AX_LISTENER) flags |= EV_ONESHOT;
    EV_SET(&event, (uintptr_t)fd, EVFILT_READ, flags, 0, 0, NULL);
    return kevent(queue, &event, 1, NULL, 0, NULL);
}
static int ax_wait(int queue, AxEvent* events, int count) {
    struct timespec timeout = {5, 0};
    return kevent(queue, NULL, 0, events, count, &timeout);
}
#else
#include <poll.h>
#endif
