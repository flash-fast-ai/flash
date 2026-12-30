// Regular expressions: `re.test`, `find`, `all`, `replace` and `split`.
// This file is compiled as the end of flash_rt.c and uses its helpers.
//
// A pattern becomes a small program. `backtrack` runs it and remembers in a
// bitmap which choice was made at which position, so no choice is made twice
// and the time grows linearly with the text. If the bitmap would get too
// large, `parallel` finds the same match by following all choices at once.
// Rules: specs/language.md, "Regular expressions".

#define RE_MAX_CODE 10000  // Instructions in one pattern.
#define RE_MAX_GROUPS 99
#define RE_MAX_REPEAT 1000
#define RE_MAX_DEPTH 200
#define RE_CACHE 64  // Patterns that stay compiled.
#define RE_BLOCK 512
#define RE_HEADS 6
#define RE_HEAD 3

// Limits of `backtrack`; tests make them small.
static int64_t re_bits_max = (int64_t)8 << 23;  // 8 MB
static int64_t re_stack_max = (int64_t)1 << 20;

enum { R_CHAR, R_SET, R_STAR, R_LAZY, R_SPLIT, R_SAVE, R_AT, R_MATCH };
enum { AT_START, AT_END, AT_LAST, AT_LINE, AT_LINE_END, AT_WORD, AT_NO_WORD };

typedef struct {
    uint32_t lo, hi;
} Range;

typedef struct {
    // By first byte: 0 is not in the set, 1 is, 2 depends on the character.
    uint8_t byte[256];
    int stop;  // The only byte that is not in the set, or -1.
    int32_t ranges, n;  // Characters from U+0080 on, if they differ.
} Set;

// Sixteen bytes that are compared at once.
typedef uint8_t Bytes __attribute__((vector_size(16)));
static inline Bytes bytes_at(const char *p) {
    Bytes b;
    memcpy(&b, p, 16);
    return b;
}

// The bytes that text can start with where a part of the program matches.
typedef struct {
    uint64_t bits[4];
    int any;  // It also matches without reading anything.
} First;

typedef struct {
    int32_t op;
    int32_t x, y;  // Character, set, slot or kind of position; targets of a choice, best first.
    int32_t memo;  // Column in the bitmap.
    int32_t lit, len;  // Bytes of this and all directly following characters.
    uint64_t word, mask;  // The first eight of them; which bits count.
    int32_t next;  // After those characters.
    int32_t first;  // Index of what can follow; for a choice there are two.
    int32_t skip;  // For R_LAZY: table of the bytes to pass over.
    int32_t loop;  // For R_SPLIT: the repeated part can be empty. Coming back with
                   // nothing read ends the loop.
} Inst;

typedef struct {
    char *text;
    int64_t len;
    Inst *code;
    Set *sets;
    Range *ranges;
    First *firsts;
    uint8_t (*skips)[256];
    char *lits;
    int32_t ncode, nsets, nranges, nfirsts, nskips, nlits, groups, memos;
    // How to find a place to start.
    int anchored, any;
    const char *prefix;
    int32_t prefix_len, rare;
    int32_t heads, head_len;  // The ways a match can begin, if they are few.
    char head[RE_HEADS][RE_HEAD];
    Bytes heads16[RE_HEADS][RE_HEAD];  // Each byte sixteen times.
    int32_t lead;  // The set `x` if the pattern starts with `x+`, or -1.
    uint8_t start[256];
    int32_t tries;
    struct Quick *quick;  // See `re_hopeless`.
} Regex;

// ---- Reading a pattern ----

enum { N_EMPTY, N_CHAR, N_SET, N_AT, N_GROUP, N_CAT, N_ALT, N_REPEAT };
enum { F_CASE = 1, F_LINES = 2, F_ALL = 4 };

typedef struct {
    int32_t type, x;  // Character, set, kind of position or group.
    int32_t child, next;
    int32_t min, max, lazy;  // `max` is -1 without a limit.
} Node;

typedef struct {
    Regex *re;
    Str *pat;
    int64_t i;
    int flags, depth;
    Node *nodes;
    int32_t nnodes, cap_nodes, cap_code, cap_sets, cap_ranges, cap_picked;
    Range *picked;  // The class being read.
    int32_t npicked;
    const char *file;
    int32_t line, col;
} Reading;

#define ROOM(array, n, cap)                                                   \
    do {                                                                      \
        if ((n) == (cap)) {                                                   \
            (cap) = (cap) ? (cap) * 2 : 16;                                   \
            (array) = mem((array), (size_t)(cap) * sizeof *(array));          \
        }                                                                     \
    } while (0)

_Noreturn static void re_fail(Reading *r, int64_t at, const char *what) {
    char shown[100], msg[400];
    int64_t n = r->pat->len, chars = 1;
    for (int64_t i = 0; i < at; i++) chars += (r->pat->data[i] & 0xC0) != 0x80;
    int cut = n > 80;
    if (cut)
        for (n = 80; (r->pat->data[n] & 0xC0) == 0x80; n--) {}
    for (int64_t i = 0; i < n; i++) shown[i] = (unsigned char)r->pat->data[i] < ' ' ? ' ' : r->pat->data[i];
    snprintf(shown + n, sizeof shown - (size_t)n, "%s", cut ? "..." : "");
    snprintf(msg, sizeof msg, "regular expression `%s`: %s, at character %lld", shown, what, (long long)chars);
    die(msg, r->file, r->line, r->col);
}

static int re_peek(Reading *r, int64_t ahead) {
    return r->i + ahead < r->pat->len ? (unsigned char)r->pat->data[r->i + ahead] : -1;
}

static uint32_t re_next(Reading *r) {
    uint32_t c;
    r->i += decode(r->pat->data + r->i, &c);
    return c;
}

static int32_t re_node(Reading *r, int type, int32_t x) {
    ROOM(r->nodes, r->nnodes, r->cap_nodes);
    r->nodes[r->nnodes] = (Node){.type = type, .x = x, .child = -1, .next = -1};
    return r->nnodes++;
}

static void re_pick(Reading *r, uint32_t lo, uint32_t hi) {
    ROOM(r->picked, r->npicked, r->cap_picked);
    r->picked[r->npicked++] = (Range){lo, hi};
}

static int re_order(const void *a, const void *b) {
    uint32_t x = ((const Range *)a)->lo, y = ((const Range *)b)->lo;
    return (x > y) - (x < y);
}

// Turns the picked ranges into a set, and forgets them.
static int32_t re_set(Reading *r, int negate) {
    Regex *re = r->re;
    if (r->flags & F_CASE)
        for (int32_t i = 0, n = r->npicked; i < n; i++)
            for (int k = 0; k < 2; k++) {
                uint32_t from = k ? 'a' : 'A', lo = r->picked[i].lo, hi = r->picked[i].hi;
                if (lo < from) lo = from;
                if (hi > from + 25) hi = from + 25;
                if (lo <= hi) re_pick(r, lo ^ 32, hi ^ 32);
            }
    if (r->npicked) qsort(r->picked, (size_t)r->npicked, sizeof(Range), re_order);
    // Join ranges that touch.
    int32_t n = 0;
    for (int32_t i = 0; i < r->npicked; i++) {
        Range g = r->picked[i];
        if (n && g.lo <= r->picked[n - 1].hi + 1) {
            if (g.hi > r->picked[n - 1].hi) r->picked[n - 1].hi = g.hi;
        } else {
            r->picked[n++] = g;
        }
    }
    r->npicked = n;
    if (negate) {
        uint32_t from = 0;
        int32_t k = 0;
        for (int32_t i = 0; i < n; i++) {
            Range g = r->picked[i];
            if (g.lo > from) r->picked[k++] = (Range){from, g.lo - 1};
            from = g.hi + 1;
        }
        r->npicked = k;
        if (from <= 0x10FFFF) re_pick(r, from, 0x10FFFF);
    }
    Set s = {.stop = -1, .ranges = re->nranges};
    for (int32_t i = 0; i < r->npicked; i++) {
        Range g = r->picked[i];
        for (uint32_t c = g.lo; c <= g.hi && c < 0x80; c++) s.byte[c] = 1;
        if (g.hi < 0x80) continue;
        ROOM(re->ranges, re->nranges, r->cap_ranges);
        re->ranges[re->nranges++] = (Range){g.lo < 0x80 ? 0x80 : g.lo, g.hi};
        s.n++;
    }
    r->npicked = 0;
    if (s.n) {
        Range *g = re->ranges + s.ranges;
        int all = g->lo == 0x80 && g->hi == 0x10FFFF;
        memset(s.byte + 0x80, all ? 1 : 2, 0x80);
        if (all) s.n = 0, re->nranges--;
    }
    int out = 0;
    for (int b = 0; b < 256; b++)
        if (s.byte[b] != 1) out++, s.stop = b;
    if (out != 1) s.stop = -1;
    // The same set is often used several times.
    for (int32_t i = re->nsets - 1; i >= 0 && i >= re->nsets - 32; i--) {
        Set *t = &re->sets[i];
        if (t->n == s.n && !memcmp(t->byte, s.byte, 256) &&
            !(s.n && memcmp(re->ranges + t->ranges, re->ranges + s.ranges, (size_t)s.n * sizeof(Range)))) {
            re->nranges = s.ranges;
            return i;
        }
    }
    ROOM(re->sets, re->nsets, r->cap_sets);
    re->sets[re->nsets] = s;
    return re->nsets++;
}

