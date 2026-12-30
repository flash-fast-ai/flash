// The FLASH runtime. Compiled once per machine and linked into every program.
// Needs only libc.
//
// Heap values (str, lists, maps, json) are pointers to an object that starts
// with a reference count and a length. A negative count marks an object that
// is never freed: literals and the shared empty value. Values are copied on
// write, so an object with count 1 may be changed in place.
// Rules: specs/memory-model.md.

#include <stddef.h>
#include <ctype.h>
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <math.h>
#include <poll.h>
#include <signal.h>
#include <spawn.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
#ifdef __ARM_NEON
#include <arm_neon.h>
#endif

extern char **environ;

typedef struct {
    int64_t rc, len, cap;
    char data[];
} Obj;

typedef Obj Str;
typedef void (*Each)(void *);

// The empty string, list and map; all fields but the count are zero.
int64_t flash_rt_empty[16] = {-1};
#define EMPTY ((Obj *)flash_rt_empty)

int64_t flash_rt_live;  // Heap objects in use, for the leak check in tests.

// ---- Output ----

static char out_buf[1 << 15];
static size_t out_used;
static int out_failed;
static int out_tty = -1;
static Str *sink;  // Set while text is formatted into a string.

#define IO_MAX ((size_t)1 << 30)  // macOS refuses to read or write 2 GB at once.
static size_t io_size(size_t n) { return n < IO_MAX ? n : IO_MAX; }

// After a failed read or write: whether to try again. Waits if the other side
// made the file non-blocking and it is not ready.
static int again(int fd, short events) {
    if (errno == EINTR) return 1;
    if (errno != EAGAIN) return 0;
    struct pollfd p = {fd, events, 0};
    poll(&p, 1, -1);
    return 1;
}

static int write_all(int fd, const char *p, size_t n) {
    while (n > 0) {
        ssize_t w = write(fd, p, io_size(n));
        if (w < 0) {
            if (again(fd, POLLOUT)) continue;
            return 0;
        }
        p += w;
        n -= (size_t)w;
    }
    return 1;
}

static void flush(void) {
    if (!write_all(STDOUT_FILENO, out_buf, out_used)) out_failed = 1;
    out_used = 0;
}

_Noreturn static void die(const char *msg, const char *file, int32_t line, int32_t col) {
    flush();
    fprintf(stderr, "panic: %s\n  at %s:%d:%d\n", msg, file, line, col);
    exit(101);
}

_Noreturn static void fatal(const char *msg) {
    flush();
    fprintf(stderr, "panic: %s\n", msg);
    exit(101);
}

// ---- Objects ----

static void *mem(void *p, size_t n) {
    p = realloc(p, n ? n : 1);
    if (!p) fatal("out of memory");
    return p;
}

// Small blocks, which programs make by the million, come from here: one list of
// unused blocks for each size. They are kept for later blocks of that size.
// Whoever gives a block back knows its size. Programs have one thread.
// Optimized programs use the list directly: `block` in backend/llvm.rs.
enum { SMALL = 256 };
struct Unused {
    struct Unused *next;
} *flash_rt_unused[SMALL / 8 + 1];
#define unused flash_rt_unused
static char *fresh, *fresh_end;

static void *block(size_t n) {
    if (n > SMALL) return mem(NULL, n);
    size_t kind = (n + 7) / 8;
    struct Unused *b = unused[kind];
    if (b) {
        unused[kind] = b->next;
        return b;
    }
    if ((size_t)(fresh_end - fresh) < kind * 8) {
        fresh = mem(NULL, 1 << 16);
        fresh_end = fresh + (1 << 16);
    }
    fresh += kind * 8;
    return fresh - kind * 8;
}

static void unblock(void *p, size_t n) {
    if (n > SMALL) {
        free(p);
        return;
    }
    if (!p) return;
    struct Unused *b = p;
    b->next = unused[(n + 7) / 8];
    unused[(n + 7) / 8] = b;
}

static void *reblock(void *p, size_t old, size_t n) {
    if (old > SMALL && n > SMALL) return mem(p, n);
    void *new = block(n);
    if (p) memcpy(new, p, old < n ? old : n);
    unblock(p, old);
    return new;
}

static Obj *obj_new(int64_t len, int64_t cap, int64_t size) {
    int64_t bytes;
    if (cap < 0 || __builtin_mul_overflow(cap, size, &bytes) || bytes > INT64_MAX - 64) fatal("out of memory");
    Obj *o = block(sizeof(Obj) + (size_t)bytes);
    o->rc = 1;
    o->len = len;
    o->cap = cap;
    flash_rt_live++;
    return o;
}

static void obj_free(Obj *o, int64_t size) {
    flash_rt_live--;
    unblock(o, sizeof(Obj) + (size_t)(o->cap * size));
}

static void inc(Obj *o) {
    if (o->rc >= 0) o->rc++;
}

static int dec(Obj *o) { return o->rc >= 0 && --o->rc == 0; }

Obj *flash_rt_list_new(int64_t len, int64_t size) { return len ? obj_new(len, len, size) : EMPTY; }

// Called when the count reaches zero.
void flash_rt_list_free(Obj *o, int64_t size, Each release) {
    if (release)
        for (int64_t i = 0; i < o->len; i++) release(o->data + i * size);
    obj_free(o, size);
}

// Returns an object that only the caller holds, with room for `extra` more.
Obj *flash_rt_list_own(Obj *o, int64_t extra, int64_t size, Each retain, Each release) {
    int64_t need = o->len + extra;
    if (o->rc == 1) {
        if (need <= o->cap) return o;
        int64_t cap = o->cap * 2 > need ? o->cap * 2 : need;
        int64_t bytes;
        if (cap < 4) cap = 4;
        if (__builtin_mul_overflow(cap, size, &bytes) || bytes > INT64_MAX - 64) fatal("out of memory");
        o = reblock(o, sizeof(Obj) + (size_t)(o->cap * size), sizeof(Obj) + (size_t)bytes);
        o->cap = cap;
        return o;
    }
    Obj *n = obj_new(o->len, need < 4 ? 4 : need, size);
    memcpy(n->data, o->data, (size_t)(o->len * size));
    if (retain)
        for (int64_t i = 0; i < n->len; i++) retain(n->data + i * size);
    if (dec(o)) flash_rt_list_free(o, size, release);
    return n;
}

static void slice_range(int64_t *lo, int64_t *hi, int64_t len, const char *file, int32_t line, int32_t col) {
    char msg[120];
    if (*hi == INT64_MAX) *hi = len;
    if (*lo < 0 || *hi < *lo || *hi > len) {
        snprintf(msg, sizeof msg, "range %lld..%lld is out of range, length %lld", (long long)*lo, (long long)*hi, (long long)len);
        die(msg, file, line, col);
    }
}

Obj *flash_rt_list_slice(Obj *o, int64_t lo, int64_t hi, int64_t size, Each retain, const char *file, int32_t line, int32_t col) {
    slice_range(&lo, &hi, o->len, file, line, col);
    Obj *n = flash_rt_list_new(hi - lo, size);
    memcpy(n->data, o->data + lo * size, (size_t)((hi - lo) * size));
    if (retain)
        for (int64_t i = 0; i < n->len; i++) retain(n->data + i * size);
    return n;
}

// ---- Strings ----

// `memcpy` for what is mostly short.
static inline void copy(char *to, const char *from, size_t n) {
    if (n > 32) {
        memcpy(to, from, n);
    } else if (n >= 16) {
        memcpy(to, from, 16);
        memcpy(to + n - 16, from + n - 16, 16);
    } else if (n >= 8) {
        memcpy(to, from, 8);
        memcpy(to + n - 8, from + n - 8, 8);
    } else if (n >= 4) {
        memcpy(to, from, 4);
        memcpy(to + n - 4, from + n - 4, 4);
    } else {
        for (size_t i = 0; i < n; i++) to[i] = from[i];
    }
}

static Str *str_new(const char *p, int64_t n) {
    if (n == 0) return EMPTY;
    Str *s = obj_new(n, n, 1);
    copy(s->data, p, (size_t)n);
    return s;
}

static Str *str_c(const char *p) { return str_new(p, (int64_t)strlen(p)); }

// A NUL-terminated copy, for system calls. Free with `free`.
static char *c_str(const Str *s) {
    char *p = mem(NULL, (size_t)s->len + 1);
    memcpy(p, s->data, (size_t)s->len);
    p[s->len] = 0;
    return p;
}

static Str *str_push(Str *s, const char *p, int64_t n) {
    s = flash_rt_list_own(s, n, 1, NULL, NULL);
    memcpy(s->data + s->len, p, (size_t)n);
    s->len += n;
    return s;
}

static void str_drop(Str *s) {
    if (dec(s)) obj_free(s, 1);
}

Str *flash_rt_str_append(Str *s, Str *t) {
    int64_t n = t->len;
    if (!n) return s;
    int same = s == t;  // Then growing `s` may move `t`.
    s = flash_rt_list_own(s, n, 1, NULL, NULL);
    memcpy(s->data + s->len, same ? s->data : t->data, (size_t)n);
    s->len += n;
    return s;
}

Str *flash_rt_str_concat(Str *a, Str *b) {
    if (a->len + b->len == 0) return EMPTY;
    Str *s = obj_new(a->len + b->len, a->len + b->len, 1);
    memcpy(s->data, a->data, (size_t)a->len);
    memcpy(s->data + a->len, b->data, (size_t)b->len);
    return s;
}

int32_t flash_rt_str_cmp(Str *a, Str *b) {
    int c = memcmp(a->data, b->data, (size_t)(a->len < b->len ? a->len : b->len));
    return c ? c : (a->len > b->len) - (a->len < b->len);
}

static inline int str_eq(Str *a, Str *b) {
    int64_t n = a->len;
    if (a == b) return 1;
    if (n != b->len) return 0;
    if (n > 16) return !memcmp(a->data, b->data, (size_t)n);
    if (!n) return 1;
    // The last eight bytes; before a shorter text is the head of its object.
    uint64_t x, y;
    memcpy(&x, a->data + n - 8, 8);
    memcpy(&y, b->data + n - 8, 8);
    x ^= y;
    if (n < 8) return !(x >> (64 - 8 * n));
    memcpy(&y, a->data, 8);
    if (x) return 0;
    memcpy(&x, b->data, 8);
    return x == y;
}
int32_t flash_rt_str_eq(Str *a, Str *b) { return str_eq(a, b); }

static int boundary(Str *s, int64_t i) { return i == s->len || (s->data[i] & 0xC0) != 0x80; }

Str *flash_rt_str_slice(Str *s, int64_t lo, int64_t hi, const char *file, int32_t line, int32_t col) {
    slice_range(&lo, &hi, s->len, file, line, col);
    if (!boundary(s, lo) || !boundary(s, hi)) die("text cut in the middle of a character", file, line, col);
    return str_new(s->data + lo, hi - lo);
}

static int64_t find_from(Str *s, Str *t, int64_t from) {
    if (t->len == 0) return from;
    if (t->len > s->len - from) return -1;
    const char *p = s->data + from, *end = s->data + s->len - t->len;
    while (p <= end && (p = memchr(p, t->data[0], (size_t)(end - p + 1)))) {
        if (memcmp(p, t->data, (size_t)t->len) == 0) return p - s->data;
        p++;
    }
    return -1;
}

int64_t flash_rt_find(Str *s, Str *t) { return find_from(s, t, 0); }
int32_t flash_rt_str_contains(Str *s, Str *t) { return find_from(s, t, 0) >= 0; }
int32_t flash_rt_starts_with(Str *s, Str *t) { return s->len >= t->len && !memcmp(s->data, t->data, (size_t)t->len); }
int32_t flash_rt_ends_with(Str *s, Str *t) {
    return s->len >= t->len && !memcmp(s->data + s->len - t->len, t->data, (size_t)t->len);
}

Str *flash_rt_trim(Str *s) {
    int64_t a = 0, b = s->len;
    while (a < b && isspace((unsigned char)s->data[a])) a++;
    while (b > a && isspace((unsigned char)s->data[b - 1])) b--;
    return str_new(s->data + a, b - a);
}

// ASCII letters only; other characters stay as they are.
static Str *map_case(Str *s, char from, int shift) {
    Str *r = str_new(s->data, s->len);
    for (int64_t i = 0; i < r->len; i++)
        if (r->data[i] >= from && r->data[i] < from + 26) r->data[i] = (char)(r->data[i] + shift);
    return r;
}
Str *flash_rt_upper(Str *s) { return map_case(s, 'a', -32); }
Str *flash_rt_lower(Str *s) { return map_case(s, 'A', 32); }

static Obj *push_ptr(Obj *list, void *v) {
    list = flash_rt_list_own(list, 1, sizeof v, NULL, NULL);
    memcpy(list->data + list->len++ * (int64_t)sizeof v, &v, sizeof v);
    return list;
}

// An empty separator splits at spaces and drops empty parts.
Obj *flash_rt_split(Str *s, Str *sep) {
    Obj *list = EMPTY;
    int64_t i = 0;
    if (sep->len == 0) {
        while (i < s->len) {
            while (i < s->len && isspace((unsigned char)s->data[i])) i++;
            int64_t start = i;
            while (i < s->len && !isspace((unsigned char)s->data[i])) i++;
            if (i > start) list = push_ptr(list, str_new(s->data + start, i - start));
        }
        return list;
    }
    for (;;) {
        int64_t at = find_from(s, sep, i);
        if (at < 0) break;
        list = push_ptr(list, str_new(s->data + i, at - i));
        i = at + sep->len;
    }
    return push_ptr(list, str_new(s->data + i, s->len - i));
}

