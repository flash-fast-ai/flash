// Compares the fast paths of the runtime with slow and simple ways to do the
// same, on random input. Text ends exactly where its memory ends, so with
// `-fsanitize=address` reading too far is found as well.
// Built and run by `runtime_fast_paths` in cli/tests/programs.rs:
//   check [seed] [rounds]

#include "powers.h"
#include "flash_rt.c"
#include "regex.c"

static uint64_t state;
static uint32_t rnd(uint32_t n) {
    state ^= state << 13, state ^= state >> 7, state ^= state << 17;
    return (uint32_t)((state >> 20) % n);
}

static void wrong(const char *what, const Str *s, const char *more) {
    printf("%s differs for %lld bytes: ", what, (long long)s->len);
    for (int64_t i = 0; i < s->len; i++) printf(s->data[i] >= ' ' && s->data[i] < 127 && s->data[i] != '\\' ? "%c" : "\\x%02x", (unsigned char)s->data[i]);
    printf("\n%s\n", more);
    exit(1);
}

// Text in memory of its own that is never counted.
static Str *text(const char *p, size_t n) {
    Str *s = malloc(sizeof(Str) + n);
    s->rc = -1, s->len = s->cap = (int64_t)n;
    memcpy(s->data, p, n);
    return s;
}
static int same(const Str *a, const Str *b) { return a->len == b->len && !memcmp(a->data, b->data, (size_t)a->len); }

static char buf[4096];
static size_t used;
static void say(const char *s) {
    size_t n = strlen(s);
    if (used + n < sizeof buf) memcpy(buf + used, s, n), used += n;
}
static void digits_of(int most) {
    char d[2] = {0};
    for (int n = (int)rnd((uint32_t)most) + 1; n; n--) d[0] = (char)('0' + (rnd(4) ? rnd(10) : 0)), say(d);
}

// ---- Text ----

static int valid(const Str *s) {
    for (int64_t i = 0; i < s->len;) {
        uint32_t c;
        char again[4];
        unsigned char u = (unsigned char)s->data[i];
        int n = u < 0x80 ? 1 : u < 0xC2 ? 9 : u < 0xE0 ? 2 : u < 0xF0 ? 3 : u < 0xF5 ? 4 : 9;
        if (i + n > s->len) return 0;
        for (int k = 1; k < n; k++)
            if ((s->data[i + k] & 0xC0) != 0x80) return 0;
        decode(s->data + i, &c);
        if (encode(c, again) != n || memcmp(again, s->data + i, (size_t)n) || c > 0x10FFFF || (c >= 0xD800 && c < 0xE000)) return 0;
        i += n;
    }
    return 1;
}

static void check_text(void) {
    static const char *part[] = {"é", "€", "😀", "\xFF", "\xC3", "\xE2\x82", "\xED\xA0\x80", "\xF0\x9F", "\xC0\x80", "\n", "\r\n"};
    used = 0;
    // Often a multiple of 64 bytes, where the fast loop ends.
    size_t want = rnd(3) ? 64 * rnd(5) : rnd(300);
    int odd = rnd(3) ? (int)rnd(40) + 2 : 1 << 30;
    while (used < want) {
        const char *p = rnd((uint32_t)odd) ? "a" : part[rnd(11)];
        if (used + strlen(p) > want) p = "b";
        say(p);
    }
    Str *s = text(buf, used), *a = utf8(s);
    if (!valid(a)) wrong("utf8: the result", s, "");
    if (valid(s) && a != s) wrong("utf8: valid text", s, "");
    // The same text at another distance from the 64 byte steps.
    size_t before = rnd(63) + 1;
    memmove(buf + before, buf, used);
    memset(buf, 'x', before);
    Str *t = text(buf, used + before), *b = utf8(t);
    if (b->len != a->len + (int64_t)before || memcmp(b->data + before, a->data, (size_t)a->len)) wrong("utf8: moved text", s, "");
    for (int64_t i = 0; i < s->len; i++) {
        const char *nl = memchr(s->data + i, '\n', (size_t)(s->len - i));
        if (flash_rt_line_end(s, i) != (nl ? nl - s->data + 1 : s->len)) wrong("line_end", s, "");
    }
    str_drop(a), str_drop(b), free(s), free(t);
}