static int32_t re_char(Reading *r, uint32_t c) {
    if (!(r->flags & F_CASE) || c >= 0x80 || !isalpha((int)c)) return re_node(r, N_CHAR, (int32_t)c);
    re_pick(r, c, c);
    return re_node(r, N_SET, re_set(r, 0));
}

// Picks `\d`, `\w`, `\s`, or for a capital letter everything else.
static void re_class(Reading *r, uint32_t c) {
    static const Range digit[] = {{'0', '9'}}, space[] = {{'\t', '\r'}, {' ', ' '}},
                       word[] = {{'0', '9'}, {'A', 'Z'}, {'_', '_'}, {'a', 'z'}};
    const Range *g = digit;
    int n = 1;
    if ((c | 32) == 's') g = space, n = 2;
    if ((c | 32) == 'w') g = word, n = 4;
    uint32_t from = 0;
    for (int i = 0; i < n; i++) {
        if (c & 32) re_pick(r, g[i].lo, g[i].hi);
        else if (g[i].lo > from) re_pick(r, from, g[i].lo - 1);
        from = g[i].hi + 1;
    }
    if (!(c & 32)) re_pick(r, from, 0x10FFFF);
}

static int re_digit(int c, int base) {
    int v = c >= '0' && c <= '9' ? c - '0' : (c | 32) >= 'a' && (c | 32) <= 'f' ? (c | 32) - 'a' + 10 : 99;
    return c >= 0 && v < base ? v : -1;
}

// `\x41`, `\u00e9`, `\U0001F600`, `\x{41}`, `\u{e9}`, after the letter.
static uint32_t re_hex(Reading *r, int64_t at, int digits) {
    uint32_t v = 0;
    int n = 0, braces = re_peek(r, 0) == '{', d;
    if (braces) r->i++, digits = 6;
    for (; n < digits && (d = re_digit(re_peek(r, 0), 16)) >= 0; n++, r->i++) v = v * 16 + (uint32_t)d;
    if (braces ? !n || re_peek(r, 0) != '}' : n < digits) re_fail(r, at, "hexadecimal digits are missing");
    r->i += braces;
    if (v > 0x10FFFF || (v >= 0xD800 && v < 0xE000)) re_fail(r, at, "this is not a character");
    return v;
}

// An escape, with `r->i` after the backslash. Gives the character, or -1 for a
// class, which is picked, or -2 - kind for a position.
static int64_t re_escape(Reading *r, int in_class) {
    int64_t at = r->i - 1;
    if (r->i == r->pat->len) re_fail(r, at, "nothing follows the `\\`");
    uint32_t c = re_next(r);
    switch (c) {
    case 'd': case 'D': case 'w': case 'W': case 's': case 'S': re_class(r, c); return -1;
    case 'n': return '\n';
    case 't': return '\t';
    case 'r': return '\r';
    case 'f': return '\f';
    case 'v': return '\v';
    case 'a': return 7;
    case 'e': return 27;
    case 'x': return re_hex(r, at, 2);
    case 'u': return re_hex(r, at, 4);
    case 'U': return re_hex(r, at, 8);
    case '0': {
        int v = 0, d;
        for (int n = 0; n < 2 && (d = re_digit(re_peek(r, 0), 8)) >= 0; n++, r->i++) v = v * 8 + d;
        return v;
    }
    case 'p': case 'P': re_fail(r, at, "`\\p{...}` is not supported; write the ranges, as in `[a-z\\u00e0-\\u00ff]`");
    }
    if (in_class && c == 'b') return 8;
    if (!in_class) {
        if ((c >= '1' && c <= '9') || c == 'k') re_fail(r, at, "references to a group (`\\1`) are not supported");
        switch (c) {
        case 'b': return -2 - AT_WORD;
        case 'B': return -2 - AT_NO_WORD;
        case 'A': return -2 - AT_START;
        case 'z': case 'Z': return -2 - AT_END;
        }
    }
    if (c < 0x80 && isalnum((int)c)) re_fail(r, at, "unknown escape");
    return c;
}

static int32_t re_brackets(Reading *r) {
    int64_t open = r->i++;
    int negate = re_peek(r, 0) == '^';
    r->i += negate;
    for (int first = 1;; first = 0) {
        int64_t at = r->i;
        int c = re_peek(r, 0);
        if (c < 0) re_fail(r, open, "this `[` is never closed");
        if (c == ']' && !first) break;
        if (c == '[' && re_peek(r, 1) == ':') {
            int64_t k = 2;
            while (re_peek(r, k) > 0 && islower(re_peek(r, k))) k++;
            if (k > 2 && re_peek(r, k) == ':' && re_peek(r, k + 1) == ']')
                re_fail(r, at, "`[:name:]` is not supported; write `a-z`, `0-9`, `\\w` or `\\s`");
        }
        int64_t lo = re_next(r), hi;
        if (lo == '\\') lo = re_escape(r, 1);
        if (re_peek(r, 0) != '-' || re_peek(r, 1) < 0 || re_peek(r, 1) == ']') {
            if (lo >= 0) re_pick(r, (uint32_t)lo, (uint32_t)lo);
            continue;
        }
        r->i++;
        hi = re_next(r);
        if (hi == '\\') hi = re_escape(r, 1);
        if (lo < 0 || hi < 0) re_fail(r, at, "a range goes from one character to another");
        if (lo > hi) re_fail(r, at, "this range is backwards");
        re_pick(r, (uint32_t)lo, (uint32_t)hi);
    }
    r->i++;
    return re_node(r, N_SET, re_set(r, negate));
}

// `*`, `+`, `?`, `{m}`, `{m,}`, `{,n}` or `{m,n}`. Any other `{` is a character.
static int re_quantifier(Reading *r, int32_t *min, int32_t *max) {
    int64_t at = r->i;
    int c = re_peek(r, 0), d;
    *min = c == '+';
    *max = c == '?' ? 1 : -1;
    if (c == '*' || c == '+' || c == '?') return r->i++, 1;
    if (c != '{' || re_peek(r, 1) == '}') return 0;
    r->i++;
    int32_t v[2] = {0, 0};
    int n[2] = {0, 0}, k = 0;
    for (;; r->i++) {
        c = re_peek(r, 0);
        if ((d = re_digit(c, 10)) >= 0) {
            n[k]++;
            v[k] = v[k] > RE_MAX_REPEAT ? v[k] : v[k] * 10 + d;
        } else if (c == ',' && !k) {
            k = 1;
        } else {
            break;
        }
    }
    if (c != '}') return r->i = at, 0;
    r->i++;
    *min = v[0];
    *max = !k ? v[0] : n[1] ? v[1] : -1;
    if (*min > RE_MAX_REPEAT || *max > RE_MAX_REPEAT) re_fail(r, at, "a part can be repeated at most 1000 times");
    if (*max >= 0 && *min > *max) re_fail(r, at, "the first number is larger than the second");
    return 1;
}

static int32_t re_choice(Reading *r);