// Loops over lines take one at a time: the place after the line that starts at
// `i`, and its text.
int64_t flash_rt_line_end(Str *s, int64_t i) {
#ifdef __ARM_NEON
    // Lines of up to 32 bytes without a branch on their length.
    if (i + 32 <= s->len) {
        uint8x16_t nl = vdupq_n_u8('\n');
        uint8x16_t x = vceqq_u8(vld1q_u8((const uint8_t *)s->data + i), nl);
        uint8x16_t y = vceqq_u8(vld1q_u8((const uint8_t *)s->data + i + 16), nl);
        // Every byte becomes four bits.
        uint64_t a = vget_lane_u64(vreinterpret_u64_u8(vshrn_n_u16(vreinterpretq_u16_u8(x), 4)), 0);
        uint64_t b = vget_lane_u64(vreinterpret_u64_u8(vshrn_n_u16(vreinterpretq_u16_u8(y), 4)), 0);
        if (a | b) return i + (a ? 0 : 16) + __builtin_ctzll(a ? a : b) / 4 + 1;
        i += 32;
    }
#endif
    // Most lines are short: eight bytes at a time first.
    for (int64_t far = i + 64; i + 8 <= s->len && i < far; i += 8) {
        uint64_t v;
        memcpy(&v, s->data + i, 8);
        v ^= 0x0A0A0A0A0A0A0A0A;
        if ((v = (v - 0x0101010101010101) & ~v & 0x8080808080808080)) return i + __builtin_ctzll(v) / 8 + 1;
    }
    const char *nl = memchr(s->data + i, '\n', (size_t)(s->len - i));
    return nl ? nl - s->data + 1 : s->len;
}
Str *flash_rt_line_at(Str *s, int64_t i, int64_t end) {
    if (end > i && s->data[end - 1] == '\n') {
        end--;
        if (end > i && s->data[end - 1] == '\r') end--;
    } else if (end > i && s->data[end - 1] == '\r') {
        end--;
    }
    return str_new(s->data + i, end - i);
}
Obj *flash_rt_lines(Str *s) {
    Obj *list = EMPTY;
    for (int64_t i = 0, end; i < s->len; i = end) {
        end = flash_rt_line_end(s, i);
        list = push_ptr(list, flash_rt_line_at(s, i, end));
    }
    return list;
}

Str *flash_rt_replace(Str *s, Str *from, Str *to) {
    if (from->len == 0) {
        inc(s);
        return s;
    }
    Str *r = EMPTY;
    int64_t i = 0, at;
    while ((at = find_from(s, from, i)) >= 0) {
        r = str_push(r, s->data + i, at - i);
        r = str_push(r, to->data, to->len);
        i = at + from->len;
    }
    return str_push(r, s->data + i, s->len - i);
}

static int decode(const char *p, uint32_t *c) {
    const unsigned char *u = (const unsigned char *)p;
    if (u[0] < 0x80) return *c = u[0], 1;
    if (u[0] < 0xE0) return *c = (u[0] & 0x1Fu) << 6 | (u[1] & 0x3Fu), 2;
    if (u[0] < 0xF0) return *c = (u[0] & 0xFu) << 12 | (u[1] & 0x3Fu) << 6 | (u[2] & 0x3Fu), 3;
    return *c = (u[0] & 7u) << 18 | (u[1] & 0x3Fu) << 12 | (u[2] & 0x3Fu) << 6 | (u[3] & 0x3Fu), 4;
}

static int encode(uint32_t c, char *s) {
    if (c < 0x80) return s[0] = (char)c, 1;
    int n = c < 0x800 ? 2 : c < 0x10000 ? 3 : 4;
    for (int i = n - 1; i > 0; i--, c >>= 6) s[i] = (char)(0x80 | (c & 0x3F));
    s[0] = (char)((0xF00 >> n) | c);
    return n;
}

Obj *flash_rt_chars(Str *s) {
    if (!s->len) return EMPTY;
    Obj *o = obj_new(0, s->len, 4);
    for (int64_t i = 0; i < s->len;) i += decode(s->data + i, (uint32_t *)o->data + o->len++);
    return o;
}

Obj *flash_rt_bytes(Str *s) { return str_new(s->data, s->len); }

// `str` is always valid UTF-8; text from outside is repaired with U+FFFD.
static Str *utf8(Str *s) {
    const unsigned char *u = (const unsigned char *)s->data;
    Str *r = NULL;
    int64_t i = 0, start = 0, n = s->len;
    while (i < n) {
        uint64_t eight, many[8];
        // Plain text, 64 bytes at a time.
        for (; i + 64 <= n; i += 64) {
            uint64_t any = 0;
            memcpy(many, u + i, 64);
            for (int k = 0; k < 8; k++) any |= many[k];
            if (any & 0x8080808080808080u) break;
        }
        if (i == n) break;
        if (i + 8 <= n && (memcpy(&eight, u + i, 8), (eight & 0x8080808080808080u) == 0)) {
            i += 8;
            continue;
        }
        int len = u[i] < 0x80 ? 1 : u[i] >= 0xC2 && u[i] < 0xE0 ? 2 : (u[i] & 0xF0) == 0xE0 ? 3 : u[i] >= 0xF0 && u[i] < 0xF5 ? 4 : 0;
        int ok = len && i + len <= n;
        for (int k = 1; ok && k < len; k++) ok = (u[i + k] & 0xC0) == 0x80;
        if (ok && len == 3) ok = !(u[i] == 0xE0 && u[i + 1] < 0xA0) && !(u[i] == 0xED && u[i + 1] > 0x9F);
        if (ok && len == 4) ok = !(u[i] == 0xF0 && u[i + 1] < 0x90) && !(u[i] == 0xF4 && u[i + 1] > 0x8F);
        if (ok) {
            i += len;
            continue;
        }
        r = str_push(r ? r : EMPTY, s->data + start, i - start);
        r = str_push(r, "\xEF\xBF\xBD", 3);
        start = ++i;
    }
    if (!r) return s;
    r = str_push(r, s->data + start, n - start);
    str_drop(s);
    return r;
}

// ---- Printing and formatting ----

// Collects text for `sink`, so that short results need one allocation.
static char fmt_buf[256];
static size_t fmt_used;

static void put(const char *p, size_t n) {
    if (sink) {
        if (n > sizeof fmt_buf - fmt_used) {
            sink = str_push(str_push(sink, fmt_buf, (int64_t)fmt_used), p, (int64_t)n);
            fmt_used = 0;
            return;
        }
        memcpy(fmt_buf + fmt_used, p, n);
        fmt_used += n;
        return;
    }
    if (n > sizeof out_buf - out_used) flush();
    if (n > sizeof out_buf) {
        if (!write_all(STDOUT_FILENO, p, n)) out_failed = 1;
        return;
    }
    memcpy(out_buf + out_used, p, n);
    out_used += n;
}
#define PUT(s) put(s, sizeof(s) - 1)

void flash_rt_put(const char *p, int64_t n) { put(p, (size_t)n); }

void flash_rt_end_line(void) {
    PUT("\n");
    if (out_tty < 0) out_tty = isatty(STDOUT_FILENO);
    if (out_tty) flush();
}

void flash_rt_fmt_begin(void) { sink = EMPTY; }

Str *flash_rt_fmt_end(void) {
    Str *s = sink == EMPTY ? str_new(fmt_buf, (int64_t)fmt_used) : str_push(sink, fmt_buf, (int64_t)fmt_used);
    sink = NULL;
    fmt_used = 0;
    return s;
}

void flash_rt_print_u64(uint64_t v) {
    char tmp[20];
    size_t i = sizeof tmp;
    do {
        tmp[--i] = (char)('0' + v % 10);
        v /= 10;
    } while (v);
    put(tmp + i, sizeof tmp - i);
}

void flash_rt_print_i64(int64_t v) {
    if (v < 0) PUT("-");
    flash_rt_print_u64(v < 0 ? 0 - (uint64_t)v : (uint64_t)v);
}

// Prints few digits that read back as the same value, always marked as a
// float ("2.0", not "2").
static void print_float(double v, int single) {
    char s[40];
    if (v != v) {
        PUT("nan");
        return;
    }
    for (int digits = single ? 6 : 15;; digits++) {
        snprintf(s, sizeof s, "%.*g", digits, v);
        if (digits == (single ? 9 : 17)) break;
        if (single ? strtof(s, NULL) == (float)v : strtod(s, NULL) == v) break;
    }
    put(s, strlen(s));
    if (!strpbrk(s, ".en")) PUT(".0");
}
void flash_rt_print_f64(double v) { print_float(v, 0); }
void flash_rt_print_f32(float v) { print_float(v, 1); }

void flash_rt_print_bool(int32_t v) {
    if (v) PUT("true");
    else PUT("false");
}

// JSON escapes; also used for text inside printed lists and structs.
static void put_quoted(const char *p, int64_t n) {
    PUT("\"");
    int64_t start = 0;
    for (int64_t i = 0; i < n; i++) {
        unsigned char c = (unsigned char)p[i];
        if (c >= 0x20 && c != '"' && c != '\\') continue;
        char esc[8];
        const char *e = esc;
        switch (c) {
            case '"': e = "\\\""; break;
            case '\\': e = "\\\\"; break;
            case '\n': e = "\\n"; break;
            case '\t': e = "\\t"; break;
            case '\r': e = "\\r"; break;
            default: snprintf(esc, sizeof esc, "\\u%04x", c);
        }
        put(p + start, (size_t)(i - start));
        put(e, strlen(e));
        start = i + 1;
    }
    put(p + start, (size_t)(n - start));
    PUT("\"");
}

void flash_rt_print_char(uint32_t c, int32_t quote) {
    char s[6];
    int n = encode(c, s + 1);
    s[0] = s[n + 1] = '\'';
    if (quote) put(s, (size_t)n + 2);
    else put(s + 1, (size_t)n);
}

void flash_rt_print_str(Str *s, int32_t quote) {
    if (quote) put_quoted(s->data, s->len);
    else put(s->data, (size_t)s->len);
}

// ---- Maps ----
// Entries keep insertion order. `index` is an open-addressing table of entry
// numbers plus one. A removed entry has hash 0 until the next rebuild.

typedef struct {
    int64_t rc, len, used, cap;
    char *keys, *vals;
    uint64_t *hashes;
    uint32_t *index;
    int64_t mask;
} Map;

enum { KEY_STR = 0 };  // Other key kinds are the size of the key in bytes.

static uint64_t hash_key(const void *key, int64_t kind) {
    uint64_t h = 0x9E3779B97F4A7C15u;
    if (kind == KEY_STR) {
        const Str *s = *(Str *const *)key;
        const char *p = s->data;
        int64_t n = s->len;
        for (; n >= 8; n -= 8, p += 8) {
            uint64_t w;
            memcpy(&w, p, 8);
            h = (h ^ w) * 0xFF51AFD7ED558CCDu;
            h ^= h >> 32;
        }
        uint64_t w = (uint64_t)s->len << 56;
        memcpy(&w, p, (size_t)n);
        h = (h ^ w) * 0xFF51AFD7ED558CCDu;
    } else {
        uint64_t w = 0;
        memcpy(&w, key, (size_t)kind);
        h = (h ^ w) * 0xFF51AFD7ED558CCDu;
    }
    h ^= h >> 33;
    h *= 0xC4CEB9FE1A85EC53u;
    h ^= h >> 33;
    return h | 1;
}

static int key_eq(const void *a, const void *b, int64_t kind) {
    return kind == KEY_STR ? str_eq(*(Str *const *)a, *(Str *const *)b) : !memcmp(a, b, (size_t)kind);
}
static int64_t key_size(int64_t kind) { return kind == KEY_STR ? 8 : kind; }

int64_t flash_rt_map_find(Map *m, const void *key, int64_t kind) {
    if (!m->len) return -1;
    uint64_t h = hash_key(key, kind);
    int64_t ks = key_size(kind);
    for (int64_t i = (int64_t)h & m->mask;; i = (i + 1) & m->mask) {
        uint32_t e = m->index[i];
        if (!e) return -1;
        if (m->hashes[e - 1] == h && key_eq(m->keys + (e - 1) * ks, key, kind)) return e - 1;
    }
}

static void index_add(Map *m, uint64_t h, int64_t entry) {
    int64_t i = (int64_t)h & m->mask;
    while (m->index[i]) i = (i + 1) & m->mask;
    m->index[i] = (uint32_t)entry + 1;
}

static Map *map_alloc(int64_t cap, int64_t ks, int64_t vs) {
    if (cap > INT32_MAX) fatal("a map holds at most 2^31 entries");
    Map *m = mem(NULL, sizeof *m);
    int64_t slots = 8;
    while (slots < cap * 2) slots *= 2;
    *m = (Map){1, 0, 0, cap, mem(NULL, (size_t)(cap * ks)), mem(NULL, (size_t)(cap * vs)), mem(NULL, (size_t)cap * 8), calloc((size_t)slots, 4), slots - 1};
    if (!m->index) fatal("out of memory");
    flash_rt_live++;
    return m;
}

static void map_dealloc(Map *m) {
    free(m->keys), free(m->vals), free(m->hashes), free(m->index), free(m);
    flash_rt_live--;
}