// ---- Numbers ----

static void number(void) {
    static const char *known[] = {"9223372036854775807", "9223372036854775808", "-9223372036854775808", "-9223372036854775809", "18446744073709551616",
                                  "4.9e-324", "2.4703282292062327e-324", "2.4703282292062328e-324", "2.2250738585072011e-308", "2.2250738585072014e-308",
                                  "1.7976931348623157e308", "1.7976931348623159e308", "9007199254740993", "9007199254740992.5", "0.1", "-0", "-0.0", "1e23", "8.5e22", "1e400", "1e-400"};
    if (!rnd(12)) {
        say(known[rnd(21)]);
        return;
    }
    if (!rnd(3)) say("-");
    digits_of(rnd(4) ? 6 : 24);
    if (rnd(3)) say("."), digits_of(rnd(4) ? 6 : 24);
    if (!rnd(4)) say(rnd(2) ? "e" : "E"), say(rnd(3) ? "" : rnd(2) ? "-" : "+"), digits_of(rnd(5) ? 2 : 4);
}

static void check_number(void) {
    used = 0;
    number();
    int good = rnd(8) != 0;
    if (!good) {
        static const char odd[] = " +-.eExX_,0a\n\r";
        size_t at = rnd((uint32_t)used + 1);
        memmove(buf + at + 1, buf + at, used - at);
        buf[at] = odd[rnd(14)];
        used++;
    }
    buf[used] = 0;
    size_t n = used;
    char *end;
    double want = strtod(buf, &end), f = 0, g = 0;
    Str *s = text(buf, n);
    int ok = flash_rt_parse_f64(s, &f);
    if (good && (!ok || memcmp(&f, &want, 8))) wrong("parse f64", s, "");
    if (ok && (end != buf + n || memcmp(&f, &want, 8))) wrong("parse f64: more than strtod reads", s, "");
    errno = 0;
    long long whole = strtoll(buf, &end, 10);
    int fits = n && end == buf + n && !errno && !isspace((unsigned char)buf[0]);
    int64_t v = 0, w = 0;
    if (flash_rt_parse_i64(s, &v) != fits || (fits && v != whole)) wrong("parse i64", s, "");
    free(s);

    // The same as a line of a longer text.
    size_t before = rnd(3);
    memmove(buf + before, buf, n);
    memset(buf, '\n', before);
    used = before + n;
    say(rnd(3) ? "\n" : rnd(2) ? "\r\n" : "");
    if (rnd(2)) say("12345678 and some more text, so that sixty-four bytes can be read from here\n");
    s = text(buf, used);
    int64_t line_end = flash_rt_line_end(s, (int64_t)before);
    Str *line = flash_rt_line_at(s, (int64_t)before, line_end);
    f = 0, v = 0;
    ok = flash_rt_parse_f64(line, &f);
    if (flash_rt_parse_f64_line(s, (int64_t)before, line_end, &g) != ok || (ok && memcmp(&f, &g, 8))) wrong("a line as f64", s, "");
    ok = flash_rt_parse_i64(line, &v);
    if (flash_rt_parse_i64_line(s, (int64_t)before, line_end, &w) != ok || (ok && v != w)) wrong("a line as i64", s, "");
    str_drop(line), free(s);
}

// ---- Json ----

static const char *names[] = {"a", "b", "id", "name", "a longer name", "x\\u0041", "\\n", "é"};
static const char *plain[] = {"a", "b", "id", "name", "a longer name", "xA", "\n", "é"};

