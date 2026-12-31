int axredis_open(const char *host, int port, int size);
int axredis_open_tls(const char *host, int port, int size, const char *ca_file, const char *server_name);
int axredis_set(int pool, const char *key, const char *value);
int axredis_matches(int pool, const char *key, const char *value);
int axredis_del(int pool, const char *key);
int axredis_close(int pool);
long long axredis_get(int pool, const char *key);
int axredis_len(long long handle);
int axredis_byte(long long handle, int index);
int axredis_free(long long handle);

long long axredis_prepare(const char *name, int argc);
int axredis_bind(long long command, int index, const char *value);
long long axredis_execute(int pool, long long command);
int axredis_command_free(long long command);

long long axredis_multi(int pool);
int axredis_queue(long long tx, long long command);
long long axredis_exec(long long tx);
int axredis_discard(long long tx);

int axredis_reply_type(long long reply);
int axredis_reply_count(long long reply);
long long axredis_reply_at(long long reply, int index);
long long axredis_reply_integer(long long reply);
int axredis_reply_len(long long reply);
int axredis_reply_byte(long long reply, int index);
int axredis_reply_free(long long reply);