// After `(?`: flags, a name or `:`. Gives the node of a group or -1 if there
// is nothing to match, as in `(?i)`.
static int32_t re_special(Reading *r, int64_t open, int *capture) {
    int c = re_peek(r, 0), d = re_peek(r, 1);
    *capture = 0;
    if (c == ':') return r->i++, 1;
    if (c == '=' || c == '!' || (c == '<' && (d == '=' || d == '!')))
        re_fail(r, open, "looking ahead or behind is not supported; match more and use a group");
    if (c == '>') re_fail(r, open, "`(?>...)` is not supported; `(?:...)` is");
    if (c == 'P' && d == '=') re_fail(r, open, "references to a group are not supported");
    if (c == '#') {
        while (re_peek(r, 0) >= 0 && re_peek(r, 0) != ')') r->i++;
        if (re_peek(r, 0) < 0) re_fail(r, open, "this `(` is never closed");
        return r->i++, -1;
    }
    if (c == '<' || (c == 'P' && d == '<')) {
        // A name for the reader; the group has a number like all others.
        r->i += c == 'P' ? 2 : 1;
        int64_t from = r->i;
        while ((c = re_peek(r, 0)) >= 0 && (isalnum(c) || c == '_' || c >= 0x80)) r->i++;
        if (c != '>' || r->i == from) re_fail(r, open, "the name of this group is wrong");
        r->i++;
        *capture = 1;
        return 1;
    }
    for (int on = 1;; r->i++) {
        c = re_peek(r, 0);
        int flag = c == 'i' ? F_CASE : c == 'm' ? F_LINES : c == 's' ? F_ALL : 0;
        if (flag) r->flags = on ? r->flags | flag : r->flags & ~flag;
        else if (c == '-' && on) on = 0;
        else if (c == ')' || c == ':') break;
        else re_fail(r, open, "only `(?:`, `(?i)`, `(?m)`, `(?s)` and `(?<name>` can start with `(?`");
    }
    r->i++;
    return c == ':' ? 1 : -1;
}

// One character, class, position or group. -1 if there is nothing to match.
static int32_t re_atom(Reading *r) {
    int64_t at = r->i;
    int32_t min, max, node;
    int c = re_peek(r, 0);
    if (re_quantifier(r, &min, &max)) re_fail(r, at, "there is nothing to repeat here");
    switch (c) {
    case '[': return re_brackets(r);
    case '.':
        r->i++;
        if (!(r->flags & F_ALL)) re_pick(r, '\n', '\n');
        return re_node(r, N_SET, re_set(r, 1));
    case '^': return r->i++, re_node(r, N_AT, r->flags & F_LINES ? AT_LINE : AT_START);
    case '$': return r->i++, re_node(r, N_AT, r->flags & F_LINES ? AT_LINE_END : AT_LAST);
    case '\\': {
        r->i++;
        int64_t e = re_escape(r, 0);
        if (e >= 0) return re_char(r, (uint32_t)e);
        return e == -1 ? re_node(r, N_SET, re_set(r, 0)) : re_node(r, N_AT, (int32_t)(-2 - e));
    }
    case '(': {
        int flags = r->flags, capture = 1;
        r->i++;
        if (re_peek(r, 0) == '?') {
            r->i++;
            if (re_special(r, at, &capture) < 0) return -1;
        }
        if (capture && ++r->re->groups > RE_MAX_GROUPS) re_fail(r, at, "there are more than 99 groups; write `(?:`");
        if (++r->depth > RE_MAX_DEPTH) re_fail(r, at, "groups are nested too deeply");
        node = capture ? re_node(r, N_GROUP, r->re->groups) : -1;
        int32_t child = re_choice(r);
        if (re_peek(r, 0) != ')') re_fail(r, at, "this `(` is never closed");
        r->i++;
        r->depth--;
        r->flags = flags;
        if (!capture) return child;
        r->nodes[node].child = child;
        return node;
    }
    }
    return re_char(r, re_next(r));
}

static int32_t re_sequence(Reading *r) {
    int32_t first = -1, last = -1;
    int c;
    while ((c = re_peek(r, 0)) >= 0 && c != '|' && c != ')') {
        int64_t at = r->i;
        int32_t min, max, node = re_atom(r);
        int64_t mark = r->i;
        int fixed = node < 0 || r->nodes[node].type == N_AT;
        if (re_quantifier(r, &min, &max)) {
            // `(?:^)*` is allowed, as in Python.
            if (fixed && r->pat->data[at] != '(') re_fail(r, mark, "there is nothing to repeat here");
            if (node < 0) re_fail(r, mark, "there is nothing to repeat here");
            int32_t rep = re_node(r, N_REPEAT, 0);
            r->nodes[rep].child = node;
            r->nodes[rep].min = min;
            r->nodes[rep].max = max;
            node = rep;
            if (re_peek(r, 0) == '?') r->nodes[rep].lazy = 1, r->i++;
            else if (re_peek(r, 0) == '+') re_fail(r, r->i, "`*+`, `++` and `?+` are not supported; leave the last `+` out");
            mark = r->i;
            if (re_quantifier(r, &min, &max)) re_fail(r, mark, "this is already repeated; use `(?:...)`");
        }
        if (node < 0) continue;
        if (last < 0) first = node;
        else r->nodes[last].next = node;
        last = node;
    }
    if (first < 0) return re_node(r, N_EMPTY, 0);
    if (first == last) return first;
    int32_t cat = re_node(r, N_CAT, 0);
    r->nodes[cat].child = first;
    return cat;
}

static int32_t re_choice(Reading *r) {
    int32_t first = re_sequence(r), last = first;
    if (re_peek(r, 0) != '|') return first;
    while (re_peek(r, 0) == '|') {
        r->i++;
        int32_t n = re_sequence(r);
        r->nodes[last].next = n;
        last = n;
    }
    int32_t alt = re_node(r, N_ALT, 0);
    r->nodes[alt].child = first;
    return alt;
}

// ---- Compiling ----

static int32_t re_emit(Reading *r, int op, int32_t x) {
    Regex *re = r->re;
    if (re->ncode == RE_MAX_CODE) re_fail(r, 0, "this is too large");
    ROOM(re->code, re->ncode, r->cap_code);
    re->code[re->ncode] = (Inst){.op = op, .x = x, .memo = -1};
    if (op == R_STAR || op == R_LAZY || op == R_SPLIT) re->code[re->ncode].memo = re->memos++;
    return re->ncode++;
}

// A choice between going on and leaving; `re_leave` sets the target later.
static int32_t re_split(Reading *r, int32_t on, int lazy) {
    int32_t s = re_emit(r, R_SPLIT, on);
    r->re->code[s].y = -1;
    if (lazy) r->re->code[s].x = -1, r->re->code[s].y = on;
    return s;
}
static void re_leave(Reading *r, int32_t split) {
    Inst *i = &r->re->code[split];
    *(i->x < 0 ? &i->x : &i->y) = r->re->ncode;
}

static int re_empty(Reading *r, int32_t node) {
    Node n = r->nodes[node];
    if (n.type == N_CHAR || n.type == N_SET) return 0;
    if (n.type == N_REPEAT && !n.min) return 1;
    if (n.type == N_EMPTY || n.type == N_AT) return 1;
    for (int32_t c = n.child; c >= 0; c = n.type == N_CAT || n.type == N_ALT ? r->nodes[c].next : -1)
        if (re_empty(r, c) != (n.type == N_CAT)) return n.type != N_CAT;
    return n.type == N_CAT;
}