void flash_rt_map_free(Map *m, int64_t kind, int64_t vs, Each drop_key, Each drop_val) {
    int64_t ks = key_size(kind);
    for (int64_t i = 0; i < m->used; i++) {
        if (!m->hashes[i]) continue;
        if (drop_key) drop_key(m->keys + i * ks);
        if (drop_val) drop_val(m->vals + i * vs);
    }
    map_dealloc(m);
}

// Returns a map that only the caller holds, with room for one more entry.
Map *flash_rt_map_own(Map *m, int64_t kind, int64_t vs, Each keep_key, Each keep_val) {
    if (m->rc == 1 && m->used < m->cap) return m;
    int64_t ks = key_size(kind);
    Map *n = map_alloc(m->len < 4 ? 8 : m->len * 2, ks, vs);
    for (int64_t i = 0; i < m->used; i++) {
        if (!m->hashes[i]) continue;
        memcpy(n->keys + n->used * ks, m->keys + i * ks, (size_t)ks);
        memcpy(n->vals + n->used * vs, m->vals + i * vs, (size_t)vs);
        n->hashes[n->used] = m->hashes[i];
        index_add(n, m->hashes[i], n->used++);
    }
    n->len = m->len;
    if (m->rc == 1) {
        map_dealloc(m);  // The entries moved.
        return n;
    }
    for (int64_t i = 0; i < n->used; i++) {
        if (keep_key) keep_key(n->keys + i * ks);
        if (keep_val) keep_val(n->vals + i * vs);
    }
    dec((Obj *)m);
    return n;
}

// Adds a key that is not in the map. The caller owns the map, has reserved
// room, gives up the key, and must then set the value.
int64_t flash_rt_map_add(Map *m, const void *key, int64_t kind) {
    int64_t ks = key_size(kind), e = m->used++;
    memcpy(m->keys + e * ks, key, (size_t)ks);
    m->hashes[e] = hash_key(key, kind);
    index_add(m, m->hashes[e], e);
    m->len++;
    return e;
}

int32_t flash_rt_map_remove(Map *m, const void *key, int64_t kind, int64_t vs, Each drop_key, Each drop_val) {
    int64_t e = flash_rt_map_find(m, key, kind);
    if (e < 0) return 0;
    char *k = m->keys + e * key_size(kind);
    m->hashes[e] = 0;
    m->len--;
    if (drop_val) drop_val(m->vals + e * vs);
    if (drop_key) drop_key(k);
    return 1;
}

int32_t flash_rt_map_live(Map *m, int64_t i) { return m->hashes[i] != 0; }

// ---- JSON ----

enum { J_NULL, J_BOOL, J_INT, J_NUM, J_STR, J_LIST, J_OBJ };

// A text is a `Str`; `kind` is where that has its capacity, which is not negative.
typedef struct Json {
    int64_t rc, len, kind;
    union {
        int64_t i;
        double f;
        Obj *items;
    };
    Obj *keys;  // Only objects have it. Objects may share one list of keys.
} Json;

#define KIND(tag) (-1 - (tag))
static int j_tag(const Json *j) { return j->kind < 0 ? (int)KIND(j->kind) : J_STR; }
static Str *j_str(Json *j) { return (Str *)j; }
static Json **j_items(const Json *j) { return (Json **)j->items->data; }
static Str **j_keys(const Json *j) { return (Str **)j->keys->data; }

// Also the zero value of `json` in generated code.
Json flash_rt_null = {.rc = -1, .kind = KIND(J_NULL)};
#define j_null flash_rt_null
static Json j_true = {.rc = -1, .kind = KIND(J_BOOL), .i = 1}, j_false = {.rc = -1, .kind = KIND(J_BOOL)};

static size_t j_size(int tag) { return tag == J_OBJ ? sizeof(Json) : offsetof(Json, keys); }

static Json *j_new(int tag) {
    Json *j = block(j_size(tag));
    j->rc = 1;
    j->len = 0;
    j->kind = KIND(tag);
    if (tag >= J_LIST) j->items = EMPTY;
    if (tag == J_OBJ) j->keys = EMPTY;
    flash_rt_live++;
    return j;
}

Json *flash_rt_json_null(void) { return &j_null; }
Json *flash_rt_json_bool(int32_t v) { return v ? &j_true : &j_false; }
Json *flash_rt_json_i64(int64_t v) {
    Json *j = j_new(J_INT);
    j->i = v;
    return j;
}
Json *flash_rt_json_f64(double v) {
    Json *j = j_new(J_NUM);
    j->f = v;
    return j;
}
// Takes over the string.
Json *flash_rt_json_str(Str *s) { return (Json *)s; }
Json *flash_rt_json_list(void) { return j_new(J_LIST); }
Json *flash_rt_json_obj(void) { return j_new(J_OBJ); }

void flash_rt_json_free(Json *j);
static void j_drop(Json *j) {
    if (dec((Obj *)j)) flash_rt_json_free(j);
}
static void keep_at(void *slot) { inc(*(Obj **)slot); }
static void drop_str_at(void *slot) { str_drop(*(Str **)slot); }
static void drop_json_at(void *slot) { j_drop(*(Json **)slot); }

void flash_rt_json_free(Json *j) {
    int tag = j_tag(j);
    if (tag == J_STR) {
        obj_free(j_str(j), 1);
        return;
    }
    if (tag >= J_LIST && dec(j->items)) {
        for (int64_t i = 0; i < j->len; i++) j_drop(j_items(j)[i]);
        obj_free(j->items, 8);
    }
    if (tag == J_OBJ && dec(j->keys)) flash_rt_list_free(j->keys, 8, drop_str_at);
    unblock(j, j_size(tag));
    flash_rt_live--;
}

static void j_append(Json *j, Str *key, Json *v) {
    j->items = flash_rt_list_own(j->items, 1, 8, keep_at, drop_json_at);
    if (key) {
        j->keys = flash_rt_list_own(j->keys, 1, 8, keep_at, drop_str_at);
        j_keys(j)[j->len] = key;
        j->keys->len++;
    }
    j_items(j)[j->len++] = v;
    j->items->len++;
}

// The keys of an object are all different.
static int64_t j_find(Json *j, Str *key) {
    if (j_tag(j) == J_OBJ)
        for (int64_t i = 0; i < j->len; i++)
            if (str_eq(j_keys(j)[i], key)) return i;
    return -1;
}

// Takes over the key (NULL in lists) and the value. If a key repeats, the last
// value counts.
void flash_rt_json_add(Json *j, Str *key, Json *v) {
    int64_t i = key ? j_find(j, key) : -1;
    if (i < 0) {
        j_append(j, key, v);
        return;
    }
    str_drop(key);
    j->items = flash_rt_list_own(j->items, 0, 8, keep_at, drop_json_at);
    j_drop(j_items(j)[i]);
    j_items(j)[i] = v;
}

// For keys that are known to be new.
void flash_rt_json_put(Json *j, Str *key, Json *v) { j_append(j, key, v); }

// Does the same for a new object, which has its lists for itself. Large ones
// use a map to stay fast.
static void j_unique(Json *j) {
    Map *m = j->len > 32 ? map_alloc(j->len, 8, 0) : NULL;
    int64_t all = j->len;
    Json **items = j_items(j);
    Str **keys = j_keys(j);
    j->len = 0;
    for (int64_t i = 0; i < all; i++) {
        Str *key = keys[i];
        int64_t at = m ? flash_rt_map_find(m, &key, KEY_STR) : j_find(j, key);
        if (at >= 0) {
            str_drop(key);
            j_drop(items[at]);
            items[at] = items[i];
            continue;
        }
        if (m) flash_rt_map_add(m, &key, KEY_STR);
        keys[j->len] = key;
        items[j->len++] = items[i];
    }
    j->items->len = j->keys->len = j->len;
    if (m) map_dealloc(m);
}

// Missing keys and positions give null. The result is borrowed.
Json *flash_rt_json_key(Json *j, Str *key) {
    int64_t i = j_find(j, key);
    return i < 0 ? &j_null : j_items(j)[i];
}
Json *flash_rt_json_at(Json *j, int64_t i) { return j_tag(j) == J_LIST && i >= 0 && i < j->len ? j_items(j)[i] : &j_null; }

// Makes a list or object that only `slot` holds, with room to change a member.
static void j_own(Json **slot) {
    Json *j = *slot;
    if (j->rc != 1) {
        Json *n = j_new(j_tag(j));
        n->len = j->len;
        n->items = j->items;
        inc(n->items);
        if (j_tag(j) == J_OBJ) {
            n->keys = j->keys;
            inc(n->keys);
        }
        j_drop(j);
        *slot = j = n;
    }
    j->items = flash_rt_list_own(j->items, 0, 8, keep_at, drop_json_at);
}

// The place of a member, for assignment. Null turns into an object.
Json **flash_rt_json_key_place(Json **slot, Str *key, const char *file, int32_t line, int32_t col) {
    if (j_tag(*slot) == J_NULL) *slot = flash_rt_json_obj();
    if (j_tag(*slot) != J_OBJ) die("this json value is not an object", file, line, col);
    j_own(slot);
    int64_t i = j_find(*slot, key);
    if (i < 0) {
        inc(key);
        i = (*slot)->len;
        j_append(*slot, key, &j_null);
    }
    return &j_items(*slot)[i];
}
Json **flash_rt_json_at_place(Json **slot, int64_t i, const char *file, int32_t line, int32_t col) {
    if (j_tag(*slot) != J_LIST) die("this json value is not a list", file, line, col);
    if (i < 0 || i >= (*slot)->len) die("index is out of range", file, line, col);
    j_own(slot);
    return &j_items(*slot)[i];
}
void flash_rt_json_push(Json **slot, Json *v, const char *file, int32_t line, int32_t col) {
    if (j_tag(*slot) == J_NULL) *slot = flash_rt_json_list();
    if (j_tag(*slot) != J_LIST) die("this json value is not a list", file, line, col);
    j_own(slot);
    j_append(*slot, NULL, v);
}

int64_t flash_rt_json_len(Json *j) { return j_tag(j) == J_STR ? j_str(j)->len : j->len; }

static int j_is_num(Json *j) { return j_tag(j) == J_INT || j_tag(j) == J_NUM; }
static double j_num(Json *j) { return j_tag(j) == J_INT ? (double)j->i : j->f; }

int32_t flash_rt_json_eq(Json *a, Json *b) {
    if (a == b) return 1;
    if (j_tag(a) != j_tag(b)) return (j_tag(a) == J_INT || j_tag(a) == J_NUM) && (j_tag(b) == J_INT || j_tag(b) == J_NUM) && j_num(a) == j_num(b);
    switch (j_tag(a)) {
        case J_NULL: return 1;
        case J_BOOL:
        case J_INT: return a->i == b->i;
        case J_NUM: return a->f == b->f;
        case J_STR: return str_eq(j_str(a), j_str(b));
    }
    if (a->len != b->len) return 0;
    for (int64_t i = 0; i < a->len; i++) {
        int64_t k = j_tag(a) == J_OBJ ? j_find(b, j_keys(a)[i]) : i;
        if (k < 0 || !flash_rt_json_eq(j_items(a)[i], j_items(b)[k])) return 0;
    }
    return 1;
}

static void j_print(Json *j) {
    switch (j_tag(j)) {
        case J_NULL: PUT("null"); return;
        case J_BOOL: flash_rt_print_bool((int32_t)j->i); return;
        case J_INT: flash_rt_print_i64(j->i); return;
        case J_NUM:
            if (isfinite(j->f)) print_float(j->f, 0);
            else PUT("null");
            return;
        case J_STR: put_quoted(j_str(j)->data, j_str(j)->len); return;
    }
    if (j_tag(j) == J_LIST) PUT("[");
    else PUT("{");
    for (int64_t i = 0; i < j->len; i++) {
        if (i) PUT(",");
        if (j_tag(j) == J_OBJ) {
            put_quoted(j_keys(j)[i]->data, j_keys(j)[i]->len);
            PUT(":");
        }
        j_print(j_items(j)[i]);
    }
    if (j_tag(j) == J_LIST) PUT("]");
    else PUT("}");
}

// Text prints without quotes unless it is inside another value.
void flash_rt_print_json(Json *j, int32_t quote) {
    if (j_tag(j) == J_STR && !quote) put(j_str(j)->data, (size_t)j_str(j)->len);
    else j_print(j);
}

Obj *flash_rt_items(Json *j) {
    if (j_tag(j) < J_LIST) return EMPTY;
    inc(j->items);
    return j->items;
}
Obj *flash_rt_keys(Json *j) {
    if (j_tag(j) != J_OBJ) return EMPTY;
    inc(j->keys);
    return j->keys;
}

// ---- Json where another type is needed. `what` is the source of the value. ----

static const char *const j_names[] = {"null", "a bool", "a number", "a number", "text", "a list", "an object"};

