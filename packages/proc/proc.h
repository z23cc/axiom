#ifndef AXIOM_PROC_H
#define AXIOM_PROC_H

long long proc_env_has(const char *name);
const char *proc_env_get(const char *name);
long long proc_env_set(const char *name, const char *value);
long long proc_env_unset(const char *name);
long long proc_argc(void);
const char *proc_arg(long long index);
long long proc_find(const char *flag);
const char *proc_value(const char *flag);

typedef void *proc_child;
proc_child proc_open(const char *program);
long long proc_add(proc_child child, const char *arg);
long long proc_spawn(proc_child child);
long long proc_pid(proc_child child);
long long proc_signal(proc_child child, long long number);
long long proc_wait(proc_child child, const char *input);
long long proc_status(proc_child child);
long long proc_size(proc_child child, long long stream);
long long proc_byte(proc_child child, long long stream, long long index);
const char *proc_text(proc_child child, long long stream);
void proc_release(proc_child child);
#endif