static void re_compile(Reading *r, int32_t node) {
    Node n = r->nodes[node];
    Regex *re = r->re;
    switch (n.type) {
    case N_EMPTY: return;
    case N_CHAR: re_emit(r, R_CHAR, n.x); return;
    case N_SET: re_emit(r, R_SET, n.x); return;
    case N_AT: re_emit(r, R_AT, n.x); return;
    case N_GROUP:
        re_emit(r, R_SAVE, 2 * n.x);
        re_compile(r, n.child);
        re_emit(r, R_SAVE, 2 * n.x + 1);
        return;
    case N_CAT:
        for (int32_t c = n.child; c >= 0; c = r->nodes[c].next) re_compile(r, c);
        return;
    case N_ALT: {
        // split, first, jump to the end, split, second, ... A jump is a
        // choice with one target.
        int32_t jumps = -1;
        for (int32_t c = n.child; c >= 0; c = r->nodes[c].next) {
            int more = r->nodes[c].next >= 0;
            int32_t s = more ? re_split(r, re->ncode + 1, 0) : -1;
            re_compile(r, c);
            if (!more) break;
            int32_t j = re_emit(r, R_SPLIT, jumps);
            jumps = j;
            re_leave(r, s);
        }
        while (jumps >= 0) {
            int32_t before = re->code[jumps].x;
            re->code[jumps].x = re->code[jumps].y = re->ncode;
            jumps = before;
        }
        return;
    }
    }
    // Repeated.
    Node c = r->nodes[n.child];
    int32_t from = re->ncode;
    if (n.max < 0 && (c.type == N_CHAR || c.type == N_SET)) {
        for (int32_t k = 0; k < n.min; k++) re_compile(r, n.child);
        if (c.type == N_CHAR) {
            int flags = r->flags;
            r->flags = 0;
            re_pick(r, (uint32_t)c.x, (uint32_t)c.x);
            c.x = re_set(r, 0);
            r->flags = flags;
        }
        re_emit(r, n.lazy ? R_LAZY : R_STAR, c.x);
        return;
    }
    int32_t last = from;
    for (int32_t k = 0; k < n.min; k++) {
        last = re->ncode;
        re_compile(r, n.child);
        if (re->ncode == last) return;  // Repeating nothing.
    }
    if (n.max < 0) {
        // `x*` is `(?:x+)?`, also right if `x` can be empty.
        int32_t enter = n.min ? -1 : re_split(r, re->ncode + 1, n.lazy);
        if (!n.min) last = re->ncode, re_compile(r, n.child);
        int32_t s = re_split(r, last, n.lazy);
        re_leave(r, s);
        if (!n.lazy && re_empty(r, n.child)) {
            re->code[s].loop = 1;
            s = re_emit(r, R_SPLIT, 0);
            re->code[s].x = re->code[s].y = re->ncode;
        }
        if (enter >= 0) re_leave(r, enter);
        return;
    }
    // Each further copy leaves to the same place. The list goes through `len`.
    int32_t open = -1;
    for (int32_t k = n.min; k < n.max; k++) {
        int32_t s = re_split(r, re->ncode + 1, n.lazy);
        re->code[s].len = open;
        open = s;
        re_compile(r, n.child);
        if (re->ncode == s + 1) break;
    }
    while (open >= 0) {
        int32_t before = re->code[open].len;
        re_leave(r, open);
        open = before;
    }
}

static void re_first_bit(First *f, int b) { f->bits[b >> 6] |= (uint64_t)1 << (b & 63); }

// Adds what text can start with at `pc`. Gives up after `budget` steps.
static void re_first(Regex *re, First *f, int32_t pc, uint8_t *seen, int32_t *trail, int *budget) {
    while (!f->any && !seen[pc]) {
        Inst *i = &re->code[pc];
        if (--*budget < 0 || i->op == R_MATCH) {
            f->any = 1;
            return;
        }
        seen[pc] = 1;
        trail[++trail[0]] = pc;
        if (i->op == R_CHAR) {
            re_first_bit(f, (unsigned char)re->lits[i->lit]);
            return;
        }
        if (i->op == R_SET || i->op == R_STAR || i->op == R_LAZY) {
            Set *s = &re->sets[i->x];
            for (int b = 0; b < 0x80; b++)
                if (s->byte[b]) re_first_bit(f, b);
            if (s->byte[0x80] == 1)
                for (int b = 0xC2; b < 0xF5; b++) re_first_bit(f, b);
            for (int32_t k = 0; k < s->n; k++) {
                char lo[4], hi[4];
                encode(re->ranges[s->ranges + k].lo, lo);
                encode(re->ranges[s->ranges + k].hi, hi);
                for (int b = (unsigned char)lo[0]; b <= (unsigned char)hi[0]; b++) re_first_bit(f, b);
            }
            if (i->op == R_SET) return;
        }
        if (i->op == R_SPLIT) {
            if (i->y != i->x) re_first(re, f, i->y, seen, trail, budget);
            pc = i->x;
        } else {
            pc++;
        }
    }
}

static First re_first_of(Regex *re, int32_t pc, uint8_t *seen, int32_t *trail, int budget) {
    First f = {{0}, 0};
    trail[0] = 0;
    re_first(re, &f, pc, seen, trail, &budget);
    for (int32_t k = 1; k <= trail[0]; k++) seen[trail[k]] = 0;
    if (f.any) memset(f.bits, 0xFF, sizeof f.bits);
    return f;
}

// How often a byte is likely to be in text, roughly.
static int re_common(unsigned char c) {
    return c == ' ' || c == 'e' ? 9 : strchr("taoinsr", c) && c ? 8 : islower(c) ? 6 : isdigit(c) ? 6 : isupper(c) ? 3 : 4;
}

// Collects how a match can begin at `pc`, after `text`. Returns 0 if there are
// too many ways, or one of less than two bytes. A longer way is cut off.
static int re_heads(Regex *re, int32_t pc, const char *text, int32_t len, int *budget) {
    char next[RE_HEAD + 4];
    memcpy(next, text, RE_HEAD);
    while (len < RE_HEAD) {
        if (--*budget < 0) return 0;
        Inst *i = &re->code[pc];
        if (i->op == R_SAVE) {
            pc++;
        } else if (i->op == R_SPLIT) {
            if (i->x != i->y && !re_heads(re, i->y, next, len, budget)) return 0;
            pc = i->x;
        } else if (i->op == R_CHAR) {
            len += encode((uint32_t)i->x, next + len);
            pc++;
        } else if (i->op == R_SET && len < RE_HEAD) {
            Set *s = &re->sets[i->x];
            int count = 0;
            for (int b = 0; b < 256; b++) count += s->byte[b] != 0;
            if (count > 2 || s->byte[0x80]) break;
            for (int b = 0; b < 0x80; b++) {
                if (!s->byte[b]) continue;
                next[len] = (char)b;
                if (!re_heads(re, pc + 1, next, len + 1, budget)) return 0;
            }
            return 1;
        } else {
            break;
        }
    }
    if (len < 2) return 0;
    if (len > RE_HEAD) len = RE_HEAD;
    if (len < re->head_len) re->head_len = len;
    for (int32_t k = 0; k < re->heads; k++)
        if (!memcmp(re->head[k], next, (size_t)re->head_len)) return 1;
    if (re->heads == RE_HEADS) return 0;
    memcpy(re->head[re->heads++], next, RE_HEAD);
    return 1;
}

static void re_finish(Regex *re) {
    int32_t n = re->ncode;
    re->lits = mem(NULL, (size_t)n * 4);
    re->firsts = mem(NULL, (size_t)n * 2 * sizeof(First));
    for (int32_t i = 0; i < n; i++)
        if (re->code[i].op == R_CHAR) {
            re->code[i].lit = re->nlits;
            re->nlits += encode((uint32_t)re->code[i].x, re->lits + re->nlits);
        }
    for (int32_t i = n - 1, end = 0; i >= 0; i--) {
        Inst *c = &re->code[i];
        if (c->op != R_CHAR) continue;
        if (c[1].op != R_CHAR) {
            char bytes[4];
            c->next = i + 1;
            end = c->lit + encode((uint32_t)c->x, bytes);
        } else {
            c->next = c[1].next;
        }
        c->len = end - c->lit;
        memcpy(&c->word, re->lits + c->lit, (size_t)(c->len < 8 ? c->len : 8));
        c->mask = c->len < 8 ? ((uint64_t)1 << 8 * c->len) - 1 : ~(uint64_t)0;
    }
    uint8_t *seen = calloc((size_t)n, 1);
    int32_t *trail = mem(NULL, ((size_t)n + 1) * sizeof *trail), lazy = 0;
    if (!seen) fatal("out of memory");
    for (int32_t i = 0; i < n; i++) lazy += re->code[i].op == R_LAZY;
    if (lazy) re->skips = mem(NULL, (size_t)lazy * 256);
    for (int32_t i = 0; i < n; i++) {
        Inst *c = &re->code[i];
        c->first = re->nfirsts;
        if (c->op == R_SPLIT) {
            re->firsts[re->nfirsts++] = re_first_of(re, c->x, seen, trail, 256);
            re->firsts[re->nfirsts++] = re_first_of(re, c->y, seen, trail, 256);
        } else if (c->op == R_STAR || c->op == R_LAZY) {
            First *f = &re->firsts[re->nfirsts++];
            *f = re_first_of(re, i + 1, seen, trail, 256);
            if (c->op != R_LAZY) continue;
            c->skip = re->nskips++;
            for (int b = 0; b < 256; b++)
                re->skips[c->skip][b] = f->bits[b >> 6] >> (b & 63) & 1 ? 0 : re->sets[c->x].byte[b];
        }
    }
    First f = re_first_of(re, 0, seen, trail, n + 1);
    free(seen);
    free(trail);
    re->any = f.any;
    for (int b = 0; b < 256; b++) re->start[b] = f.bits[b >> 6] >> (b & 63) & 1;
    Inst *c = re->code;
    while (c->op == R_SAVE) c++;
    re->anchored = c->op == R_AT && c->x == AT_START;
    re->lead = c->op == R_SET && c[1].op == R_STAR && c[1].x == c->x ? c->x : -1;
    if (c->op == R_CHAR) {
        re->prefix = re->lits + c->lit;
        re->prefix_len = c->len;
        for (int32_t k = 1; k < c->len; k++)
            if (re_common((unsigned char)re->prefix[k]) < re_common((unsigned char)re->prefix[re->rare])) re->rare = k;
    } else {
        char none[RE_HEAD] = {0};
        int budget = 200;
        re->head_len = RE_HEAD;
        if (!re_heads(re, 0, none, 0, &budget)) re->heads = 0;
        for (int32_t k = 0; k < re->heads; k++)
            for (int j = 0; j < RE_HEAD; j++) re->heads16[k][j] = (Bytes){0} + (uint8_t)re->head[k][j];
    }
}