_Noreturn static void j_wrong(Json *j, const char *want, Str *what, const char *file, int32_t line, int32_t col) {
    char msg[300], num[40];
    const char *found = j_names[j_tag(j)], *more = "";
    if (j_tag(j) == J_NUM && !strcmp(want, "an integer")) {
        snprintf(num, sizeof num, "%.15g", j->f);
        found = num;
        more = "; `f64(..)` keeps the fraction";
    }
    snprintf(msg, sizeof msg, "expected %s, found %s%s%.*s%s%s", want, found, what->len ? " (at " : "", (int)what->len, what->data, what->len ? ")" : "", more);
    die(msg, file, line, col);
}
int64_t flash_rt_json_to_i64(Json *j, Str *what, const char *file, int32_t line, int32_t col) {
    if (j_tag(j) == J_NUM && j->f == trunc(j->f) && j->f >= -0x1p63 && j->f < 0x1p63) return (int64_t)j->f;
    if (j_tag(j) != J_INT) j_wrong(j, "an integer", what, file, line, col);
    return j->i;
}
// For the smaller types.
int64_t flash_rt_json_to_int(Json *j, int64_t low, int64_t high, Str *what, const char *file, int32_t line, int32_t col) {
    int64_t v = flash_rt_json_to_i64(j, what, file, line, col);
    if (v < low || v > high) die("value does not fit in the target type", file, line, col);
    return v;
}
double flash_rt_json_to_f64(Json *j, Str *what, const char *file, int32_t line, int32_t col) {
    if (!j_is_num(j)) j_wrong(j, "a number", what, file, line, col);
    return j_num(j);
}
int32_t flash_rt_json_to_bool(Json *j, Str *what, const char *file, int32_t line, int32_t col) {
    if (j_tag(j) != J_BOOL) j_wrong(j, "a bool", what, file, line, col);
    return (int32_t)j->i;
}
// A condition: null is false.
int32_t flash_rt_json_true(Json *j, Str *what, const char *file, int32_t line, int32_t col) {
    return j_tag(j) != J_NULL && flash_rt_json_to_bool(j, what, file, line, col);
}
// The same text as `str(j)`, but null is a mistake.
Str *flash_rt_json_to_str(Json *j, Str *what, const char *file, int32_t line, int32_t col) {
    if (j_tag(j) == J_NULL) j_wrong(j, "text", what, file, line, col);
    if (j_tag(j) == J_STR) {
        inc(j_str(j));
        return j_str(j);
    }
    flash_rt_fmt_begin();
    flash_rt_print_json(j, 0);
    return flash_rt_fmt_end();
}
// For functions on text: the JSON of a list or object is not what is meant.
Str *flash_rt_json_text(Json *j, Str *what, const char *file, int32_t line, int32_t col) {
    if (j_tag(j) >= J_LIST) j_wrong(j, "text", what, file, line, col);
    return flash_rt_json_to_str(j, what, file, line, col);
}

// Writes the converted value to `out`.
typedef void (*FromJson)(Json *j, void *out, Str *what, const char *file, int32_t line, int32_t col);

Obj *flash_rt_json_to_list(Json *j, int64_t size, FromJson from, Str *what, const char *file, int32_t line, int32_t col) {
    if (j_tag(j) != J_LIST) j_wrong(j, "a list", what, file, line, col);
    if (!j->len) return EMPTY;
    Obj *o = obj_new(j->len, j->len, size);
    for (int64_t i = 0; i < j->len; i++) from(j_items(j)[i], o->data + i * size, what, file, line, col);
    return o;
}
Map *flash_rt_json_to_map(Json *j, int64_t size, FromJson from, Str *what, const char *file, int32_t line, int32_t col) {
    if (j_tag(j) != J_OBJ) j_wrong(j, "an object", what, file, line, col);
    if (!j->len) return (Map *)EMPTY;
    Map *m = map_alloc(j->len, 8, size);
    for (int64_t i = 0; i < j->len; i++) {
        inc(j_keys(j)[i]);
        int64_t e = flash_rt_map_add(m, &j_keys(j)[i], KEY_STR);
        from(j_items(j)[i], m->vals + e * size, what, file, line, col);
    }
    return m;
}

// ---- Operators on json ----

_Noreturn static void j_operands(Json *a, Json *b, const char *want, Str *what, const char *file, int32_t line, int32_t col) {
    char msg[300];
    snprintf(msg, sizeof msg, "expected %s, found %s and %s%s%.*s%s", want, j_names[j_tag(a)], j_names[j_tag(b)], what->len ? " (at " : "", (int)what->len, what->data, what->len ? ")" : "");
    die(msg, file, line, col);
}

// `op` is '+', '-', '*' or '%'. Integers stay integers.
static Json *j_math(char op, Json *a, Json *b, Str *what, const char *file, int32_t line, int32_t col) {
    if (op == '+' && j_tag(a) == J_STR && j_tag(b) == J_STR) return flash_rt_json_str(flash_rt_str_concat(j_str(a), j_str(b)));
    if (!j_is_num(a) || !j_is_num(b)) j_operands(a, b, op == '+' ? "two numbers or two texts" : "two numbers", what, file, line, col);
    if (j_tag(a) == J_INT && j_tag(b) == J_INT) {
        int64_t x = a->i, y = b->i, r = 0;
        if (op == '%' && y == 0) die("division by zero", file, line, col);
        if (op == '+' ? __builtin_add_overflow(x, y, &r) : op == '-' ? __builtin_sub_overflow(x, y, &r) : op == '*' ? __builtin_mul_overflow(x, y, &r) : x == INT64_MIN && y == -1)
            die("integer overflow", file, line, col);
        return flash_rt_json_i64(op == '%' ? x % y : r);
    }
    double x = j_num(a), y = j_num(b);
    return flash_rt_json_f64(op == '+' ? x + y : op == '-' ? x - y : op == '*' ? x * y : fmod(x, y));
}
#define MATH(name, op) \
    Json *flash_rt_json_##name(Json *a, Json *b, Str *what, const char *file, int32_t line, int32_t col) { return j_math(op, a, b, what, file, line, col); }
MATH(plus, '+')
MATH(minus, '-')
MATH(times, '*')
MATH(rem, '%')

Json *flash_rt_json_neg(Json *j, Str *what, const char *file, int32_t line, int32_t col) {
    if (!j_is_num(j)) j_wrong(j, "a number", what, file, line, col);
    if (j_tag(j) == J_NUM) return flash_rt_json_f64(-j->f);
    if (j->i == INT64_MIN) die("integer overflow", file, line, col);
    return flash_rt_json_i64(-j->i);
}

// `op` is 0 for <, 1 for <=, 2 for > and 3 for >=.
int32_t flash_rt_json_order(Json *a, Json *b, int64_t op, Str *what, const char *file, int32_t line, int32_t col) {
    if (op >= 2) {
        Json *t = a;
        a = b, b = t;
    }
    int equal = op & 1;
    if (j_tag(a) == J_STR && j_tag(b) == J_STR) return flash_rt_str_cmp(j_str(a), j_str(b)) < equal;
    if (j_tag(a) == J_INT && j_tag(b) == J_INT) return equal ? a->i <= b->i : a->i < b->i;
    if (!j_is_num(a) || !j_is_num(b)) j_operands(op >= 2 ? b : a, op >= 2 ? a : b, "two numbers or two texts", what, file, line, col);
    return equal ? j_num(a) <= j_num(b) : j_num(a) < j_num(b);
}
int32_t flash_rt_json_order_i64(Json *a, int64_t v, int64_t op, Str *what, const char *file, int32_t line, int32_t col) {
    Json b = {.rc = -1, .kind = KIND(J_INT), .i = v};
    return flash_rt_json_order(a, &b, op, what, file, line, col);
}
int32_t flash_rt_json_order_f64(Json *a, double v, int64_t op, Str *what, const char *file, int32_t line, int32_t col) {
    Json b = {.rc = -1, .kind = KIND(J_NUM), .f = v};
    return flash_rt_json_order(a, &b, op, what, file, line, col);
}
int32_t flash_rt_json_order_str(Json *a, Str *v, int64_t op, Str *what, const char *file, int32_t line, int32_t col) {
    return flash_rt_json_order(a, (Json *)v, op, what, file, line, col);
}

// `j[k]` where `k` is json too. The result is borrowed.
Json *flash_rt_json_pick(Json *j, Json *k, Str *what, const char *file, int32_t line, int32_t col) {
    if (j_tag(k) == J_STR) return flash_rt_json_key(j, j_str(k));
    if (!j_is_num(k)) j_wrong(k, "text or an integer", what, file, line, col);
    return flash_rt_json_at(j, flash_rt_json_to_i64(k, what, file, line, col));
}
Json *flash_rt_json_slice(Json *j, int64_t lo, int64_t hi, Str *what, const char *file, int32_t line, int32_t col) {
    if (j_tag(j) == J_STR) return flash_rt_json_str(flash_rt_str_slice(j_str(j), lo, hi, file, line, col));
    if (j_tag(j) != J_LIST) j_wrong(j, "a list or text", what, file, line, col);
    slice_range(&lo, &hi, j->len, file, line, col);
    Json *n = flash_rt_json_list();
    for (int64_t i = lo; i < hi; i++) {
        inc((Obj *)j_items(j)[i]);
        j_append(n, NULL, j_items(j)[i]);
    }
    return n;
}
// Is it a part of the text, an element of the list or a key of the object?
int32_t flash_rt_json_contains(Json *j, Json *x, Str *what, const char *file, int32_t line, int32_t col) {
    if (j_tag(j) == J_LIST) {
        for (int64_t i = 0; i < j->len; i++)
            if (flash_rt_json_eq(j_items(j)[i], x)) return 1;
        return 0;
    }
    if (j_tag(j) != J_STR && j_tag(j) != J_OBJ) j_wrong(j, "text, a list or an object", what, file, line, col);
    if (j_tag(x) != J_STR) j_wrong(x, "text", EMPTY, file, line, col);
    return j_tag(j) == J_STR ? flash_rt_str_contains(j_str(j), j_str(x)) : j_find(j, j_str(x)) >= 0;
}

// ---- The reason for the last failure ----

static Str *last_error = EMPTY;

static void set_error(Str *s) {
    str_drop(last_error);
    last_error = s;
}
void flash_rt_set_error(Str *s) {
    inc(s);
    set_error(s);
}
Str *flash_rt_error(void) {
    inc(last_error);
    return last_error;
}
static void *fail_errno(const char *what) {
    char msg[1200];
    snprintf(msg, sizeof msg, "%.1000s: %s", what, strerror(errno));
    set_error(utf8(str_c(msg)));
    return NULL;
}

typedef struct {
    uint64_t m;  // The digits as one number, times ten to the power of `e`.
    int64_t e;
    int minus, whole, exact, strict;
} Num;

// Reads digits, eight at a time. How many are left at the end differs from number
// to number, so there is no branch for that. There must be eight readable bytes
// before `end`: the head of the text's object.
static const uint64_t tens[] = {1, 10, 100, 1000, 10000, 100000, 1000000, 10000000, 100000000};
static inline const char *digits(const char *p, const char *end, uint64_t *m) {
    for (;;) {
        uint64_t v;
        int64_t left = end - p;
        if (left >= 8) {
            memcpy(&v, p, 8);
        } else {
            if (left <= 0) return p;
            memcpy(&v, end - 8, 8);
            v >>= 64 - 8 * left;
        }
        // The high bit of every byte that is no digit.
        uint64_t x = v ^ 0x3030303030303030;
        uint64_t other = (x | ((x & 0x7F7F7F7F7F7F7F7F) + 0x7676767676767676)) & 0x8080808080808080;
        int n = other ? __builtin_ctzll(other) / 8 : 8;
        if (!n) return p;
        v = x << (64 - 8 * n);
        v = v * 10 + (v >> 8);
        v = ((v & 0x000000FF000000FF) * 0x000F424000000064 + (v >> 16 & 0x000000FF000000FF) * 0x0000271000000001) >> 32;
        *m = *m * tens[n] + v;
        p += n;
        if (n < 8) return p;
    }
}

// Puts the digits at `p`, at most eight, after those of `m`.
static inline uint64_t few(const char *p, int on, uint64_t m, int *count) {
    uint64_t v;
    memcpy(&v, p, 8);
    // The high bit of every byte that is no digit.
    uint64_t x = v ^ 0x3030303030303030;
    uint64_t other = (x | ((x & 0x7F7F7F7F7F7F7F7F) + 0x7676767676767676)) & 0x8080808080808080;
    int n = other ? __builtin_ctzll(other) / 8 : 8;
    n = on ? n : 0;
    v = n ? x << (64 - 8 * n) : 0;
    v = v * 10 + (v >> 8);
    v = ((v & 0x000000FF000000FF) * 0x000F424000000064 + (v >> 16 & 0x000000FF000000FF) * 0x0000271000000001) >> 32;
    *count = n;
    return m * tens[n] + v;
}

// `scan` for numbers of a usual length with at least 64 readable bytes. The
// processor cannot guess how long each part is, so that decides no branch.
// Returns NULL for others.
__attribute__((always_inline)) static inline const char *scan_usual(const char *p, Num *n) {
    int minus = *p == '-', a, b, c, d;
    p += minus;
    char first = *p;
    uint64_t m = few(p, 1, 0, &a);
    if (a == 8) {
        m = few(p + 8, 1, m, &b);
        a += b;
        if (b == 8) {
            m = few(p + 16, 1, m, &c);
            a += c;
        }
        if (a > 19) return NULL;
    }
    p += a;
    int point = *p == '.';
    p += point;
    m = few(p, point, m, &b);
    m = few(p + 8, b == 8, m, &c);
    m = few(p + 16, c == 8, m, &d);
    int after = b + c + d;
    p += after;
    if (!(a + after) || a + after > 19) return NULL;
    *n = (Num){m, -after, minus, !point, 1, a && !(first == '0' && a > 1) && after >= point};
    if ((*p | 32) == 'e') {
        int down = p[1] == '-';
        p += 1 + (down | (p[1] == '+'));
        int64_t x = (int64_t)few(p, 1, 0, &a);
        if (!a || a > 4) return NULL;
        p += a;
        n->e += down ? -x : x;
        n->whole = 0;
    }
    return p;
}

