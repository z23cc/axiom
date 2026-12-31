int axredis_open(const char *host, int port, int size);
int axredis_set(int pool, const char *key, const char *value);
int axredis_matches(int pool, const char *key, const char *value);
int axredis_del(int pool, const char *key);
int axredis_close(int pool);
long long axredis_get(int pool, const char *key);
int axredis_len(long long handle);
int axredis_byte(long long handle, int index);
int axredis_free(long long handle);