static void re_free(Regex *re) {
    free(re->text);
    free(re->code);
    free(re->sets);
    free(re->ranges);
    free(re->firsts);
    free(re->skips);
    free(re->lits);
    free(re->quick);
    free(re);
}

// The program for a pattern. A pattern with a mistake stops the program.
static Regex *re_get(Str *pat, const char *file, int32_t line, int32_t col) {
    static Regex *cache[RE_CACHE];
    static uint32_t hashes[RE_CACHE];
    static int last, turn;
    Regex *re = cache[last];
    size_t len = (size_t)pat->len;
    if (re && re->len == pat->len && !memcmp(re->text, pat->data, len)) return re;
    uint32_t h = 2166136261u;
    for (size_t i = 0; i < len; i++) h = (h ^ (unsigned char)pat->data[i]) * 16777619u;
    for (int i = 0; i < RE_CACHE; i++) {
        re = cache[i];
        if (re && hashes[i] == h && re->len == pat->len && !memcmp(re->text, pat->data, len)) return last = i, re;
    }
    re = mem(NULL, sizeof *re);
    *re = (Regex){.len = pat->len};
    Reading r = {.re = re, .pat = pat, .file = file, .line = line, .col = col};
    int32_t root = re_choice(&r);
    if (r.i < pat->len) re_fail(&r, r.i, "this `)` closes nothing");
    re_compile(&r, root);
    re_emit(&r, R_MATCH, 0);
    re_finish(re);
    free(r.nodes);
    free(r.picked);
    re->text = c_str(pat);
    if (cache[turn]) re_free(cache[turn]);
    cache[turn] = re;
    hashes[turn] = h;
    last = turn;
    turn = (turn + 1) % RE_CACHE;
    return re;
}

// ---- Matching ----

typedef struct {
    int32_t kind, pc;  // For F_SAVE `pc` is a slot and `p` its old value.
    int64_t p, lo;
} Frame;
enum { B_GO, B_STAR, B_LAZY, B_SAVE };

typedef struct {
    Regex *re;
    const char *t;
    int64_t n;
    int64_t base, limit, high;  // Positions in the bitmap, and the last one used.
    int64_t stride;  // Words per column.
    int64_t cap[2 * (RE_MAX_GROUPS + 1)];  // Start and end of the match and its groups, or -1.
} Match;

static uint64_t *re_bits;  // Zero except while matching.
static int64_t re_bits_cap;
static Frame *re_stack;
static int64_t re_stack_cap;

static void re_begin(Match *m, Regex *re, Str *s) {
    m->re = re;
    m->t = s->data;
    m->n = s->len;
    m->base = m->high = 0;
    m->stride = 0;
    m->limit = INT64_MAX;
    if (!re->memos) return;
    int64_t words = s->len / 64 + 2, most = re_bits_max / 64 / re->memos;
    if (most < 2) most = 2;
    if (words > most) words = most;
    m->stride = words;
    m->limit = words * 64 - 8;
    if (words * re->memos > re_bits_cap) {
        free(re_bits);
        re_bits_cap = words * re->memos;
        re_bits = calloc((size_t)re_bits_cap, 8);
        if (!re_bits) fatal("out of memory");
    }
}

// Clears the bitmap and lets it start at `base`.
static void re_clear(Match *m, int64_t base) {
    int64_t used = (m->high - m->base) / 64 + 1;
    if (used == 1)
        for (int32_t k = 0; k < m->re->memos; k++) re_bits[k * m->stride] = 0;
    else
        for (int32_t k = 0; k < m->re->memos; k++) memset(re_bits + k * m->stride, 0, (size_t)used * 8);
    if (m->stride) m->limit = base + m->stride * 64 - 8;
    m->base = m->high = base;
}

static int re_marked(uint64_t *col, int64_t i) { return col[i >> 6] >> (i & 63) & 1; }

static void re_mark(Match *m, uint64_t *col, int64_t a, int64_t b) {
    if (b > m->high) m->high = b;
    a -= m->base;
    b -= m->base;
    uint64_t first = ~(uint64_t)0 << (a & 63), last = ~(uint64_t)0 >> (63 - (b & 63));
    if (a >> 6 == b >> 6) {
        col[a >> 6] |= first & last;
        return;
    }
    col[a >> 6] |= first;
    for (int64_t w = (a >> 6) + 1; w < b >> 6; w++) col[w] = ~(uint64_t)0;
    col[b >> 6] |= last;
}

// The first marked position in `a..b`, or `b`.
static int64_t re_next_mark(Match *m, uint64_t *col, int64_t a, int64_t b) {
    int64_t i = a - m->base, end = b - m->base;
    if (i >= end) return b;
    uint64_t w = col[i >> 6] & ~(uint64_t)0 << (i & 63);
    while (!w) {
        i = (i | 63) + 1;
        if (i >= end) return b;
        w = col[i >> 6];
    }
    i = (i & ~(int64_t)63) + __builtin_ctzll(w);
    return i < end ? i + m->base : b;
}

static int re_has(const Regex *re, const Set *s, uint32_t c) {
    if (c < 0x80 || s->byte[0x80] < 2) return s->byte[c < 0x80 ? c : 0x80];
    const Range *g = re->ranges + s->ranges;
    int32_t lo = 0, hi = s->n;
    while (lo < hi) {
        int32_t mid = (lo + hi) / 2;
        if (g[mid].hi < c) lo = mid + 1;
        else hi = mid;
    }
    return lo < s->n && g[lo].lo <= c;
}

// The position after the character at `p` if it is in the set, or -1.
static inline int64_t re_step(const Match *m, const Set *s, int64_t p) {
    if (p >= m->n) return -1;
    unsigned char b = (unsigned char)m->t[p];
    if (b < 0x80) return s->byte[b] ? p + 1 : -1;
    if (!s->byte[b]) return -1;
    uint32_t c;
    int len = decode(m->t + p, &c);
    return s->byte[b] == 1 || re_has(m->re, s, c) ? p + len : -1;
}

// Where characters of the set end, going from `p` to `end`.
static int64_t re_run(const Match *m, const Set *s, int64_t p, int64_t end) {
    if (s->stop >= 0) {
        const char *q = p < end ? memchr(m->t + p, s->stop, (size_t)(end - p)) : NULL;
        return q ? q - m->t : end;
    }
    while (p < end) {
        int k = s->byte[(unsigned char)m->t[p]];
        if (k == 1) {
            p++;
            continue;
        }
        int64_t q = k ? re_step(m, s, p) : -1;
        if (q < 0) break;
        p = q;
    }
    return p;
}

static inline int re_can(const Match *m, const First *f, int64_t p) {
    if (p >= m->n) return f->any;
    unsigned char b = (unsigned char)m->t[p];
    return f->bits[b >> 6] >> (b & 63) & 1;
}

static int64_t re_back(const Match *m, int64_t p) {
    do p--;
    while ((m->t[p] & 0xC0) == 0x80);
    return p;
}