// Reads a decimal number and returns the place after it, or NULL if there is
// none. `exact` says that `m` holds all digits, `strict` that JSON allows it.
static const char *scan(const char *p, const char *end, Num *n) {
    if (end - p >= 64) {
        const char *after = scan_usual(p, n);
        if (after) return after;
    }
    *n = (Num){.whole = 1};
    uint64_t m = 0;
    n->minus = p < end && *p == '-';
    n->strict = !(p < end && *p == '+');
    if (n->minus || !n->strict) p++;
    const char *first = p;
    p = digits(p, end, &m);
    int64_t count = p - first;
    if (!count || (*first == '0' && count > 1)) n->strict = 0;
    if (p < end && *p == '.') {
        const char *from = ++p;
        p = digits(p, end, &m);
        n->e = from - p;
        if (p == from) n->strict = 0;
        count += p - from;
        n->whole = 0;
    }
    if (!count) return NULL;
    n->m = m;
    if (count > 19)
        for (const char *z = first; z < p && (*z == '0' || *z == '.'); z++) count -= *z == '0';
    n->exact = count <= 19;
    if (p < end && (*p | 32) == 'e') {
        int down = ++p < end && *p == '-';
        if (p < end && (*p == '-' || *p == '+')) p++;
        const char *from = p;
        int64_t x = 0;
        for (; p < end && (unsigned char)(*p - '0') < 10; p++) x = x < 100000 ? x * 10 + (*p - '0') : x;
        if (p == from) return NULL;
        n->e += down ? -x : x;
        n->whole = 0;
    }
    return p;
}

// The nearest double, by the method of Eisel and Lemire ("Number Parsing at a
// Gigabyte per Second", 2021). Returns 0 for numbers of more than 19 digits,
// which are left to `strtod`. `fives` is in powers.h.
static inline int nearest(const Num *n, double *v) {
    if (!n->exact) return 0;
    double d = (double)n->m;
    if (n->m && (n->e < -342 || n->e > 308)) {
        d = n->e < 0 ? 0 : INFINITY;
    } else if (n->m) {
        int zeros = __builtin_clzll(n->m);
        uint64_t m = n->m << zeros;
        const uint64_t *five = fives[n->e + 342];
        unsigned __int128 top = (unsigned __int128)m * five[0];
        if ((top >> 64 & 0x1FF) == 0x1FF) top += (unsigned __int128)m * five[1] >> 64;
        uint64_t high = (uint64_t)(top >> 64), low = (uint64_t)top;
        int up = (int)(high >> 63);
        uint64_t bits = high >> (up + 9);
        int64_t power = (217706 * n->e >> 16) + 63 + up - zeros + 1023;
        // Exactly between two doubles: the even one.
        if (low <= 1 && n->e >= -4 && n->e <= 23 && (bits & 3) == 1 && bits << (up + 9) == high) bits--;
        // The smallest numbers have fewer bits.
        if (power <= 0) bits = power > -63 ? bits >> (1 - power) : 0;
        bits = (bits + (bits & 1)) >> 1;
        // A carry into the next power of two is right in this sum too.
        if (power > 0) bits += (uint64_t)(power - 1) << 52;
        if (bits > 0x7FFull << 52) bits = 0x7FFull << 52;
        memcpy(&d, &bits, 8);
    }
    *v = n->minus ? -d : d;
    return 1;
}

static int fits_i64(const Num *n) { return n->whole && n->exact && n->m <= (uint64_t)INT64_MAX + (uint64_t)n->minus; }
static int64_t as_i64(const Num *n) { return (int64_t)(n->minus ? 0 - n->m : n->m); }

// ---- JSON parsing ----

typedef struct {
    const char *start, *p, *end;
    int64_t number;  // Of this text.
    int depth;
    const char *problem;
    struct Seen {
        uint64_t first, last;
        Str *key;
    } seen[64];      // Keys seen before; objects in a list have the same ones.
    Obj *shape[16];  // The last list of this many keys.
    struct Member {
        Str *key;
        Json *v;
    } *open;  // The members of the groups that are not complete yet.
    int64_t count, room;
    char *text;  // For texts with escapes.
    int64_t used, size;
} Parser;

static Json *p_value(Parser *ps);

static void p_space(Parser *ps) {
    if (ps->p < ps->end && (unsigned char)*ps->p > ' ') return;
    while (ps->p < ps->end && (unsigned char)*ps->p <= ' ' && (*ps->p == ' ' || *ps->p == '\n' || *ps->p == '\r' || *ps->p == '\t')) ps->p++;
}
static void *p_fail(Parser *ps, const char *what) {
    if (!ps->problem) ps->problem = what;
    return NULL;
}
static int p_hex(Parser *ps, uint32_t *v) {
    *v = 0;
    if (ps->end - ps->p < 4) return 0;
    for (int i = 0; i < 4; i++) {
        int c = (unsigned char)*ps->p++;
        if (!isxdigit(c)) return 0;
        *v = *v * 16 + (uint32_t)(isdigit(c) ? c - '0' : (c | 32) - 'a' + 10);
    }
    return 1;
}

// The next quote, backslash or control character.
static const char *p_plain(const char *p, const char *end) {
    const uint64_t ones = 0x0101010101010101;
    for (; end - p >= 8; p += 8) {
        uint64_t v;
        memcpy(&v, p, 8);
        uint64_t quote = v ^ ones * '"', slash = v ^ ones * '\\';
        uint64_t found = ((v - ones * 0x20) & ~v) | ((quote - ones) & ~quote) | ((slash - ones) & ~slash);
        if (found &= ones << 7) return p + __builtin_ctzll(found) / 8;
    }
    while (p < end && (unsigned char)*p >= 0x20 && *p != '"' && *p != '\\') p++;
    return p;
}

// Adds to the text that is being read, which has escapes.
static void p_add(Parser *ps, const char *p, int64_t n) {
    if (!n) return;
    if (ps->used + n > ps->size) {
        ps->size = (ps->used + n) * 2 + 64;
        ps->text = mem(ps->text, (size_t)ps->size);
    }
    copy(ps->text + ps->used, p, (size_t)n);
    ps->used += n;
}

static Str *p_string(Parser *ps) {
    ps->used = 0;
    const char *from = ++ps->p;
    while (ps->p < ps->end) {
        ps->p = p_plain(ps->p, ps->end);
        if (ps->p == ps->end) break;
        if (*ps->p == '"') {
            int64_t n = ps->p++ - from;
            if (!ps->used) return str_new(from, n);
            p_add(ps, from, n);
            return str_new(ps->text, ps->used);
        }
        if (*ps->p != '\\') break;
        p_add(ps, from, ps->p - from);
        if (++ps->p == ps->end) break;
        char e = *ps->p++, b[4];
        int n = 1;
        uint32_t u, low;
        switch (e) {
            case '"': case '\\': case '/': b[0] = e; break;
            case 'n': b[0] = '\n'; break;
            case 't': b[0] = '\t'; break;
            case 'r': b[0] = '\r'; break;
            case 'b': b[0] = '\b'; break;
            case 'f': b[0] = '\f'; break;
            case 'u':
                if (!p_hex(ps, &u)) goto bad;
                if (u >= 0xD800 && u < 0xDC00 && ps->end - ps->p >= 6 && ps->p[0] == '\\' && ps->p[1] == 'u') {
                    const char *back = ps->p;
                    ps->p += 2;
                    if (!p_hex(ps, &low)) goto bad;
                    if (low >= 0xDC00 && low < 0xE000) u = 0x10000 + ((u - 0xD800) << 10) + (low - 0xDC00);
                    else ps->p = back;
                }
                if (u >= 0xD800 && u < 0xE000) u = 0xFFFD;
                n = encode(u, b);
                break;
            default: goto bad;
        }
        p_add(ps, b, n);
        from = ps->p;
    }
bad:
    return p_fail(ps, "invalid text");
}

static Str *p_key(Parser *ps) {
    const char *from = ps->p + 1, *to = p_plain(from, ps->end);
    if (to == ps->end || *to != '"' || to == from) return p_string(ps);
    size_t n = (size_t)(to - from);
    uint64_t first = 0, last = 0;
    if (n >= 8) {
        memcpy(&first, from, 8);
        memcpy(&last, to - 8, 8);
    } else {
        copy((char *)&first, from, n);
    }
    // The start, the end and the length: enough for a key of up to 16 bytes.
    struct Seen *seen = &ps->seen[((first ^ last * 31) * 0x9E3779B97F4A7C15 ^ n << 58) >> 58];
    if (seen->key && seen->first == first && seen->last == last && seen->key->len == (int64_t)n &&
        (n <= 16 || !memcmp(seen->key->data, from, n))) {
        inc(seen->key);
    } else {
        if (seen->key) str_drop(seen->key);
        *seen = (struct Seen){first, last, str_new(from, (int64_t)n)};
        inc(seen->key);
    }
    ps->p = to + 1;
    return seen->key;
}

static Json *p_number(Parser *ps) {
    Num num;
    double v;
    const char *from = ps->p, *after = scan(from, ps->end, &num);
    if (!after || !num.strict) return p_fail(ps, "invalid number");
    ps->p = after;
    if (fits_i64(&num)) return flash_rt_json_i64(as_i64(&num));
    if (nearest(&num, &v)) return flash_rt_json_f64(v);
    char small[64];
    size_t n = (size_t)(after - from);
    char *text = n < sizeof small ? small : mem(NULL, n + 1);
    memcpy(text, from, n);
    text[n] = 0;
    v = strtod(text, NULL);
    if (text != small) free(text);
    return flash_rt_json_f64(v);
}

// Makes a list or object of the members from `base` on.
static Json *p_close(Parser *ps, int64_t base, int is_obj) {
    int64_t n = ps->count - base;
    Json *j = j_new(is_obj ? J_OBJ : J_LIST);
    ps->count = base;
    if (!n) return j;
    struct Member *m = ps->open + base;
    j->len = n;
    j->items = obj_new(n, n, 8);
    for (int64_t i = 0; i < n; i++) j_items(j)[i] = m[i].v;
    if (!is_obj) return j;
    // An object with the keys of an earlier one shares them.
    Obj **shape = n < 16 ? &ps->shape[n] : NULL;
    if (shape && *shape) {
        Str **keys = (Str **)(*shape)->data;
        int64_t same = 0;
        while (same < n && keys[same] == m[same].key) same++;
        if (same == n) {
            for (int64_t i = 0; i < n; i++) str_drop(m[i].key);
            j->keys = *shape;
            inc(j->keys);
            return j;
        }
    }
    j->keys = obj_new(n, n, 8);
    for (int64_t i = 0; i < n; i++) j_keys(j)[i] = m[i].key;
    j_unique(j);
    if (shape && j->len == n) {
        if (*shape && dec(*shape)) flash_rt_list_free(*shape, 8, drop_str_at);
        *shape = j->keys;
        inc(j->keys);
    }
    return j;
}

static Json *p_group(Parser *ps, int is_obj) {
    if (++ps->depth > 512) return p_fail(ps, "nested too deeply");
    char close = is_obj ? '}' : ']';
    int64_t base = ps->count;
    ps->p++;
    p_space(ps);
    if (ps->p < ps->end && *ps->p == close) {
        ps->p++;
        ps->depth--;
        return p_close(ps, base, is_obj);
    }
    for (;;) {
        Str *key = NULL;
        p_space(ps);
        if (is_obj) {
            if (ps->p == ps->end || *ps->p != '"') return p_fail(ps, "expected a key");
            if (!(key = p_key(ps))) return NULL;
            p_space(ps);
            if (ps->p == ps->end || *ps->p != ':') {
                str_drop(key);
                return p_fail(ps, "expected `:`");
            }
            ps->p++;
        }
        Json *v = p_value(ps);
        if (!v) {
            if (key) str_drop(key);
            return NULL;
        }
        if (ps->count == ps->room) {
            ps->room = ps->room ? ps->room * 2 : 64;
            ps->open = mem(ps->open, (size_t)ps->room * sizeof *ps->open);
        }
        ps->open[ps->count++] = (struct Member){key, v};
        p_space(ps);
        if (ps->p < ps->end && *ps->p == ',') {
            ps->p++;
            continue;
        }
        if (ps->p < ps->end && *ps->p == close) {
            ps->p++;
            ps->depth--;
            return p_close(ps, base, is_obj);
        }
        return p_fail(ps, "expected `,` or the end of the group");
    }
}

static Json *p_word(Parser *ps, const char *word, Json *v) {
    size_t n = strlen(word);
    if ((size_t)(ps->end - ps->p) < n || memcmp(ps->p, word, n)) return p_fail(ps, "expected a value");
    ps->p += n;
    return v;
}

static Json *p_value(Parser *ps) {
    p_space(ps);
    if (ps->p == ps->end) return p_fail(ps, "the text ends too early");
    switch (*ps->p) {
        case '{': return p_group(ps, 1);
        case '[': return p_group(ps, 0);
        case 't': return p_word(ps, "true", &j_true);
        case 'f': return p_word(ps, "false", &j_false);
        case 'n': return p_word(ps, "null", &j_null);
        case '"': {
            Str *s = p_string(ps);
            return s ? flash_rt_json_str(s) : NULL;
        }
    }
    if (*ps->p == '-' || isdigit((unsigned char)*ps->p)) return p_number(ps);
    return p_fail(ps, "expected a value");
}

