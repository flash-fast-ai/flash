// Runs a compiled program without linking it: `runner program.o [args]`.
//
// macOS checks every new executable the first time it runs, which takes far
// longer than compiling a small program. This runner is linked with the
// runtime once per machine; programs are then only data to it. It places the
// sections of the object file in memory and applies the relocations, as the
// linker would. Used by `flash run` and `flash test` on Apple silicon; any
// object it cannot handle makes it exit with code 126 before the program
// starts. `flash` tries it once per machine and links programs if it fails.

#include <dlfcn.h>
#include <fcntl.h>
#include <libkern/OSCacheControl.h>
#include <mach-o/arm64/reloc.h>
#include <mach-o/loader.h>
#include <mach-o/nlist.h>
#include <mach-o/reloc.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <unistd.h>

#define FAIL(why) (fprintf(stderr, "flash loader: %s\n", why), exit(126))

enum { STUB = 16 };  // Bytes of a jump to an address that is far away.

static uint64_t align(uint64_t n, uint64_t to) { return (n + to - 1) & ~(to - 1); }

int main(int argc, char **argv) {
    if (argc < 2) FAIL("no program");
    int fd = open(argv[1], O_RDONLY);
    struct stat st;
    if (fd < 0 || fstat(fd, &st)) FAIL("cannot read the program");
    size_t size = (size_t)st.st_size;
    const char *file = mmap(NULL, size, PROT_READ, MAP_PRIVATE, fd, 0);
    if (file == MAP_FAILED) FAIL("cannot read the program");
    close(fd);
#define CHECK(at, n) \
    if ((uint64_t)(at) > size || (uint64_t)(n) > size - (uint64_t)(at)) FAIL("the program is damaged")

    CHECK(0, sizeof(struct mach_header_64));
    const struct mach_header_64 *head = (const void *)file;
    if (head->magic != MH_MAGIC_64 || head->cputype != CPU_TYPE_ARM64 || head->filetype != MH_OBJECT) FAIL("not an object file");
    const struct section_64 *sects = NULL;
    const struct symtab_command *tab = NULL;
    uint32_t count = 0;
    size_t at = sizeof *head;
    for (uint32_t i = 0; i < head->ncmds; i++) {
        CHECK(at, sizeof(struct load_command));
        const struct load_command *c = (const void *)(file + at);
        CHECK(at, c->cmdsize);
        if (c->cmd == LC_SEGMENT_64) {
            const struct segment_command_64 *seg = (const void *)c;
            CHECK(at, sizeof *seg + (uint64_t)seg->nsects * sizeof *sects);
            count = seg->nsects;
            sects = (const void *)(seg + 1);
        }
        if (c->cmd == LC_SYMTAB) {
            CHECK(at, sizeof *tab);
            tab = (const void *)c;
        }
        if (c->cmdsize == 0) FAIL("the program is damaged");
        at += c->cmdsize;
    }
    if (!sects || !tab) FAIL("the program has no code");
    CHECK(tab->symoff, (uint64_t)tab->nsyms * sizeof(struct nlist_64));
    const struct nlist_64 *syms = (const void *)(file + tab->symoff);
    const char *names = file + tab->stroff;
    CHECK(tab->stroff, tab->strsize);

    // Code and data are apart: a page is never writable and executable at once.
    uint64_t *base = calloc(count + 1, sizeof *base), code = 0, data = 0;
    char *is_code = calloc(count + 1, 1), *skip = calloc(count + 1, 1);
    for (uint32_t i = 0; i < count; i++) {
        const struct section_64 *s = &sects[i];
        int zero = (s->flags & SECTION_TYPE) == S_ZEROFILL;
        if (!zero) CHECK(s->offset, s->size);
        CHECK(s->reloff, (uint64_t)s->nreloc * sizeof(struct relocation_info));
        skip[i] = (s->flags & S_ATTR_DEBUG) || !strncmp(s->segname, "__LD", 16) || !strncmp(s->sectname, "__eh_frame", 16);
        if (skip[i]) continue;
        is_code[i] = (s->flags & (S_ATTR_PURE_INSTRUCTIONS | S_ATTR_SOME_INSTRUCTIONS)) != 0;
        uint64_t *end = is_code[i] ? &code : &data;
        base[i] = align(*end, 1ull << s->align);
        *end = base[i] + s->size;
    }
    uint64_t stubs = align(code, 16), slots = align(data, 8), page = (uint64_t)getpagesize();
    code = align(stubs + (uint64_t)tab->nsyms * STUB + 1, page);
    data = align(slots + (uint64_t)tab->nsyms * 8 + 1, page);
    char *text = mmap(NULL, code, PROT_READ | PROT_WRITE | PROT_EXEC, MAP_PRIVATE | MAP_ANON | MAP_JIT, -1, 0);
    if (text == MAP_FAILED) FAIL("cannot get memory for code");
    char *vars = mmap(text + code, data, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON, -1, 0);
    if (vars == MAP_FAILED) FAIL("cannot get memory");
    int64_t apart = vars - text;
    if (apart > INT32_MAX / 2 || apart < INT32_MIN / 2) FAIL("code and data are too far apart");

    pthread_jit_write_protect_np(0);
    for (uint32_t i = 0; i < count; i++) {
        if (skip[i]) continue;
        base[i] += (uint64_t)(is_code[i] ? text : vars);
        if ((sects[i].flags & SECTION_TYPE) != S_ZEROFILL) memcpy((char *)base[i], file + sects[i].offset, sects[i].size);
    }

    // Addresses of all symbols, with a jump and a pointer slot for each.
    uint64_t *addr = calloc(tab->nsyms + 1, sizeof *addr);
    int (*program)(int, char **) = NULL;
    for (uint32_t i = 0; i < tab->nsyms; i++) {
        const struct nlist_64 *n = &syms[i];
        if (n->n_type & N_STAB) continue;
        if (n->n_un.n_strx >= tab->strsize) FAIL("the program is damaged");
        const char *name = names + n->n_un.n_strx;
        if ((n->n_type & N_TYPE) == N_SECT) {
            if (n->n_sect == 0 || n->n_sect > count) FAIL("the program is damaged");
            uint32_t s = n->n_sect - 1;
            if (skip[s]) continue;
            addr[i] = base[s] + (n->n_value - sects[s].addr);
            if (!strcmp(name, "_main")) program = (int (*)(int, char **))addr[i];
        } else if ((n->n_type & N_TYPE) == N_UNDF && name[0] == '_') {
            addr[i] = (uint64_t)dlsym(RTLD_DEFAULT, name + 1);
            if (!addr[i]) FAIL(name);
        } else {
            FAIL("unknown kind of symbol");
        }
        uint32_t *stub = (uint32_t *)(text + stubs + (uint64_t)i * STUB);
        stub[0] = 0x58000050;  // ldr x16, #8
        stub[1] = 0xD61F0200;  // br x16
        memcpy(stub + 2, &addr[i], 8);
        memcpy(vars + slots + (uint64_t)i * 8, &addr[i], 8);
    }
    if (!program) FAIL("the program has no main");

    for (uint32_t s = 0; s < count; s++) {
        if (skip[s]) continue;
        const struct relocation_info *r = (const void *)(file + sects[s].reloff);
        int64_t addend = 0;
        uint64_t minus = 0;
        for (uint32_t k = 0; k < sects[s].nreloc; k++) {
            if (r[k].r_type == ARM64_RELOC_ADDEND) {
                addend = (int64_t)((uint64_t)r[k].r_symbolnum << 40) >> 40;
                continue;
            }
            uint64_t width = 1ull << r[k].r_length;
            if (r[k].r_address < 0 || (uint64_t)r[k].r_address + width > sects[s].size) FAIL("the program is damaged");
            if (!r[k].r_extern || r[k].r_symbolnum >= tab->nsyms) FAIL("unknown kind of relocation");
            char *place = (char *)base[s] + r[k].r_address;
            uint64_t pc = (uint64_t)place, sym = r[k].r_symbolnum, target = addr[sym];
            uint32_t op;
            memcpy(&op, place, 4);
            switch (r[k].r_type) {
                case ARM64_RELOC_SUBTRACTOR: minus = target; continue;
                case ARM64_RELOC_UNSIGNED:
                    if (width == 8) {
                        uint64_t v;
                        memcpy(&v, place, 8);
                        v += target - minus;
                        memcpy(place, &v, 8);
                    } else if (width == 4 && minus) {
                        op += (uint32_t)(target - minus);
                        memcpy(place, &op, 4);
                    } else {
                        FAIL("unknown kind of relocation");
                    }
                    minus = 0;
                    continue;
                case ARM64_RELOC_BRANCH26: {
                    int64_t far = (int64_t)(target + (uint64_t)addend - pc);
                    if (far >= 1 << 27 || far < -(1 << 27)) {
                        if (addend) FAIL("a jump is too far");
                        far = (int64_t)((uint64_t)text + stubs + sym * STUB - pc);
                    }
                    if (far >= 1 << 27 || far < -(1 << 27)) FAIL("the program is too large");
                    op = (op & 0xFC000000) | ((uint32_t)(far >> 2) & 0x03FFFFFF);
                    break;
                }
                case ARM64_RELOC_GOT_LOAD_PAGE21:
                case ARM64_RELOC_PAGE21: {
                    if (r[k].r_type == ARM64_RELOC_GOT_LOAD_PAGE21) target = (uint64_t)vars + slots + sym * 8;
                    int64_t pages = (int64_t)((target + (uint64_t)addend) >> 12) - (int64_t)(pc >> 12);
                    if (pages >= 1 << 20 || pages < -(1 << 20)) FAIL("a variable is too far");
                    op = (op & 0x9F00001F) | ((uint32_t)pages & 3) << 29 | ((uint32_t)(pages >> 2) & 0x7FFFF) << 5;
                    break;
                }
                case ARM64_RELOC_GOT_LOAD_PAGEOFF12:
                case ARM64_RELOC_PAGEOFF12: {
                    if (r[k].r_type == ARM64_RELOC_GOT_LOAD_PAGEOFF12) target = (uint64_t)vars + slots + sym * 8;
                    uint32_t low = (uint32_t)(target + (uint64_t)addend) & 0xFFF, shift = 0;
                    if ((op & 0x3B000000) == 0x39000000) {  // A load or store counts in units of its size.
                        shift = op >> 30;
                        if (shift == 0 && (op & 0x04800000) == 0x04800000) shift = 4;
                    }
                    if (low & ((1u << shift) - 1)) FAIL("a variable is not aligned");
                    op = (op & 0xFFC003FF) | (low >> shift) << 10;
                    break;
                }
                default: FAIL("unknown kind of relocation");
            }
            memcpy(place, &op, 4);
            addend = 0;
        }
    }
    pthread_jit_write_protect_np(1);
    sys_icache_invalidate(text, code);
    munmap((void *)file, size);
    free(base), free(is_code), free(skip), free(addr);
    return program(argc - 1, argv + 1);
}
