int axpg_query(const char *conninfo, const char *sql, const char *value);
int axpg_open(const char *conninfo, int size);
int axpg_rows(int pool, const char *sql, const char *value);
int axpg_close(int pool);
long long axpg_scalar(int pool, const char *sql, const char *value);
int axpg_len(long long handle);
int axpg_byte(long long handle, int index);
int axpg_free(long long handle);
