#include "../textobs.h"
#include <stdio.h>
#include <stdlib.h>

#define CHECK(expr) do {                                              \
    if (!(expr)) {                                                    \
        fprintf(stderr, "line %d: %s\n", __LINE__, #expr);           \
        exit(EXIT_FAILURE);                                           \
    }                                                                 \
} while (0)

static const char invalid[] = "a\xff";

static void check_text(void) {
    const char *text = "猫🙂";
    CHECK(utf8_count("") == 0);
    CHECK(utf8_count("e\u0301👩\u200d💻") == 5);
    CHECK(grapheme_count("e\u0301👩\u200d💻") == 2);
    CHECK(utf8_count(invalid) == -1);
    CHECK(grapheme_count(invalid) == -1);
    CHECK(utf8_count(NULL) == -1);
    CHECK(utf8_scalar(invalid, 0) == -1);
    CHECK(utf8_next(invalid, 0) == -1);
    CHECK(utf8_scalar(text, 0) == 0x732b);
    CHECK(utf8_next(text, 0) == 3);
    CHECK(utf8_scalar(text, 3) == 0x1f642);
    CHECK(utf8_next(text, 3) == 7);
    CHECK(utf8_scalar(text, 7) == -2);
    CHECK(utf8_next(text, 7) == -2);
    const int bad_offsets[] = {-1, 1, 4, 8};
    for (size_t i = 0; i < sizeof bad_offsets / sizeof *bad_offsets; ++i) {
        CHECK(utf8_scalar(text, bad_offsets[i]) == -1);
        CHECK(utf8_next(text, bad_offsets[i]) == -1);
    }
}

static void check_regex(void) {
    CHECK(regex_find("\\d+", "猫42") == 3);
    CHECK(regex_match("\\d+", "猫42") == 1);
    CHECK(regex_find("^42", "猫42") == -2);
    CHECK(regex_match("^42", "猫42") == 0);
    CHECK(regex_find("[", "猫") == -1);
    CHECK(regex_match("[", "猫") == -1);
    CHECK(regex_find(invalid, "") == -1);
    CHECK(regex_match(".", invalid) == -1);
}

static void check_logs(void) {
    CHECK(log_json("info", "numbers", "{\n\"id\":18446744073709551617,\r\n\"amount\":1234567890.12345678}") == 0);
    CHECK(log_json(" ", "test", "{}") == -1);
    CHECK(log_json("info", invalid, "{}") == -1);
    CHECK(log_json("info", "test", "{") == -1);
    CHECK(log_json("info", "test", "[]") == -1);
    CHECK(log_json("warn", "猫 \"quoted\"\n\\end", "{\"data\":[true,null,\"a\\tb\"]}") == 0);
}

static void check_metrics(void) {
    CHECK(counter_add("requests", 2147483647) == 0);
    CHECK(gauge_set("active", 3) == 0);
    CHECK(metrics_emit() == 0);
    CHECK(counter_add("requests", 2) == 0);
    CHECK(gauge_set("active", -4) == 0);
    CHECK(counter_add("requests", -1) == -1);
    CHECK(counter_add("active", 1) == -1);
    CHECK(gauge_set("requests", 1) == -1);
    CHECK(counter_add(" ", 1) == -1);
    CHECK(gauge_set("", 0) == -1);
    CHECK(metrics_emit() == 0);
}

int main(void) {
    check_text();
    check_regex();
    check_logs();
    check_metrics();
    return EXIT_SUCCESS;
}