static int re_word_byte(unsigned char c) { return c == '_' || (unsigned)(c - '0') < 10 || (unsigned)((c | 32) - 'a') < 26; }
static int re_word(const Match *m, int64_t p) {
    return p >= 0 && p < m->n && re_word_byte((unsigned char)m->t[p]);
}

static int re_at(const Match *m, int kind, int64_t p) {
    switch (kind) {
    case AT_START: return p == 0;
    case AT_END: return p == m->n;
    case AT_LAST: return p == m->n || (p == m->n - 1 && m->t[p] == '\n');
    case AT_LINE: return p == 0 || m->t[p - 1] == '\n';
    case AT_LINE_END: return p == m->n || m->t[p] == '\n';
    }
    return (re_word(m, p - 1) != re_word(m, p)) == (kind == AT_WORD);
}

// Tries to match at `s`: 1 or 0, or -1 if the bitmap or the stack is too
// small. With `more` the match must not be empty.
static int re_backtrack(Match *m, int64_t s, int more) {
    Regex *re = m->re;
    const char *t = m->t;
    int64_t n = m->n, p = s, q, lo, sp = 0;
    int32_t pc = 0;
    Inst *i;
    uint64_t *col;
#define PUSH(...)                                                             \
    do {                                                                      \
        if (sp == re_stack_cap) {                                             \
            if (sp >= re_stack_max) return -1;                                \
            re_stack_cap = sp ? sp * 2 : 64;                                  \
            re_stack = mem(re_stack, (size_t)re_stack_cap * sizeof(Frame));   \
        }                                                                     \
        re_stack[sp++] = (Frame){__VA_ARGS__};                                \
    } while (0)
    for (int k = 2; k < 2 * re->groups + 2; k++) m->cap[k] = -1;
    for (;;) {
        i = &re->code[pc];
        switch (i->op) {
        case R_CHAR:
            if (n - p >= 8) {
                uint64_t text;
                memcpy(&text, t + p, 8);
                if ((text ^ i->word) & i->mask) goto fail;
                if (i->len > 8 && (i->len > n - p || memcmp(t + p, re->lits + i->lit, (size_t)i->len))) goto fail;
            } else if (i->len > n - p || memcmp(t + p, re->lits + i->lit, (size_t)i->len)) {
                goto fail;
            }
            p += i->len;
            pc = i->next;
            continue;
        case R_SET:
            if ((p = re_step(m, &re->sets[i->x], p)) < 0) goto fail;
            pc++;
            if (i[1].op != R_STAR) continue;
            i++;
            goto star;
        case R_AT:
            if (!re_at(m, i->x, p)) goto fail;
            pc++;
            continue;
        case R_SAVE:
            if (sp) PUSH(B_SAVE, i->x, m->cap[i->x], 0);
            m->cap[i->x] = p;
            pc++;
            continue;
        case R_SPLIT: {
            if (i->x == i->y && !i->loop) {
                pc = i->x;
                continue;
            }
            int a = re_can(m, &re->firsts[i->first], p), b = re_can(m, &re->firsts[i->first + 1], p);
            if (!a && !b) goto fail;
            if (p >= m->limit) return -1;
            col = re_bits + i->memo * m->stride;
            if (re_marked(col, p - m->base)) {
                if (!i->loop) goto fail;
                pc = i->y;
                continue;
            }
            re_mark(m, col, p, p);
            if (a && b && i->x != i->y) PUSH(B_GO, i->y, p, 0);
            pc = a ? i->x : i->y;
            continue;
        }
        case R_STAR:
        star: {
            // A mark says that all ends of this run from here on were tried.
            if (p >= m->limit) return -1;
            col = re_bits + i->memo * m->stride;
            if (re_marked(col, p - m->base)) goto fail;
            Set *set = &re->sets[i->x];
            // Most runs are short and have no marks yet.
            uint64_t *word = &col[(p - m->base) >> 6];
            int from = (int)((p - m->base) & 63), most = 63 - from;
            if (set->stop < 0 && !(*word >> from) && most < n - p) {
                int len = 0;
                while (len < most && set->byte[(unsigned char)t[p + len]] == 1) len++;
                if (len < most && !set->byte[(unsigned char)t[p + len]]) {
                    *word |= (((uint64_t)2 << len) - 1) << from;
                    if (p + len > m->high) m->high = p + len;
                    lo = p;
                    p += len;
                    goto shorter;
                }
            }
            for (q = p;;) {
                int64_t stop = n - q > RE_BLOCK ? q + RE_BLOCK : n;
                if (stop > m->limit) stop = m->limit;
                int64_t mark = re_next_mark(m, col, q, stop);
                q = re_run(m, set, q, mark);
                if (q < mark) break;
                if (mark < stop) {
                    q = re_back(m, mark);
                    break;
                }
                if (q == n) break;
                if (q >= m->limit) return -1;
            }
            re_mark(m, col, p, q);
            lo = p;
            p = q;
            goto shorter;
        }
        case R_LAZY: goto longer;
        case R_MATCH:
            if (more && p == s) goto fail;
            m->cap[0] = s;
            m->cap[1] = p;
            return 1;
        }
    shorter:  // Leave the run at `p`, or before it down to `lo`.
        while (!re_can(m, &re->firsts[i->first], p)) {
            if (p == lo) goto fail;
            p = re_back(m, p);
        }
        if (p > lo) PUSH(B_STAR, pc, re_back(m, p), lo);
        pc++;
        continue;
    longer: {  // Leave the run at `p` or later.
        if (p >= m->limit) return -1;
        col = re_bits + i->memo * m->stride;
        if (re_marked(col, p - m->base)) goto fail;
        const uint8_t *skip = re->skips[i->skip];
        for (q = p;;) {
            int64_t stop = n - q > RE_BLOCK ? q + RE_BLOCK : n;
            if (stop > m->limit) stop = m->limit;
            int64_t mark = re_next_mark(m, col, q, stop);
            while (q < mark) {
                int k = skip[(unsigned char)t[q]];
                if (k == 1) {
                    q++;
                    continue;
                }
                int64_t to = k ? re_step(m, &re->sets[i->x], q) : -1;
                if (to < 0) break;
                q = to;
            }
            if (q < mark) break;
            if (mark < stop) {
                re_mark(m, col, p, mark);
                goto fail;
            }
            if (q == n) break;
            if (q >= m->limit) return -1;
        }
        re_mark(m, col, p, q);
        if (!re_can(m, &re->firsts[i->first], q)) goto fail;
        PUSH(B_LAZY, pc, q, 0);
        p = q;
        pc++;
        continue;
    }
    fail:
        if (!sp) return 0;
        Frame f = re_stack[--sp];
        if (f.kind == B_SAVE) {
            m->cap[f.pc] = f.p;
            goto fail;
        }
        pc = f.pc;
        p = f.p;
        i = &re->code[pc];
        if (f.kind == B_STAR) {
            lo = f.lo;
            goto shorter;
        }
        if (f.kind == B_LAZY) {
            if ((p = re_step(m, &re->sets[i->x], p)) < 0) goto fail;
            goto longer;
        }
    }
#undef PUSH
}

// ---- A quick no ----

// Most places where a match could start have none. A table of states, made as
// they are needed, follows all choices at once, one step for each byte. It is
// asked first and answers only whether there surely is no match.

#define RE_STATES 100
#define RE_QUICK_CODE 256  // Instructions.
#define RE_QUICK_TEXT 64   // Bytes to look at, so that all tries take linear time.
enum { Q_NEW = -1, Q_NO = -2, Q_MAYBE = -3 };
enum { C_START, C_LINE, C_WORD, C_OTHER };  // What is before a place.

typedef struct Quick {
    int16_t next[RE_STATES][256];
    uint64_t set[RE_STATES][RE_QUICK_CODE / 64];  // Instructions to go on with.
    uint8_t before[RE_STATES];
    int16_t start[4];
    int count;
} Quick;

static int re_before(unsigned char c) { return c == '\n' ? C_LINE : re_word_byte(c) ? C_WORD : C_OTHER; }

static int16_t re_state(Quick *q, const uint64_t *set, int before) {
    for (int k = 0; k < q->count; k++)
        if (q->before[k] == before && !memcmp(q->set[k], set, sizeof q->set[k])) return (int16_t)k;
    if (q->count == RE_STATES) return Q_MAYBE;
    int k = q->count++;
    memcpy(q->set[k], set, sizeof q->set[k]);
    q->before[k] = (uint8_t)before;
    memset(q->next[k], 0xFF, sizeof q->next[k]);
    return (int16_t)k;
}