static void space(void) {
    if (!rnd(6)) say(rnd(2) ? " " : "\n  \t");
}
static void value(int depth) {
    static const char *words[] = {"true", "false", "null", "\"\"", "\"some text\"", "\"\\u00e9\\ud83d\\ude00\\\\\"", "\"a \\\"quoted\\\" word\"", "\"é\"", "[]", "{}"};
    space();
    int kind = (int)rnd(depth > 0 ? 8 : 4);
    if (kind == 0) {
        size_t at = used;
        number();
        // Json has no 007.
        char *p = buf + at + (buf[at] == '-');
        if (*p == '0' && isdigit((unsigned char)p[1])) *p = '3';
    } else if (kind < 4) {
        say(words[rnd(10)]);
    } else {
        int obj = kind > 5, first = (int)rnd(8), order = (int)rnd(3);
        say(obj ? "{" : "[");
        for (int i = 0, n = (int)rnd(6); i < n; i++) {
            if (i) say(",");
            space();
            if (obj) say("\""), say(names[order ? (first + i) % 8 : rnd(8)]), say("\""), space(), say(":");
            value(depth - 1);
        }
        say(obj ? "}" : "]");
    }
    space();
}

static char desc[1024];
static void describe(int depth) {
    int kind = depth > 0 ? (int)rnd(4) : 0;
    if (kind == 0) strcat(desc, "*");
    if (kind == 1) strcat(desc, "["), describe(depth - 1);
    if (kind < 2) return;
    strcat(desc, "{");
    int from = (int)rnd(8);
    for (int i = 0, n = (int)rnd(4); i < n; i++) {
        const char *k = plain[(from + i) % 8];
        sprintf(desc + strlen(desc), "%zu:%s", strlen(k), k);
        describe(depth - 1);
    }
    strcat(desc, "}");
}

// Is all that the program uses the same?
static int agree(Json *full, Json *part, const Want *w) {
    if (w->kind == WANT_ALL) return flash_rt_json_eq(full, part);
    if (j_tag(full) != j_tag(part)) return 0;
    if (j_tag(full) < J_LIST) return flash_rt_json_eq(full, part);
    if (w->kind == WANT_EACH) {
        if (full->len != part->len) return 0;
        for (int64_t i = 0; i < full->len; i++)
            if (!agree(j_items(full)[i], j_items(part)[i], w->each)) return 0;
        return 1;
    }
    if (j_tag(full) == J_LIST) return 1;
    for (int32_t k = 0; k < w->n; k++) {
        int64_t i = j_find(full, w->keys[k].key), j = j_find(part, w->keys[k].key);
        if ((i < 0) != (j < 0) || (i >= 0 && !agree(j_items(full)[i], j_items(part)[j], w->keys[k].value))) return 0;
    }
    return 1;
}
static void forget(Want *w) {
    if (w->each) forget(w->each);
    for (int32_t k = 0; k < w->n; k++) forget(w->keys[k].value);
    free(w->keys), free(w);
}

static void check_json(void) {
    used = 0;
    value(4);
    if (!rnd(3)) {
        static const char odd[] = "\"\\{}[]:,x0-.e \n\x01";
        for (int n = (int)rnd(2) + 1; n; n--) {
            size_t at = rnd((uint32_t)used);
            if (rnd(2)) buf[at] = odd[rnd(16)];
            else used -= rnd((uint32_t)(used - at));
            if (!used) used = 1;
        }
    }
    *desc = 0;
    describe(4);
    Str *s = text(buf, used);
    const char *p = desc;
    Want *w = want_read(&p);
    Json *full = json_parse(s, NULL);
    Str *problem = last_error;
    inc(problem);
    Json *part = json_parse(s, w);
    if (!full != !part) wrong("json: whether it is right", s, desc);
    if (!full && !same(problem, last_error)) wrong("json: the problem", s, desc);
    if (full && !agree(full, part, w)) wrong("json", s, desc);
    if (full) j_drop(full), j_drop(part);
    str_drop(problem), forget(w), free(s);
}

// ---- Patterns ----

