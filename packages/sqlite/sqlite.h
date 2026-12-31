int axsqlite_open(const char *path, int size);
int axsqlite_rows(int pool, const char *sql, const char *value);
int axsqlite_close(int pool);
long long axsqlite_scalar(int pool, const char *sql, const char *value);
int axsqlite_len(long long handle);
int axsqlite_byte(long long handle, int index);
int axsqlite_free(long long handle);