// What a program uses of a value; the compiler says it with a short text, see
// `describe` in compiler/src/demand.rs.
#define WANT_LAST 24
typedef struct Want {
    enum { WANT_ALL, WANT_EACH, WANT_KEYS } kind;
    struct Want *each;
    int32_t n;
    struct {
        Str *key;
        struct Want *value;
    } *keys;
    // The keys of the last object of this text, by place: objects in a list are alike.
    int64_t text;
    int32_t seen;
    struct {
        const char *text;
        int32_t len, key;  // With the quote; `key` is -1 if it is not wanted.
    } last[WANT_LAST];
} Want;

static Want *want_read(const char **p) {
    Want *w = calloc(1, sizeof *w);
    if (!w) fatal("out of memory");
    char kind = *(*p)++;
    w->kind = kind == '*' ? WANT_ALL : kind == '[' ? WANT_EACH : WANT_KEYS;
    if (kind == '[') w->each = want_read(p);
    if (kind != '{') return w;
    while (**p != '}') {
        char *text;
        int64_t len = strtoll(*p, &text, 10);
        w->keys = mem(w->keys, (size_t)(w->n + 1) * sizeof *w->keys);
        Str *key = str_new(++text, len);
        if (key->rc > 0) key->rc = -1, flash_rt_live--;  // It stays.
        *p = text + len;
        w->keys[w->n].key = key;
        w->keys[w->n++].value = want_read(p);
    }
    ++*p;
    return w;
}

// Checks a value as `p_value` does, but makes nothing. The functions return the
// place after what they have read, or NULL if something is wrong. What it is, is
// found out by reading the text again.
static inline const char *skip_space(const char *p, const char *end) {
    while (p < end && (unsigned char)*p <= ' ') {
        if (*p != ' ' && *p != '\n' && *p != '\r' && *p != '\t') return p;
        p++;
    }
    return p;
}

// `p` is after the first quote.
static inline const char *skip_text(const char *p, const char *end) {
    static const char after[256] = {['"'] = 1, ['\\'] = 1, ['/'] = 1, ['b'] = 1, ['f'] = 1, ['n'] = 1, ['r'] = 1, ['t'] = 1, ['u'] = 5};
    for (;;) {
        p = p_plain(p, end);
        if (p == end) return NULL;
        if (*p == '"') return p + 1;
        if (*p != '\\' || end - p < 2) return NULL;
        int n = after[(unsigned char)p[1]];
        if (!n || end - p <= n) return NULL;
        for (int i = 2; i <= n; i++)
            if (!isxdigit((unsigned char)p[i])) return NULL;
        p += n + 1;
    }
}

static inline const char *skip_digits(const char *p, const char *end) {
    while (end - p >= 8) {
        uint64_t x;
        memcpy(&x, p, 8);
        x ^= 0x3030303030303030;
        x = (x | ((x & 0x7F7F7F7F7F7F7F7F) + 0x7676767676767676)) & 0x8080808080808080;
        if (x) return p + __builtin_ctzll(x) / 8;
        p += 8;
    }
    while (p < end && (unsigned)(*p - '0') < 10) p++;
    return p;
}

static inline const char *skip_number(const char *p, const char *end) {
    p += *p == '-';
    const char *q = skip_digits(p, end);
    if (q == p || (*p == '0' && q > p + 1)) return NULL;
    if (q < end && *q == '.') {
        q = skip_digits(p = q + 1, end);
        if (q == p) return NULL;
    }
    if (q < end && (*q | 32) == 'e') {
        q++;
        if (q < end && (*q == '-' || *q == '+')) q++;
        q = skip_digits(p = q, end);
        if (q == p) return NULL;
    }
    return q;
}

static inline const char *skip_word(const char *p, const char *end) {
    if (end - p >= 4 && (!memcmp(p, "true", 4) || !memcmp(p, "null", 4))) return p + 4;
    return end - p >= 5 && !memcmp(p, "false", 5) ? p + 5 : NULL;
}

static const char *skip_group(const char *p, const char *end, int depth);

static inline const char *skip_value(const char *p, const char *end, int depth) {
    p = skip_space(p, end);
    if (p == end) return NULL;
    if (*p == '"') return skip_text(p + 1, end);
    if (*p == '-' || (unsigned)(*p - '0') < 10) return skip_number(p, end);
    if (*p == '{' || *p == '[') return skip_group(p, end, depth + 1);
    return skip_word(p, end);
}

static const char *skip_group(const char *p, const char *end, int depth) {
    if (depth > 512) return NULL;
    int is_obj = *p == '{';
    char close = is_obj ? '}' : ']';
    p = skip_space(p + 1, end);
    if (p < end && *p == close) return p + 1;
    for (;;) {
        if (is_obj) {
            p = skip_space(p, end);
            if (p == end || *p != '"' || !(p = skip_text(p + 1, end))) return NULL;
            p = skip_space(p, end);
            if (p == end || *p++ != ':') return NULL;
        }
        if (!(p = skip_value(p, end, depth))) return NULL;
        p = skip_space(p, end);
        if (p == end) return NULL;
        char c = *p++;
        if (c != ',') return c == close ? p : NULL;
    }
}

// Reads the key at `ps->p`: its number if it is wanted, -1 if it is not, -2 if
// it is no key.
static int32_t want_key(Parser *ps, Want *w, int32_t at) {
    const char *from = ps->p + 1, *to = p_plain(from, ps->end);
    Str *key = NULL;
    int32_t found = -1;
    int plain = to < ps->end && *to == '"';
    if (plain) ps->p = to + 1;
    else if (!(key = p_string(ps))) return -2;
    int64_t n = plain ? to - from : key->len;
    for (int32_t k = 0; k < w->n; k++)
        if (w->keys[k].key->len == n && !memcmp(w->keys[k].key->data, plain ? from : key->data, (size_t)n)) found = k;
    if (key) str_drop(key);
    if (plain && at < WANT_LAST && at <= w->seen && n < 1000 && ps->end - from >= 8) {
        if (at == w->seen) w->seen++;
        w->last[at].text = from;
        w->last[at].len = (int32_t)n + 1;
        w->last[at].key = found;
    }
    return found;
}

// Is the key at `p`, with the quote after it, that of the last object?
static inline int same_key(const char *p, const char *end, const char *text, int32_t n) {
    if (end - p < n || end - p < 8) return 0;
    if (n > 8) return !memcmp(text, p, (size_t)n);
    uint64_t a, b;
    memcpy(&a, text, 8);
    memcpy(&b, p, 8);
    return !((a ^ b) << (64 - 8 * n));
}

// Reads a value of which the program uses only `w`.
static Json *p_some(Parser *ps, Want *w) {
    const char *end = ps->end, *p = ps->p = skip_space(ps->p, end);
    if (p == end) return NULL;
    if (w->kind == WANT_ALL || (*p != '{' && *p != '[')) {
        Num num;
        double v;
        if (*p == 't' || *p == 'f') {
            Json *is = *p == 't' ? &j_true : &j_false;
            if (!(p = skip_word(p, end))) return NULL;
            ps->p = p;
            return is;
        }
        if ((*p != '-' && (unsigned)(*p - '0') >= 10) || end - p < 64 || !(p = scan_usual(p, &num)) || !num.strict) return p_value(ps);
        if (num.whole || !nearest(&num, &v)) return p_value(ps);
        ps->p = p;
        return flash_rt_json_f64(v);
    }
    if (w->text != ps->number) w->text = ps->number, w->seen = 0;
    int is_obj = *p == '{';
    if (!is_obj && w->kind == WANT_KEYS) {
        ps->p = skip_group(p, end, ps->depth + 1);
        return ps->p ? j_new(J_LIST) : NULL;
    }
    if (++ps->depth > 512) return NULL;
    char close = is_obj ? '}' : ']';
    int64_t base = ps->count;
    p = skip_space(p + 1, end);
    if (p < end && *p == close) {
        ps->p = p + 1;
        ps->depth--;
        return p_close(ps, base, is_obj);
    }
    for (int32_t at = 0;; at++) {
        Str *key = NULL;
        Want *of = w->each;
        if (is_obj) {
            p = skip_space(p, end);
            if (p == end || *p != '"') return NULL;
            if (w->kind == WANT_KEYS) {
                int32_t k;
                if (at < w->seen && same_key(p + 1, end, w->last[at].text, w->last[at].len)) {
                    k = w->last[at].key;
                    p += 1 + w->last[at].len;
                } else {
                    ps->p = p;
                    if ((k = want_key(ps, w, at)) == -2) return NULL;
                    p = ps->p;
                }
                of = k < 0 ? NULL : w->keys[k].value;
                if (of) key = w->keys[k].key;
            } else {
                ps->p = p;
                if (!(key = p_key(ps))) return NULL;
                p = ps->p;
            }
            p = skip_space(p, end);
            if (p == end || *p != ':') {
                if (key) str_drop(key);
                return NULL;
            }
            p++;
        }
        if (of) {
            ps->p = p;
            Json *v = p_some(ps, of);
            if (!v) {
                if (key) str_drop(key);
                return NULL;
            }
            p = ps->p;
            if (ps->count == ps->room) {
                ps->room = ps->room ? ps->room * 2 : 64;
                ps->open = mem(ps->open, (size_t)ps->room * sizeof *ps->open);
            }
            ps->open[ps->count++] = (struct Member){key, v};
        } else if (!(p = skip_value(p, end, ps->depth))) {
            return NULL;
        }
        p = skip_space(p, end);
        if (p == end) return NULL;
        char c = *p++;
        if (c == ',') continue;
        if (c != close) return NULL;
        ps->p = p;
        ps->depth--;
        return p_close(ps, base, is_obj);
    }
}

static Json *json_parse(Str *s, Want *want) {
    static int64_t texts;
    Parser ps = {.start = s->data, .p = s->data, .end = s->data + s->len, .number = ++texts};
    Json *j = want ? p_some(&ps, want) : p_value(&ps);
    for (int i = 0; i < 64; i++)
        if (ps.seen[i].key) str_drop(ps.seen[i].key);
    for (int i = 0; i < 16; i++)
        if (ps.shape[i] && dec(ps.shape[i])) flash_rt_list_free(ps.shape[i], 8, drop_str_at);
    // Something is left here only if the text is wrong.
    for (int64_t i = 0; i < ps.count; i++) {
        if (ps.open[i].key) str_drop(ps.open[i].key);
        j_drop(ps.open[i].v);
    }
    free(ps.open);
    free(ps.text);
    if (j) {
        p_space(&ps);
        if (ps.p == ps.end) return j;
        j_drop(j);
        p_fail(&ps, "unexpected text after the value");
    }
    if (want) return json_parse(s, NULL);
    char msg[120];
    snprintf(msg, sizeof msg, "invalid json at byte %lld: %s", (long long)(ps.p - ps.start), ps.problem);
    set_error(str_c(msg));
    return NULL;
}

Json *flash_rt_json_parse(Str *s) { return json_parse(s, NULL); }

// `used` is a literal: the same object at every call from one place.
Json *flash_rt_json_parse_some(Str *s, Str *used) {
    static struct Known {
        Str *used;
        Want *want;
        struct Known *next;
    } *known;
    struct Known *k = known;
    while (k && k->used != used) k = k->next;
    if (!k) {
        char *text = c_str(used);
        const char *p = text;
        k = mem(NULL, sizeof *k);
        *k = (struct Known){used, want_read(&p), known};
        known = k;
        free(text);
    }
    return json_parse(s, k->want);
}

// ---- Numbers from text ----

static int parse_text(Str *s, char *buf, size_t n, const char *type) {
    if (s->len > 0 && s->len < (int64_t)n && !isspace((unsigned char)s->data[0])) {
        memcpy(buf, s->data, (size_t)s->len);
        buf[s->len] = 0;
        return 1;
    }
    char msg[160];
    snprintf(msg, sizeof msg, "\"%.*s\" is not %s", (int)(s->len < 80 ? s->len : 80), s->data, type);
    set_error(utf8(str_c(msg)));
    return 0;
}
static int bad_number(Str *s, const char *type) {
    char tiny[1];
    return parse_text(s, tiny, 0, type);
}
int32_t flash_rt_parse_i64(Str *s, int64_t *v) {
    char buf[80], *end;
    Num num;
    if (scan(s->data, s->data + s->len, &num) == s->data + s->len && s->len && fits_i64(&num)) {
        *v = as_i64(&num);
        return 1;
    }
    if (!parse_text(s, buf, sizeof buf, "an integer")) return 0;
    errno = 0;
    *v = strtoll(buf, &end, 10);
    return (*end == 0 && end - buf == s->len && !errno) || bad_number(s, "an integer");
}
int32_t flash_rt_parse_f64(Str *s, double *v) {
    char buf[400], *end;
    Num num;
    int plain = s->len && scan(s->data, s->data + s->len, &num) == s->data + s->len;
    if (plain && nearest(&num, v)) return 1;
    if (!parse_text(s, buf, sizeof buf, "a number")) return 0;
    *v = strtod(buf, &end);
    // strtod also reads "0x10" and "nan(1)".
    return (*end == 0 && end - buf == s->len && (plain || !strpbrk(buf, "xX("))) || bad_number(s, "a number");
}