// Where byte `c` leads from state `k`.
static int16_t re_lead(const Regex *re, Quick *q, int k, unsigned char c) {
    if (c >= 0x80) return Q_MAYBE;
    int before = q->before[k];
    uint64_t seen[RE_QUICK_CODE / 64] = {0}, then[RE_QUICK_CODE / 64] = {0};
    int32_t todo[3 * RE_QUICK_CODE], n = 0, some = 0;
    for (int32_t pc = 0; pc < re->ncode; pc++)
        if (q->set[k][pc >> 6] >> (pc & 63) & 1) todo[n++] = pc;
    while (n) {
        int32_t pc = todo[--n], to = -1;
        if (seen[pc >> 6] >> (pc & 63) & 1) continue;
        seen[pc >> 6] |= (uint64_t)1 << (pc & 63);
        const Inst *i = &re->code[pc];
        switch (i->op) {
        case R_CHAR:
            if (i->x == c) to = pc + 1;
            break;
        case R_SET:
            if (re->sets[i->x].byte[c]) to = pc + 1;
            break;
        case R_STAR: case R_LAZY:
            if (re->sets[i->x].byte[c]) to = pc;
            todo[n++] = pc + 1;
            break;
        case R_SPLIT:
            todo[n++] = i->x;
            if (i->y != i->x) todo[n++] = i->y;
            break;
        case R_SAVE: todo[n++] = pc + 1; break;
        case R_AT: {
            int here;
            switch (i->x) {
            case AT_START: here = before == C_START; break;
            case AT_END: here = 0; break;
            case AT_LAST:
                if (c == '\n') return Q_MAYBE;
                here = 0;
                break;
            case AT_LINE: here = before == C_START || before == C_LINE; break;
            case AT_LINE_END: here = c == '\n'; break;
            default: here = ((before == C_WORD) != re_word_byte(c)) == (i->x == AT_WORD);
            }
            if (here) todo[n++] = pc + 1;
            break;
        }
        case R_MATCH: return Q_MAYBE;
        }
        if (to >= 0) then[to >> 6] |= (uint64_t)1 << (to & 63), some = 1;
    }
    return some ? re_state(q, then, re_before(c)) : Q_NO;
}

// Is there surely no match at `s`? False says nothing.
static int re_hopeless(const Match *m, int64_t s) {
    Regex *re = m->re;
    if (re->tries < 50) return re->tries++, 0;
    Quick *q = re->quick;
    if (!q) {
        if (re->ncode > RE_QUICK_CODE) return 0;
        q = re->quick = mem(NULL, sizeof *q);
        q->count = 0;
        uint64_t set[RE_QUICK_CODE / 64] = {1};
        for (int before = 0; before < 4; before++) q->start[before] = re_state(q, set, before);
    }
    if (m->n - s < RE_QUICK_TEXT) return 0;
    const unsigned char *t = (const unsigned char *)m->t + s, *end = t + RE_QUICK_TEXT;
    int k = q->start[s ? re_before(t[-1]) : C_START];
    while (t < end) {
        int to = q->next[k][*t];
        if (to < 0) {
            if (to == Q_NEW) to = q->next[k][*t] = re_lead(re, q, k, *t);
            if (to < 0) return to == Q_NO;
        }
        k = to;
        t++;
    }
    return 0;
}

// The next place at or after `p` with one of the heads, 32 places at a time.
// At the end of the text it may return a place without one. Called with fixed
// numbers for `heads` and `len`, so that the loops in it disappear.
__attribute__((always_inline)) static inline int64_t re_heads_at(const Regex *re, const char *t, int64_t p, int64_t n, int heads, int len) {
    for (; p + 32 + RE_HEAD <= n; p += 32) {
        Bytes found[2] = {{0}, {0}};
        for (int half = 0; half < 2; half++) {
            const char *at = t + p + 16 * half;
            Bytes text[RE_HEAD] = {bytes_at(at), bytes_at(at + 1), bytes_at(at + 2)};
            for (int k = 0; k < heads; k++) {
                Bytes same = (Bytes)(text[0] == re->heads16[k][0]);
                for (int j = 1; j < len; j++) same &= (Bytes)(text[j] == re->heads16[k][j]);
                found[half] |= same;
            }
        }
#ifdef __ARM_NEON
        // Every byte becomes four bits.
        uint64_t a = vget_lane_u64(vreinterpret_u64_u8(vshrn_n_u16(vreinterpretq_u16_u8((uint8x16_t)found[0]), 4)), 0);
        uint64_t b = vget_lane_u64(vreinterpret_u64_u8(vshrn_n_u16(vreinterpretq_u16_u8((uint8x16_t)found[1]), 4)), 0);
        if (!(a | b)) continue;
        return p + (a ? 0 : 16) + __builtin_ctzll(a ? a : b) / 4;
#else
        uint64_t part[4];
        memcpy(part, found, 32);
        if (!(part[0] | part[1] | part[2] | part[3])) continue;
        int k = 0;
        while (!part[k]) k++;
        return p + 8 * k + __builtin_ctzll(part[k]) / 8;
#endif
    }
    return p;
}
static int64_t re_find_head(const Regex *re, const char *t, int64_t p, int64_t n) {
    if (re->head_len == 3) {
        if (re->heads == 1) return re_heads_at(re, t, p, n, 1, 3);
        if (re->heads == 2) return re_heads_at(re, t, p, n, 2, 3);
    }
    return re_heads_at(re, t, p, n, re->heads, re->head_len);
}

// The next place at or after `p` where a match may start, or -1.
static int64_t re_start(const Match *m, int64_t p) {
    const Regex *re = m->re;
    const char *t = m->t;
    if (re->anchored) return p == 0 ? 0 : -1;
    if (re->prefix) {
        int32_t len = re->prefix_len, rare = re->rare;
        for (; len <= m->n - p; p++) {
            const char *q = memchr(t + p + rare, re->prefix[rare], (size_t)(m->n - p - len + 1));
            if (!q) return -1;
            p = q - t - rare;
            if (!memcmp(t + p, re->prefix, (size_t)len)) return p;
        }
        return -1;
    }
    if (re->any) return p;
    if (re->heads) p = re_find_head(re, t, p, m->n);
    while (p < m->n && !re->start[(unsigned char)t[p]]) p++;
    return p < m->n ? p : -1;
}

// ---- All choices at once ----

typedef struct {
    int32_t *order, n;  // Instructions that wait for a character, best first.
    uint8_t *seen;
    int64_t *cap;
} Threads;

typedef struct {
    Match *m;
    int32_t slots;
    int64_t *cap;
    struct {
        int32_t kind, x;
        int64_t old;
    } *stack;
} Crowd;

// Adds `pc` and all it leads to without reading a character.
static void re_add(Crowd *c, Threads *l, int32_t pc, int64_t p) {
    enum { GO, SAVED, WAIT };
    Regex *re = c->m->re;
    int32_t sp = 0;
    c->stack[sp].kind = GO;
    c->stack[sp++].x = pc;
    while (sp) {
        sp--;
        pc = c->stack[sp].x;
        if (c->stack[sp].kind == SAVED) {
            c->cap[pc] = c->stack[sp].old;
            continue;
        }
        int wait = c->stack[sp].kind == WAIT;
        while (!wait) {
            Inst *i = &re->code[pc];
            if (l->seen[pc]) {
                if (!i->loop) break;
                pc = i->y;
                continue;
            }
            l->seen[pc] = 1;
            if (i->op == R_SPLIT) {
                if (i->y != i->x) c->stack[sp].kind = GO, c->stack[sp++].x = i->y;
                pc = i->x;
            } else if (i->op == R_SAVE) {
                c->stack[sp].kind = SAVED;
                c->stack[sp].old = c->cap[i->x];
                c->stack[sp++].x = i->x;
                c->cap[i->x] = p;
                pc++;
            } else if (i->op == R_AT) {
                if (!re_at(c->m, i->x, p)) break;
                pc++;
            } else if (i->op == R_LAZY) {
                c->stack[sp].kind = WAIT;
                c->stack[sp++].x = pc;
                pc++;
            } else {
                if (i->op == R_STAR) c->stack[sp].kind = GO, c->stack[sp++].x = pc + 1;
                wait = 1;
            }
        }
        if (!wait) continue;
        memcpy(l->cap + (int64_t)l->n * c->slots, c->cap, (size_t)c->slots * 8);
        l->order[l->n++] = pc;
    }
}

