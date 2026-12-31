#include <node_api.h>
#include "libadd.h"

static napi_value add(napi_env env, napi_callback_info info) {
    size_t argc = 2;
    napi_value args[2], result;
    int64_t a, b;
    bool exact;
    if (napi_get_cb_info(env, info, &argc, args, NULL, NULL) != napi_ok ||
        argc != 2 ||
        napi_get_value_bigint_int64(env, args[0], &a, &exact) != napi_ok || !exact ||
        napi_get_value_bigint_int64(env, args[1], &b, &exact) != napi_ok || !exact) {
        napi_throw_type_error(env, NULL, "expected two signed 64-bit BigInts");
        return NULL;
    }
    if (napi_create_bigint_int64(env, ax_add(a, b), &result) != napi_ok)
        return NULL;
    return result;
}

NAPI_MODULE_INIT() {
    napi_value fn;
    if (napi_create_function(env, "ax_add", NAPI_AUTO_LENGTH, add, NULL, &fn) != napi_ok ||
        napi_set_named_property(env, exports, "ax_add", fn) != napi_ok)
        return NULL;
    return exports;
}