// The same for the line of `s` from `i` to `end`, without a copy of it.
static inline const char *line_number(Str *s, int64_t i, int64_t end, Num *n) {
    const char *p = s->data + i, *stop = s->data + end;
    if (stop > p && stop[-1] == '\n') stop--;
    if (stop > p && stop[-1] == '\r') stop--;
    const char *after = s->data + s->len - p >= 64 ? scan_usual(p, n) : NULL;
    return (after == stop ? after : scan(p, s->data + s->len, n)) == stop ? p : NULL;
}
int32_t flash_rt_parse_i64_line(Str *s, int64_t i, int64_t end, int64_t *v) {
    Num num;
    if (line_number(s, i, end, &num) && fits_i64(&num)) return *v = as_i64(&num), 1;
    Str *line = flash_rt_line_at(s, i, end);
    int ok = flash_rt_parse_i64(line, v);
    str_drop(line);
    return ok;
}
int32_t flash_rt_parse_f64_line(Str *s, int64_t i, int64_t end, double *v) {
    Num num;
    if (line_number(s, i, end, &num) && nearest(&num, v)) return 1;
    Str *line = flash_rt_line_at(s, i, end);
    int ok = flash_rt_parse_f64(line, v);
    str_drop(line);
    return ok;
}

// `v` with a fixed number of digits after the point.
Str *flash_rt_fixed(double v, int64_t digits) {
    char buf[400];
    int d = digits < 0 ? 0 : digits > 60 ? 60 : (int)digits;
    snprintf(buf, sizeof buf, "%.*f", d, v);
    return str_c(buf);
}

// Text for `{x:5}`, `{x:<5}`, `{x:>5}` and `{x:05}`. `how` is '<', '>' or '0'.
Str *flash_rt_pad(Str *s, int64_t width, int64_t how) {
    int64_t n = 0;
    for (int64_t i = 0; i < s->len; i++) n += (s->data[i] & 0xC0) != 0x80;
    char fill[1000];
    size_t more = width > n ? (size_t)(width - n) : 0;
    memset(fill, how == '0' ? '0' : ' ', more);
    int64_t sign = how == '0' && s->len && (s->data[0] == '-' || s->data[0] == '+');
    flash_rt_fmt_begin();
    if (how == '<') put(s->data, (size_t)s->len), put(fill, more);
    else put(s->data, (size_t)sign), put(fill, more), put(s->data + sign, (size_t)(s->len - sign));
    return flash_rt_fmt_end();
}
// `how` is 0 if the kind of value decides: numbers go to the right.
Str *flash_rt_json_pad(Json *j, int64_t width, int64_t how, Str *what, const char *file, int32_t line, int32_t col) {
    if (how == '0' && !j_is_num(j)) j_wrong(j, "a number", what, file, line, col);
    flash_rt_fmt_begin();
    flash_rt_print_json(j, 0);
    Str *s = flash_rt_fmt_end(), *r = flash_rt_pad(s, width, how ? how : j_is_num(j) ? '>' : '<');
    str_drop(s);
    return r;
}

int64_t flash_rt_next_id(void) {
    static int64_t id;
    return ++id;
}

// ---- Files and environment ----

// Reads to the end. Takes over `s`, the text read so far.
static Str *read_fd(int fd, Str *s) {
    for (;;) {
        if (s->rc != 1 || s->len == s->cap) s = flash_rt_list_own(s, 1 << 16, 1, NULL, NULL);
        ssize_t n = read(fd, s->data + s->len, io_size((size_t)(s->cap - s->len)));
        if (n < 0 && again(fd, POLLIN)) continue;
        if (n < 0) {
            str_drop(s);
            return NULL;
        }
        if (n == 0) return utf8(s);
        s->len += n;
    }
}

Str *flash_rt_read(Str *path) {
    char *p = c_str(path);
    int fd = open(p, O_RDONLY | O_CLOEXEC);
    struct stat st;
    Str *s = EMPTY;
    if (fd >= 0 && fstat(fd, &st) == 0 && S_ISREG(st.st_mode)) s = flash_rt_list_own(s, st.st_size + 1, 1, NULL, NULL);
    s = fd < 0 ? NULL : read_fd(fd, s);
    if (!s) fail_errno(p);
    if (fd >= 0) close(fd);
    free(p);
    return s;
}

static int32_t save(Str *path, Str *text, int flags) {
    char *p = c_str(path);
    int fd = open(p, O_WRONLY | O_CREAT | O_CLOEXEC | flags, 0666);
    int ok = fd >= 0 && write_all(fd, text->data, (size_t)text->len);
    if (!ok) fail_errno(p);
    if (fd >= 0 && close(fd) != 0 && ok) {
        fail_errno(p);
        ok = 0;
    }
    free(p);
    return ok;
}
int32_t flash_rt_write(Str *path, Str *text) { return save(path, text, O_TRUNC); }
int32_t flash_rt_append(Str *path, Str *text) { return save(path, text, O_APPEND); }
// The content of a file as base64 text.
Str *flash_rt_read_base64(Str *path) {
    static const char set[] = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    char *p = c_str(path);
    FILE *f = fopen(p, "rbe");
    Str *in = f ? obj_new(0, 1 << 16, 1) : NULL;
    for (size_t n = 1; f && n > 0; in->len += (int64_t)n) {
        in = flash_rt_list_own(in, 1 << 16, 1, NULL, NULL);
        n = fread(in->data + in->len, 1, 1 << 16, f);
    }
    int ok = f && !ferror(f);  // A folder opens, but cannot be read.
    if (!ok) fail_errno(p);
    if (f) fclose(f);
    free(p);
    if (!ok) {
        if (in) str_drop(in);
        return NULL;
    }
    Str *out = obj_new(0, (in->len + 2) / 3 * 4 + 1, 1);
    for (int64_t i = 0; i < in->len; i += 3) {
        int64_t n = in->len - i;
        uint32_t v = 0;
        for (int64_t k = 0; k < 3; k++) v = v << 8 | (k < n ? (unsigned char)in->data[i + k] : 0);
        for (int k = 0; k < 4; k++) out->data[out->len++] = k <= n ? set[v >> (18 - 6 * k) & 63] : '=';
    }
    str_drop(in);
    return out;
}
// Writes the bytes that base64 text stands for, such as a picture in JSON.
int32_t flash_rt_write_base64(Str *path, Str *text) {
    static const char set[] = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    int8_t value[256];
    memset(value, -1, sizeof value);
    for (int i = 0; i < 64; i++) value[(unsigned char)set[i]] = (int8_t)i;
    Str *out = obj_new(0, text->len / 4 * 3 + 3, 1);
    uint32_t bits = 0;
    int have = 0;
    for (int64_t i = 0; i < text->len && text->data[i] != '='; i++) {
        int v = value[(unsigned char)text->data[i]];
        if (v < 0) {
            str_drop(out);
            set_error(str_c("this is not base64"));
            return 0;
        }
        bits = bits << 6 | (uint32_t)v;
        if ((have += 6) >= 8) out->data[out->len++] = (char)(bits >> (have -= 8));
    }
    int32_t ok = save(path, out, O_TRUNC);
    str_drop(out);
    return ok;
}

int32_t flash_rt_exists(Str *path) {
    struct stat st;
    char *p = c_str(path);
    int ok = stat(p, &st) == 0;
    free(p);
    return ok;
}

// The names in a folder, sorted.
Obj *flash_rt_files(Str *path) {
    char *p = c_str(path);
    struct dirent **found;
    int n = scandir(p, &found, NULL, alphasort);
    if (n < 0) fail_errno(p);
    free(p);
    if (n < 0) return NULL;
    Obj *list = EMPTY;
    for (int i = 0; i < n; i++) {
        const char *name = found[i]->d_name;
        if (strcmp(name, ".") && strcmp(name, "..")) list = push_ptr(list, utf8(str_c(name)));
        free(found[i]);
    }
    free(found);
    return list;
}

Str *flash_rt_env(Str *name) {
    char *n = c_str(name), *v = getenv(n);
    free(n);
    return v ? utf8(str_c(v)) : NULL;
}
// For this program and the ones it starts.
void flash_rt_set_env(Str *name, Str *value) {
    char *n = c_str(name), *v = c_str(value);
    setenv(n, v, 1);
    free(n), free(v);
}

int32_t flash_rt_cd(Str *path) {
    char *p = c_str(path);
    int ok = chdir(p) == 0;
    if (!ok) fail_errno(p);
    free(p);
    return ok;
}
Str *flash_rt_cwd(void) {
    char *p = getcwd(NULL, 0);
    Str *s = p ? utf8(str_c(p)) : EMPTY;
    free(p);
    return s;
}

// Standard input, or a pipe from another process, read by line.
typedef struct {
    int fd;
    size_t at, n, cap;  // buf[at..n] is read but not used yet.
    char *buf;
} Reader;

// Reads more into the buffer. Returns 0 or less at the end or on failure.
static ssize_t fill(Reader *r) {
    const size_t room = 1 << 14;
    if (r->at == r->n) r->at = r->n = 0;
    if (r->cap - r->n < room) {
        if (r->at > r->cap / 2) {
            memmove(r->buf, r->buf + r->at, r->n - r->at);
            r->n -= r->at;
            r->at = 0;
        } else {
            r->cap = r->cap ? r->cap * 2 : room * 2;
            r->buf = mem(r->buf, r->cap);
        }
    }
    ssize_t n;
    while ((n = read(r->fd, r->buf + r->n, io_size(r->cap - r->n))) < 0 && again(r->fd, POLLIN)) {}
    if (n > 0) r->n += (size_t)n;
    return n;
}

static Str *read_line(Reader *r, char end) {
    Str *s = NULL;
    for (;;) {
        if (r->at == r->n && fill(r) <= 0) {
            if (!s) return NULL;
            break;
        }
        char *from = r->buf + r->at, *nl = memchr(from, end, r->n - r->at);
        size_t len = nl ? (size_t)(nl - from) : r->n - r->at;
        s = str_push(s ? s : EMPTY, from, (int64_t)len);
        r->at += len + (nl != NULL);
        if (nl) break;
    }
    if (s->len && s->data[s->len - 1] == '\r') s->len--;
    return utf8(s);
}

static Reader input;
Str *flash_rt_line(void) {
    flush();  // Show a prompt, or a reply the other side waits for.
    return read_line(&input, '\n');
}
Str *flash_rt_stdin(void) {
    flush();
    // Joined before the UTF-8 check: a character may be half in the buffer.
    Str *s = input.n > input.at ? str_new(input.buf + input.at, (int64_t)(input.n - input.at)) : EMPTY;
    input.at = input.n;
    s = read_fd(STDIN_FILENO, s);
    return s ? s : EMPTY;
}

static int arg_count;
static char **arg_values;
Obj *flash_rt_args(void) {
    Obj *list = EMPTY;
    for (int i = 1; i < arg_count; i++) list = push_ptr(list, utf8(str_c(arg_values[i])));
    return list;
}

double flash_rt_now(void) {
    struct timespec t;
    clock_gettime(CLOCK_REALTIME, &t);
    return (double)t.tv_sec + (double)t.tv_nsec / 1e9;
}
void flash_rt_sleep(double s) {
    flush();
    if (!(s > 0)) return;
    if (s > 1e9) s = 1e9;
    struct timespec t = {(time_t)s, (long)((s - floor(s)) * 1e9)};
    while (nanosleep(&t, &t) && errno == EINTR) {}
}

// ---- Processes ----

static int cloexec_pipe(int p[2]) {
    if (pipe(p)) return -1;
    fcntl(p[0], F_SETFD, FD_CLOEXEC);
    fcntl(p[1], F_SETFD, FD_CLOEXEC);
    return 0;
}

static double steady(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (double)t.tv_sec + (double)t.tv_nsec / 1e9;
}

// Programs that lead a process group, so that all they start can be stopped
// too. Ctrl-C reaches only our own group, so we pass it on.
static volatile pid_t groups[256];
static void stop_groups(int sig) {
    for (int i = 0; i < 256; i++)
        if (groups[i]) kill(-groups[i], sig);
}
static void pass_on(int sig) {
    stop_groups(sig);
    signal(sig, SIG_DFL);
    raise(sig);
}
static void at_exit(void) { stop_groups(SIGTERM); }
static void add_group(pid_t pid) {
    static int ready;
    const int stops[] = {SIGINT, SIGTERM, SIGHUP};
    if (!ready++) {
        atexit(at_exit);
        for (int i = 0; i < 3; i++)
            if (signal(stops[i], pass_on) == SIG_IGN) signal(stops[i], SIG_IGN);
    }
    for (int i = 0; i < 256; i++)
        if (!groups[i]) {
            groups[i] = pid;
            return;
        }
}
static void drop_group(pid_t pid) {
    for (int i = 0; i < 256; i++)
        if (groups[i] == pid) groups[i] = 0;
}