static void pattern(int depth) {
    static const char *atoms[] = {"a", "b", "ab", "foo", "\\d", "\\w", "[ab]", "[^a]", ".", "\\b", "^", "$", " ", "é", "[a-c]", "\\s", "\\B", "id=", "\\n"};
    static const char *times[] = {"", "", "", "*", "+", "?", "*?", "+?", "{2}", "{1,3}", "??"};
    for (int n = (int)rnd(4) + 1; n; n--) {
        if (depth > 0 && !rnd(4)) {
            say(rnd(2) ? "(" : "(?:");
            pattern(depth - 1);
            while (!rnd(3)) say("|"), pattern(depth - 1);
            say(")");
            say(times[rnd(11)]);
        } else {
            uint32_t k = rnd(19);
            say(atoms[k]);
            if (k != 9 && k != 10 && k != 11 && k != 16) say(times[rnd(11)]);
        }
    }
}

static uint64_t *other_bits;
static int64_t other_cap;
// Marks stay between searches, so each way has its own.
static void swap_marks(void) {
    uint64_t *bits = re_bits;
    int64_t cap = re_bits_cap;
    re_bits = other_bits, re_bits_cap = other_cap;
    other_bits = bits, other_cap = cap;
}

static void check_pattern(void) {
    static const char *parts[] = {"a", "b", "ab", "foo", "7", "12", " ", "\n", "é", "id=", "c", "_", "aaaa"};
    used = 0;
    pattern(2);
    if (rnd(2)) say("|"), pattern(1);
    Str *pat = text(buf, used);
    Regex *re = re_get(pat, "", 0, 0);
    if (re->ncode > 400) {
        free(pat);
        return;
    }
    int loops = 0;
    for (int32_t pc = 0; pc < re->ncode; pc++) loops |= re->code[pc].loop != 0;
    for (int round = 0; round < 6; round++) {
        used = 0;
        for (int n = (int)rnd(rnd(2) ? 12 : 150); n; n--) say(parts[rnd(13)]);
        Str *s = text(buf, used);
        re->tries = 1000;  // Use the quick table from the start.
        Match m, r;
        // Two slower ways: all choices at once, and without looking ahead. The
        // first is not exact for repeats of what can be empty, as in `(a?)*`.
        int32_t heads = re->heads;
        int64_t at = 0, more = 0;
        re_begin(&m, re, s);
        for (;;) {
            int found = re_search(&m, at, (int)more);
            for (int way = loops; way < 2; way++) {
                swap_marks();
                re->heads = 0;
                re->tries = INT32_MIN;
                re_begin(&r, re, s);
                int slow = way ? re_search(&r, at, (int)more) : re_parallel(&r, at, (int)more);
                size_t marks = way ? (size_t)(2 * re->groups + 2) : 2;
                re->heads = heads;
                re->tries = 1000;
                if (found != slow || (found && memcmp(m.cap, r.cap, marks * sizeof *m.cap))) {
                    char note[2000];
                    snprintf(note, sizeof note, "pattern %.*s from %lld: %d %lld..%lld, not %d %lld..%lld (way %d)", (int)pat->len, pat->data, (long long)at,
                             found, (long long)m.cap[0], (long long)m.cap[1], slow, (long long)r.cap[0], (long long)r.cap[1], way);
                    wrong("a match", s, note);
                }
                re_clear(&r, 0);
                swap_marks();
            }
            if (!found) break;
            at = m.cap[1], more = m.cap[0] == at;
        }
        re_clear(&m, 0);
        free(s);
    }
    free(pat);
}

int main(int argc, char **argv) {
    uint64_t seed = argc > 1 ? strtoull(argv[1], NULL, 10) : 1;
    int64_t rounds = argc > 2 ? atoll(argv[2]) : 20000;
    state = seed * 0x9E3779B97F4A7C15 + 1;
    for (int64_t i = 0; i < rounds; i++) {
        check_text();
        for (int k = 0; k < 10; k++) check_number();
        for (int k = 0; k < 3; k++) check_json();
        check_pattern();
    }
    // The last error message is still in use.
    str_drop(last_error);
    if (flash_rt_live) return printf("%lld objects are left\n", (long long)flash_rt_live), 1;
    printf("ok\n");
    return 0;
}