static int re_parallel(Match *m, int64_t s, int more) {
    Regex *re = m->re;
    int32_t n = re->ncode;
    size_t slots = (size_t)re->groups * 2 + 2;
    Crowd c = {.m = m, .slots = (int32_t)slots};
    Threads a[2], *now = &a[0], *then = &a[1];
    for (int k = 0; k < 2; k++) {
        a[k].n = 0;
        a[k].order = mem(NULL, (size_t)n * 4);
        a[k].seen = mem(NULL, (size_t)n);
        memset(a[k].seen, 0, (size_t)n);
        a[k].cap = mem(NULL, (size_t)n * slots * 8);
    }
    c.cap = mem(NULL, slots * 8);
    c.stack = mem(NULL, ((size_t)n * 2 + 2) * sizeof *c.stack);
    int found = 0;
    for (int64_t p = s;;) {
        if (!now->n) {
            if (found || (p = re_start(m, p)) < 0) break;
            memset(now->seen, 0, (size_t)n);  // Seen before the jump to `p`.
        }
        if (!found && (now->n == 0 || re->any || (p < m->n && re->start[(unsigned char)m->t[p]]))) {
            memset(c.cap, -1, slots * 8);
            c.cap[0] = p;
            re_add(&c, now, 0, p);
        }
        uint32_t ch = 0;
        int64_t next = p < m->n ? p + decode(m->t + p, &ch) : p;
        for (int32_t k = 0; k < now->n; k++) {
            int32_t pc = now->order[k];
            Inst *i = &re->code[pc];
            int64_t *cap = now->cap + (size_t)k * slots;
            if (i->op == R_MATCH) {
                if (more && p == s) continue;
                memcpy(m->cap, cap, slots * 8);
                m->cap[1] = p;
                found = 1;
                break;  // What follows is worse.
            }
            if (next == p) continue;
            if (i->op == R_CHAR ? ch != (uint32_t)i->x : !re_has(re, &re->sets[i->x], ch)) continue;
            memcpy(c.cap, cap, slots * 8);
            re_add(&c, then, i->op == R_CHAR || i->op == R_SET ? pc + 1 : pc, next);
        }
        now->n = 0;
        memset(now->seen, 0, (size_t)n);
        Threads *swap = now;
        now = then;
        then = swap;
        if (next == p) break;
        p = next;
    }
    for (int k = 0; k < 2; k++) {
        free(a[k].order);
        free(a[k].seen);
        free(a[k].cap);
    }
    free(c.cap);
    free(c.stack);
    return found;
}

// Finds the first match from `p` on. With `more`, not an empty one at `p`.
static int re_search(Match *m, int64_t p, int more) {
    Regex *re = m->re;
    for (int64_t s = p;;) {
        if ((s = re_start(m, s)) < 0) return 0;
        // Marks before `s` mean nothing from here on. Staying at the start of
        // the bitmap keeps it in the cache.
        if (m->stride && s > m->high) re_clear(m, s);
        int r = re_hopeless(m, s) ? 0 : re_backtrack(m, s, more && s == p);
        if (r < 0) {
            int again = s > m->base;
            re_clear(m, s);  // The marks of an unfinished search mean nothing.
            if (again) continue;
            return re_parallel(m, s, more && s == p);
        }
        if (r) {
            // Everything tried after the end has failed and stays marked. At
            // the end itself the next search starts.
            int64_t e = m->cap[1] - m->base;
            if (m->cap[1] <= m->high)
                for (int32_t k = 0; k < re->memos; k++) re_bits[k * m->stride + (e >> 6)] &= ~((uint64_t)1 << (e & 63));
            return 1;
        }
        if (s >= m->n) return 0;
        // If `x+` and the rest failed here, they fail in the whole run.
        int64_t from = s;
        if (re->lead >= 0) s = re_run(m, &re->sets[re->lead], s, m->n);
        if (s == from)
            do s++;
            while (s < m->n && (m->t[s] & 0xC0) == 0x80);
    }
}

static Str *re_group(Match *m, int k) {
    int64_t a = m->cap[2 * k], b = m->cap[2 * k + 1];
    return a < 0 || b < 0 ? EMPTY : str_new(m->t + a, b - a);
}

static Obj *re_row(Match *m) {
    int n = m->re->groups + 1;
    Obj *row = flash_rt_list_new(n, sizeof(Str *));
    for (int k = 0; k < n; k++) ((Str **)row->data)[k] = re_group(m, k);
    return row;
}

int32_t flash_rt_re_test(Str *s, Str *pat, const char *file, int32_t line, int32_t col) {
    Match m;
    re_begin(&m, re_get(pat, file, line, col), s);
    int found = re_search(&m, 0, 0);
    re_clear(&m, 0);
    return found;
}

Obj *flash_rt_re_find(Str *s, Str *pat, const char *file, int32_t line, int32_t col) {
    Match m;
    re_begin(&m, re_get(pat, file, line, col), s);
    Obj *row = re_search(&m, 0, 0) ? re_row(&m) : NULL;
    re_clear(&m, 0);
    return row;
}

// Goes through all matches as Python does: an empty match may directly
// follow another match, but not an empty one.
#define EACH_MATCH(m, at) for (int64_t at = 0, more = 0; re_search(&m, at, (int)more); at = m.cap[1], more = m.cap[0] == at)

Obj *flash_rt_re_all(Str *s, Str *pat, const char *file, int32_t line, int32_t col) {
    Match m;
    Obj *list = EMPTY;
    re_begin(&m, re_get(pat, file, line, col), s);
    EACH_MATCH(m, at) list = push_ptr(list, re_row(&m));
    re_clear(&m, 0);
    return list;
}

// Gives the parts between the matches, and groups as parts of their own.
Obj *flash_rt_re_split(Str *s, Str *pat, const char *file, int32_t line, int32_t col) {
    Match m;
    Obj *list = EMPTY;
    int64_t from = 0;
    re_begin(&m, re_get(pat, file, line, col), s);
    EACH_MATCH(m, at) {
        list = push_ptr(list, str_new(s->data + from, m.cap[0] - from));
        for (int k = 1; k <= m.re->groups; k++) list = push_ptr(list, re_group(&m, k));
        from = m.cap[1];
    }
    re_clear(&m, 0);
    return push_ptr(list, str_new(s->data + from, s->len - from));
}

Str *flash_rt_re_replace(Str *s, Str *pat, Str *with, const char *file, int32_t line, int32_t col) {
    Match m;
    Regex *re = re_get(pat, file, line, col);
    const char *w = with->data, *end = w + with->len;
    for (const char *p = w; p + 1 < end && (p = memchr(p, '$', (size_t)(end - p - 1))); p += 2)
        if (isdigit((unsigned char)p[1]) && p[1] - '0' > re->groups) {
            char msg[120];
            snprintf(msg, sizeof msg, "the replacement has `$%c`, but the pattern has %d group%s; `$$` is a plain `$`", p[1],
                     re->groups, re->groups == 1 ? "" : "s");
            die(msg, file, line, col);
        }
    Str *r = EMPTY;
    int64_t from = 0;
    int found = 0;
    re_begin(&m, re, s);
    EACH_MATCH(m, at) {
        found = 1;
        r = str_push(r, s->data + from, m.cap[0] - from);
        from = m.cap[1];
        for (const char *p = w; p < end;) {
            const char *d = memchr(p, '$', (size_t)(end - p));
            if (!d || d + 1 == end) d = end;
            r = str_push(r, p, d - p);
            if (d == end) break;
            int k = d[1] - '0';
            if (k >= 0 && k <= 9) {
                if (m.cap[2 * k] >= 0) r = str_push(r, s->data + m.cap[2 * k], m.cap[2 * k + 1] - m.cap[2 * k]);
            } else {
                r = str_push(r, "$", 1);
            }
            p = d + (d[1] == '$' || (k >= 0 && k <= 9) ? 2 : 1);
        }
    }
    re_clear(&m, 0);
    if (!found) {
        inc(s);
        return s;
    }
    return str_push(r, s->data + from, s->len - from);
}