// Starts a program without a shell. `err` may be -1 to share our own.
static pid_t start(Obj *cmd, int in, int out, int err, int group) {
    if (!cmd->len) {
        set_error(str_c("the command is empty"));
        return -1;
    }
    char **argv = mem(NULL, (size_t)(cmd->len + 1) * sizeof *argv);
    for (int64_t i = 0; i < cmd->len; i++) argv[i] = c_str(((Str **)cmd->data)[i]);
    argv[cmd->len] = NULL;
    posix_spawn_file_actions_t fa;
    posix_spawnattr_t at;
    sigset_t defaults;
    posix_spawn_file_actions_init(&fa);
    posix_spawn_file_actions_adddup2(&fa, in, 0);
    posix_spawn_file_actions_adddup2(&fa, out, 1);
    if (err >= 0) posix_spawn_file_actions_adddup2(&fa, err, 2);
    posix_spawnattr_init(&at);
    sigemptyset(&defaults);
    sigaddset(&defaults, SIGPIPE);
    posix_spawnattr_setsigdefault(&at, &defaults);
    posix_spawnattr_setpgroup(&at, 0);
    posix_spawnattr_setflags(&at, (short)(POSIX_SPAWN_SETSIGDEF | (group ? POSIX_SPAWN_SETPGROUP : 0)));
    pid_t pid;
    int e = posix_spawnp(&pid, argv[0], &fa, &at, argv, environ);
    posix_spawnattr_destroy(&at);
    posix_spawn_file_actions_destroy(&fa);
    if (e) {
        errno = e;
        fail_errno(argv[0]);
        pid = -1;
    }
    if (group && pid > 0) add_group(pid);
    for (int64_t i = 0; i < cmd->len; i++) free(argv[i]);
    free(argv);
    return pid;
}

static int64_t exit_code(int st) { return WIFEXITED(st) ? WEXITSTATUS(st) : 128 + WTERMSIG(st); }

static int64_t wait_for(pid_t pid) {
    int st;
    while (waitpid(pid, &st, 0) < 0)
        if (errno != EINTR) return -1;
    return exit_code(st);
}

// A time limit for a group. When it is over, asks the group to stop; 5 seconds
// later forces it to. Remotion needs 2 or 3 to close its browser, which leads
// a group of its own.
typedef struct {
    pid_t pid;
    double end;
    int stops;
} Limit;
static int overdue(Limit *l) {
    if (steady() < l->end) return 0;
    kill(-l->pid, l->stops++ ? SIGKILL : SIGTERM);
    l->end = steady() + 5;
    return l->stops > 1;
}
static int64_t wait_limited(Limit *l) {
    int st = 0;
    pid_t done;
    while (!(done = waitpid(l->pid, &st, WNOHANG))) {
        overdue(l);
        poll(NULL, 0, 2);
    }
    if (l->stops) kill(-l->pid, SIGKILL);  // What is left of the group.
    drop_group(l->pid);
    return done < 0 ? -1 : exit_code(st);
}

// Runs a program to its end, or for `seconds` if that is not 0. Returns [exit
// code, output, error output]; the code is 127 if it did not start, 124 if
// time was up.
Obj *flash_rt_proc_run(Obj *cmd, Str *text, double seconds) {
    flush();
    int in[2] = {-1, -1}, out[2] = {-1, -1}, err[2] = {-1, -1};
    Str *got[2] = {EMPTY, EMPTY};
    int64_t code = 127;
    if (cloexec_pipe(in) || cloexec_pipe(out) || cloexec_pipe(err)) fatal("too many open files");
    int limited = seconds > 0;
    pid_t pid = start(cmd, in[0], out[1], err[1], limited);
    Limit limit = {pid, steady() + seconds, 0};
    close(in[0]), close(out[1]), close(err[1]);
    if (pid < 0) {
        close(in[1]), close(out[0]), close(err[0]);
        got[1] = flash_rt_error();
    } else {
        // Feed and drain together, so that neither side can block the other.
        size_t sent = 0;
        fcntl(in[1], F_SETFL, O_NONBLOCK);
        struct pollfd fds[3] = {{out[0], POLLIN, 0}, {err[0], POLLIN, 0}, {in[1], POLLOUT, 0}};
        while (fds[0].fd >= 0 || fds[1].fd >= 0 || fds[2].fd >= 0) {
            if (fds[2].fd >= 0 && sent == (size_t)text->len) {
                close(in[1]);
                fds[2].fd = -1;
                continue;
            }
            if (limited && overdue(&limit)) break;
            if (poll(fds, 3, limited ? 50 : -1) <= 0) continue;
            for (int i = 0; i < 2; i++) {
                if (fds[i].fd < 0 || !fds[i].revents) continue;
                got[i] = flash_rt_list_own(got[i], 1 << 15, 1, NULL, NULL);
                ssize_t n = read(fds[i].fd, got[i]->data + got[i]->len, 1 << 15);
                if (n > 0) got[i]->len += n;
                else if (n == 0 || errno != EINTR) close(fds[i].fd), fds[i].fd = -1;
            }
            if (fds[2].fd >= 0 && fds[2].revents) {
                ssize_t n = write(in[1], text->data + sent, io_size((size_t)text->len - sent));
                if (n > 0) sent += (size_t)n;
                else if (errno != EINTR && errno != EAGAIN) sent = (size_t)text->len;
            }
        }
        for (int i = 0; i < 3; i++)
            if (fds[i].fd >= 0) close(fds[i].fd);
        code = limited ? wait_limited(&limit) : wait_for(pid);
        if (limit.stops) {
            code = 124;
            char why[80];
            snprintf(why, sizeof why, "\nstopped after %g seconds", seconds);
            got[1] = str_push(got[1], why + !got[1]->len, (int64_t)strlen(why + !got[1]->len));
            set_error(str_c(why + 1));
        }
    }
    char num[24];
    snprintf(num, sizeof num, "%lld", (long long)code);
    return push_ptr(push_ptr(push_ptr(EMPTY, str_c(num)), utf8(got[0])), utf8(got[1]));
}

// Long-running programs we talk to in lines, or in parts that end with another byte.
typedef struct {
    pid_t pid;
    int in;
    Reader out;
    char end;  // Ends each message, in both directions.
} Proc;
static Proc **procs;
static int64_t proc_count;

int64_t flash_rt_proc_spawn(Obj *cmd, int64_t end) {
    flush();
    int in[2], out[2];
    if (cloexec_pipe(in) || cloexec_pipe(out)) fatal("too many open files");
    pid_t pid = start(cmd, in[0], out[1], -1, 1);
    close(in[0]), close(out[1]);
    if (pid < 0) {
        close(in[1]), close(out[0]);
        return -1;
    }
    Proc *p = mem(NULL, sizeof *p);
    p->pid = pid;
    p->in = in[1];
    p->out = (Reader){.fd = out[0]};
    p->end = (char)end;
    fcntl(p->in, F_SETFL, O_NONBLOCK);
    procs = mem(procs, (size_t)(proc_count + 1) * sizeof *procs);
    procs[proc_count] = p;
    return proc_count++;
}
static Proc *proc(int64_t id) { return id >= 0 && id < proc_count ? procs[id] : NULL; }

// Keeps output that arrives meanwhile: a program that cannot write its output
// may stop reading. 0 if it ended or, with a time limit, did not read in time.
static int feed(Proc *p, const char *s, size_t n, double seconds) {
    double end = steady() + seconds;
    struct pollfd fds[2] = {{p->in, POLLOUT, 0}, {p->out.fd, POLLIN, 0}};
    while (n > 0) {
        ssize_t w = write(p->in, s, io_size(n));
        if (w >= 0) {
            s += w;
            n -= (size_t)w;
            continue;
        }
        if (errno == EINTR) continue;
        if (errno != EAGAIN) return 0;
        double left = seconds > 0 ? end - steady() : 1000;
        if (left <= 0) return 0;
        if (poll(fds, 2, (int)((left < 1000 ? left : 1000) * 1000) + 1) > 0 && fds[1].revents && fill(&p->out) <= 0) fds[1].fd = -1;
    }
    return 1;
}

// Waits for ever if `seconds` is 0.
int32_t flash_rt_proc_send(int64_t id, Str *line, double seconds) {
    Proc *p = proc(id);
    errno = 0;
    if (p) {
        Str *s = str_push(str_push(EMPTY, line->data, line->len), &p->end, 1);
        int ok = feed(p, s->data, (size_t)s->len, seconds);
        str_drop(s);
        if (ok) return 1;
    }
    set_error(str_c(p && errno == EAGAIN ? "the process does not read its input" : "the process is not running"));
    return 0;
}

// Waits until a whole line is there, or the output ended. 0 after a timeout.
static int wait_line(Reader *r, char mark, double seconds) {
    double end = steady() + seconds;
    size_t seen = 0;
    while (!memchr(r->buf + r->at + seen, mark, r->n - r->at - seen)) {
        double left = end - steady();
        struct pollfd f = {r->fd, POLLIN, 0};
        if (left <= 0) return 0;
        seen = r->n - r->at;
        if (poll(&f, 1, left > 1000 ? 1000000 : (int)(left * 1000) + 1) > 0 && fill(r) <= 0) return 1;
    }
    return 1;
}

// The next line of output. Waits for ever if `seconds` is 0.
Str *flash_rt_proc_recv(int64_t id, double seconds) {
    Proc *p = proc(id);
    if (p && seconds > 0 && !wait_line(&p->out, p->end, seconds)) {
        set_error(str_c("no answer in time"));
        return NULL;
    }
    Str *s = p ? read_line(&p->out, p->end) : NULL;
    if (!s) set_error(str_c("the process closed its output"));
    return s;
}
// Ends its input and waits; stops it, and what it started, if it does not
// finish in 2 seconds.
// Output that nobody read is dropped, so that it cannot block the program.
int64_t flash_rt_proc_close(int64_t id) {
    Proc *p = proc(id);
    if (!p) return -1;
    procs[id] = NULL;
    close(p->in);
    int st = 0;
    pid_t done = 0;
    double end = steady() + 2;
    struct pollfd out = {p->out.fd, POLLIN, 0};
    while (!(done = waitpid(p->pid, &st, WNOHANG)) && steady() < end) {
        if (poll(&out, 1, out.fd < 0 ? 1 : 10) <= 0) continue;
        p->out.at = p->out.n;
        if (fill(&p->out) <= 0) out.fd = -1;
    }
    int64_t code;
    if (done) {
        code = done < 0 ? -1 : exit_code(st);
        drop_group(p->pid);
    } else {
        Limit now = {p->pid, 0, 0};
        code = wait_limited(&now);
    }
    close(p->out.fd);
    free(p->out.buf);
    free(p);
    return code;
}

// ---- Start, end and failures ----

static char *stack_top;

// Turns endless recursion into a panic; other faults keep their default action.
static void on_fault(int sig, siginfo_t *info, void *context) {
    (void)context;
    struct rlimit r;
    size_t size = getrlimit(RLIMIT_STACK, &r) || r.rlim_cur == RLIM_INFINITY ? (size_t)1 << 30 : (size_t)r.rlim_cur;
    char *at = info->si_addr;
    if (at < stack_top && at > stack_top - size - (1 << 20)) {
        static const char msg[] = "panic: stack overflow (endless recursion?)\n";
        flush();
        write_all(STDERR_FILENO, msg, sizeof msg - 1);
        stop_groups(SIGTERM);
        _exit(101);
    }
    signal(sig, SIG_DFL);
}

static void catch_faults(void) {
    static char stack[1 << 16];
    stack_t alt = {.ss_sp = stack, .ss_size = sizeof stack};
    struct sigaction act = {.sa_sigaction = on_fault, .sa_flags = SA_SIGINFO | SA_ONSTACK};
    char here;
    stack_top = &here + (1 << 16);
    sigaltstack(&alt, NULL);
    sigaction(SIGSEGV, &act, NULL);
    sigaction(SIGBUS, &act, NULL);
}

void flash_rt_start(int argc, char **argv) {
    catch_faults();
    arg_count = argc;
    arg_values = argv;
    signal(SIGPIPE, SIG_IGN);  // Writing to a closed pipe is an ordinary error.
    signal(SIGCHLD, SIG_DFL);  // If our parent ignores it, exit codes are lost.
    // Files opened later must not take the place of a closed standard stream.
    for (int fd = 0; fd < 3; fd++)
        if (fcntl(fd, F_GETFD) < 0) open("/dev/null", O_RDONLY);
}
int64_t flash_rt_test_index(void) { return arg_count > 1 ? atoll(arg_values[1]) : -1; }

// The result is the process exit code: 1 if output was lost.
int32_t flash_rt_finish(void) {
    flush();
    for (int64_t i = 0; i < proc_count; i++) flash_rt_proc_close(i);
    set_error(EMPTY);
    if (flash_rt_live && getenv("FLASH_RT_LEAKS")) {
        fprintf(stderr, "leak: %lld objects\n", (long long)flash_rt_live);
        return 3;
    }
    return out_failed;
}
_Noreturn void flash_rt_exit(int64_t code) {
    flush();
    exit(code == 0 && out_failed ? 1 : (int)code);
}

// Kinds match `Trap` in compiler/src/backend/llvm.rs.
_Noreturn void flash_rt_panic(int32_t kind, const char *file, int32_t line, int32_t col) {
    static const char *const what[] = {
        "integer overflow",
        "division by zero",
        "shift amount is out of range",
        "value does not fit in the target type",
        "the list is empty",
        "the map has no such key",
    };
    die(what[kind], file, line, col);
}
_Noreturn void flash_rt_panic_index(int64_t i, int64_t len, const char *file, int32_t line, int32_t col) {
    char msg[100];
    snprintf(msg, sizeof msg, "index %lld is out of range, length %lld", (long long)i, (long long)len);
    die(msg, file, line, col);
}
_Noreturn void flash_rt_panic_none(const char *file, int32_t line, int32_t col) {
    char *why = c_str(last_error), msg[1300];
    snprintf(msg, sizeof msg, "value is none%s%.1200s", *why ? ": " : "", why);
    die(msg, file, line, col);
}
_Noreturn void flash_rt_panic_str(Str *s, const char *file, int32_t line, int32_t col) { die(c_str(s), file, line, col); }
