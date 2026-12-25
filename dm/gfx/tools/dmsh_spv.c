/* Polar: libdmsh_spv, native C accelerator for hot SPIR-V passes in dm/gfx/tools/vk_android_spv.py.
 * Loaded optionally via ctypes (DMSH_SPV_LIB, or libdmsh_spv.so on Android where the APK bundles it).
 * Python fallback stays intact for environments without the shared library.
 *
 * Output is byte-identical to vk_android_spv.py's promote_locals() / _promote() and releases the GIL
 * under ctypes so even single-interpreter or thermal-limited runs stay fast on ARM64.
 */
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#if !defined(__BYTE_ORDER__) || __BYTE_ORDER__ != __ORDER_LITTLE_ENDIAN__
#error "libdmsh_spv reads SPIR-V words in host byte order: little-endian only (arm64, x86-64)"
#endif

#define SPV_MAGIC 0x07230203u
#define SPV_MAX_BOUND (16u * 1024u * 1024u) /* cap bitmap memory for 8 GB devices */

enum {
    OP_NAME = 5,
    OP_EXT_INST = 12,
    OP_FUNCTION = 54,
    OP_FUNCTION_END = 56,
    OP_VARIABLE = 59,
    OP_LOAD = 61,
    OP_STORE = 62,
    OP_COPY_MEMORY = 63,
    OP_COPY_MEMORY_SIZED = 64,
    OP_DECORATE = 71,
    OP_VECTOR_SHUFFLE = 79,
    OP_COMPOSITE_EXTRACT = 81,
    OP_COMPOSITE_INSERT = 82,
    OP_IMAGE_WRITE = 99,
    OP_EMIT_VERTEX = 218,
    OP_END_PRIMITIVE = 219,
    OP_EMIT_STREAM_VERTEX = 220,
    OP_END_STREAM_PRIMITIVE = 221,
    OP_CONTROL_BARRIER = 224,
    OP_MEMORY_BARRIER = 225,
    OP_ATOMIC_STORE = 228,
    OP_LOOP_MERGE = 246,
    OP_SELECTION_MERGE = 247,
    OP_LABEL = 248,
    OP_BRANCH = 249,
    OP_BRANCH_CONDITIONAL = 250,
    OP_SWITCH = 251,
    OP_KILL = 252,
    OP_RETURN = 253,
    OP_RETURN_VALUE = 254,
    OP_EMIT_MESH_TASKS_EXT = 5294,
    OP_SET_MESH_OUTPUTS_EXT = 5295,
    SC_FUNCTION = 7
};

typedef struct {
    uint32_t off;
    uint32_t len;
} InsSpan;

typedef struct {
    uint32_t start;
    uint32_t end;
} FnSpan;

typedef struct {
    uint32_t blk;
    uint32_t idx;
    uint32_t res;
    int32_t next;
} LoadNode;

typedef struct {
    uint32_t from;
    uint32_t to;
} Edge;

typedef struct {
    uint32_t *data;
    size_t len;
    size_t cap;
} U32Vec;

static int is_no_result_op(uint32_t op)
{
    switch (op) {
        case OP_STORE:
        case OP_CONTROL_BARRIER:
        case OP_MEMORY_BARRIER:
        case OP_RETURN:
        case OP_RETURN_VALUE:
        case OP_LOOP_MERGE:
        case OP_SELECTION_MERGE:
        case OP_BRANCH:
        case OP_BRANCH_CONDITIONAL:
        case OP_SWITCH:
        case OP_KILL:
        case OP_FUNCTION_END:
        case OP_COPY_MEMORY:
        case OP_COPY_MEMORY_SIZED:
        case OP_IMAGE_WRITE:
        case OP_EMIT_VERTEX:
        case OP_END_PRIMITIVE:
        case OP_EMIT_STREAM_VERTEX:
        case OP_END_STREAM_PRIMITIVE:
        case OP_ATOMIC_STORE:
        case OP_EMIT_MESH_TASKS_EXT:
        case OP_SET_MESH_OUTPUTS_EXT:
            return 1;
        default:
            return 0;
    }
}

static void remap_operands(uint32_t *x, uint32_t len, const uint8_t *has_remap, const uint32_t *remap_to, uint32_t bound)
{
    uint32_t op = x[0] & 0xffffu;
    uint32_t i;
    if (op == OP_EXT_INST) {
        for (i = 5; i < len; i++) {
            uint32_t w = x[i];
            if (w < bound && has_remap[w]) x[i] = remap_to[w];
        }
    } else if (op == OP_COMPOSITE_EXTRACT) {
        if (len > 3) {
            uint32_t w = x[3];
            if (w < bound && has_remap[w]) x[3] = remap_to[w];
        }
    } else if (op == OP_COMPOSITE_INSERT || op == OP_VECTOR_SHUFFLE) {
        if (len > 3) {
            uint32_t w = x[3];
            if (w < bound && has_remap[w]) x[3] = remap_to[w];
        }
        if (len > 4) {
            uint32_t w = x[4];
            if (w < bound && has_remap[w]) x[4] = remap_to[w];
        }
    } else if (op == OP_LOOP_MERGE || op == OP_SELECTION_MERGE) {
        /* nothing */
    } else if (op == OP_SWITCH) {
        if (len > 1) {
            uint32_t w = x[1];
            if (w < bound && has_remap[w]) x[1] = remap_to[w];
        }
    } else if (is_no_result_op(op)) {
        for (i = 1; i < len; i++) {
            uint32_t w = x[i];
            if (w < bound && has_remap[w]) x[i] = remap_to[w];
        }
    } else {
        for (i = 3; i < len; i++) {
            uint32_t w = x[i];
            if (w < bound && has_remap[w]) x[i] = remap_to[w];
        }
    }
}

static int u32vec_push(U32Vec *v, uint32_t val)
{
    if (v->len == v->cap) {
        size_t ncap = v->cap ? v->cap * 2 : 64;
        uint32_t *nd = (uint32_t *)realloc(v->data, ncap * sizeof(uint32_t));
        if (!nd) return -1;
        v->data = nd;
        v->cap = ncap;
    }
    v->data[v->len++] = val;
    return 0;
}

typedef struct {
    int ok;
    uint32_t nblks;
    int32_t *blk_to_num; /* indexed by dense blk id [0..nblks-1], -1 if unreachable from roots */
    uint32_t *pre;
    uint32_t *out;
} DomInfo;

static void dom_free(DomInfo *d)
{
    free(d->blk_to_num);
    free(d->pre);
    free(d->out);
    memset(d, 0, sizeof(*d));
}

static int dom_dominates(const DomInfo *d, uint32_t a_blk, uint32_t b_blk)
{
    if (d->nblks <= 1) return 1;
    int32_t nb = d->blk_to_num[b_blk];
    if (nb < 0) return 1; /* no root reaches b: every block dominates it */
    int32_t na = d->blk_to_num[a_blk];
    if (na < 0) return 0;
    return d->pre[na] <= d->pre[nb] && d->out[nb] <= d->out[na];
}

/* Exact Cooper-Harvey-Kennedy dominator tree matching vk_android_spv.py _dominance(). */
static int build_dominance(DomInfo *d, uint32_t nblks, const Edge *edges, size_t nedges)
{
    memset(d, 0, sizeof(*d));
    d->nblks = nblks;
    if (nblks <= 1) {
        d->ok = 1;
        return 0;
    }

    uint32_t *pred_cnt = (uint32_t *)calloc(nblks, sizeof(uint32_t));
    uint32_t *succ_cnt = (uint32_t *)calloc(nblks, sizeof(uint32_t));
    uint32_t *pred_off = (uint32_t *)calloc(nblks + 1, sizeof(uint32_t));
    uint32_t *succ_off = (uint32_t *)calloc(nblks + 1, sizeof(uint32_t));
    uint32_t *preds = nedges ? (uint32_t *)malloc(nedges * sizeof(uint32_t)) : NULL;
    uint32_t *succs = nedges ? (uint32_t *)malloc(nedges * sizeof(uint32_t)) : NULL;
    uint32_t *cur = (uint32_t *)calloc(nblks, sizeof(uint32_t));
    uint8_t *seen = (uint8_t *)calloc(nblks, 1);
    uint32_t *stack_node = (uint32_t *)malloc((size_t)(nblks + 2) * 2 * sizeof(uint32_t));
    uint8_t *stack_done = (uint8_t *)malloc((size_t)(nblks + 2) * 2);
    uint32_t *post = (uint32_t *)malloc((size_t)nblks * sizeof(uint32_t));
    int32_t *blk_to_num = (int32_t *)malloc((size_t)nblks * sizeof(int32_t));
    uint32_t top = nblks;
    int32_t *num_idom = (int32_t *)malloc((size_t)(nblks + 1) * sizeof(int32_t));
    uint32_t *kid_cnt = (uint32_t *)calloc(nblks + 1, sizeof(uint32_t));
    uint32_t *kid_off = (uint32_t *)calloc(nblks + 2, sizeof(uint32_t));
    uint32_t *kids = (uint32_t *)malloc((size_t)(nblks + 1) * sizeof(uint32_t));
    uint32_t *pre = (uint32_t *)calloc(nblks + 1, sizeof(uint32_t));
    uint32_t *out = (uint32_t *)calloc(nblks + 1, sizeof(uint32_t));
    uint32_t *roots = (uint32_t *)malloc((size_t)nblks * sizeof(uint32_t));
    uint32_t *order = (uint32_t *)malloc((size_t)nblks * sizeof(uint32_t));
    int rc = -1;

    if (!pred_cnt || !succ_cnt || !pred_off || !succ_off || (nedges && (!preds || !succs)) ||
        !cur || !seen || !stack_node || !stack_done || !post || !blk_to_num ||
        !num_idom || !kid_cnt || !kid_off || !kids || !pre || !out || !roots || !order) {
        goto cleanup;
    }

    for (size_t i = 0; i < nedges; i++) {
        succ_cnt[edges[i].from]++;
        pred_cnt[edges[i].to]++;
    }
    for (uint32_t b = 0; b < nblks; b++) {
        pred_off[b + 1] = pred_off[b] + pred_cnt[b];
        succ_off[b + 1] = succ_off[b] + succ_cnt[b];
    }
    memcpy(cur, pred_off, nblks * sizeof(uint32_t));
    for (size_t i = 0; i < nedges; i++) preds[cur[edges[i].to]++] = edges[i].from;
    memcpy(cur, succ_off, nblks * sizeof(uint32_t));
    for (size_t i = 0; i < nedges; i++) succs[cur[edges[i].from]++] = edges[i].to;

    /* roots = [0] + [b for b in 1..nblks-1 if pred_cnt[b] == 0] */
    uint32_t nroots = 0;
    roots[nroots++] = 0;
    for (uint32_t b = 1; b < nblks; b++) {
        if (pred_cnt[b] == 0) roots[nroots++] = b;
    }

    /* Post-order DFS from roots (matching Python stack order) */
    uint32_t sp = 0, post_len = 0;
    for (uint32_t ri = 0; ri < nroots; ri++) {
        uint32_t r = roots[ri];
        if (seen[r]) continue;
        seen[r] = 1;
        stack_node[sp] = r;
        stack_done[sp] = 0;
        sp++;
        while (sp > 0) {
            sp--;
            uint32_t b = stack_node[sp];
            uint8_t done = stack_done[sp];
            if (done) {
                post[post_len++] = b;
                continue;
            }
            stack_node[sp] = b;
            stack_done[sp] = 1;
            sp++;
            for (uint32_t j = succ_off[b]; j < succ_off[b + 1]; j++) {
                uint32_t s = succs[j];
                if (!seen[s]) {
                    seen[s] = 1;
                    stack_node[sp] = s;
                    stack_done[sp] = 0;
                    sp++;
                }
            }
        }
    }

    for (uint32_t b = 0; b < nblks; b++) blk_to_num[b] = -1;
    uint32_t n_order = 0;
    for (uint32_t i = 0; i < post_len; i++) {
        uint32_t b = post[post_len - 1 - i];
        blk_to_num[b] = (int32_t)i;
        if (b != 0 && pred_cnt[b] > 0) order[n_order++] = b;
    }

    for (uint32_t i = 0; i <= nblks; i++) num_idom[i] = -1;
    num_idom[top] = (int32_t)top;
    for (uint32_t ri = 0; ri < nroots; ri++) {
        int32_t rn = blk_to_num[roots[ri]];
        if (rn >= 0) num_idom[rn] = (int32_t)top;
    }

    int chg = 1;
    while (chg) {
        chg = 0;
        for (uint32_t oi = 0; oi < n_order; oi++) {
            uint32_t b = order[oi];
            uint32_t nb = (uint32_t)blk_to_num[b];
            int32_t nw = -1;
            for (uint32_t j = pred_off[b]; j < pred_off[b + 1]; j++) {
                int32_t np = blk_to_num[preds[j]];
                if (np < 0 || num_idom[np] < 0) continue;
                if (nw < 0) {
                    nw = np;
                } else {
                    uint32_t a = (uint32_t)nw, c = (uint32_t)np;
                    while (a != c) {
                        while (a < c) a = (uint32_t)num_idom[a];
                        while (c < a) c = (uint32_t)num_idom[c];
                    }
                    nw = (int32_t)a;
                }
            }
            if (nw >= 0 && num_idom[nb] != nw) {
                num_idom[nb] = nw;
                chg = 1;
            }
        }
    }

    /* Build children of dominator tree */
    for (uint32_t i = 0; i < nblks; i++) {
        if (num_idom[i] >= 0) kid_cnt[(uint32_t)num_idom[i]]++;
    }
    for (uint32_t i = 0; i <= nblks; i++) kid_off[i + 1] = kid_off[i] + kid_cnt[i];
    memcpy(cur, kid_off, nblks * sizeof(uint32_t));
    uint32_t cur_top = kid_off[top];
    for (uint32_t i = 0; i < nblks; i++) {
        if (num_idom[i] >= 0) {
            uint32_t p = (uint32_t)num_idom[i];
            if (p == top) kids[cur_top++] = i;
            else kids[cur[p]++] = i;
        }
    }

    /* Iterative DFS entry/exit times */
    sp = 0;
    uint32_t t = 0;
    stack_node[sp] = top;
    stack_done[sp] = 0;
    sp++;
    while (sp > 0) {
        sp--;
        uint32_t n = stack_node[sp];
        uint8_t done = stack_done[sp];
        if (done) {
            out[n] = t++;
            continue;
        }
        pre[n] = t++;
        stack_node[sp] = n;
        stack_done[sp] = 1;
        sp++;
        for (uint32_t j = kid_off[n]; j < kid_off[n + 1]; j++) {
            stack_node[sp] = kids[j];
            stack_done[sp] = 0;
            sp++;
        }
    }

    d->blk_to_num = blk_to_num; blk_to_num = NULL;
    d->pre = pre; pre = NULL;
    d->out = out; out = NULL;
    d->ok = 1;
    rc = 0;

cleanup:
    free(pred_cnt); free(succ_cnt); free(pred_off); free(succ_off);
    free(preds); free(succs); free(cur); free(seen);
    free(stack_node); free(stack_done); free(post); free(blk_to_num);
    free(num_idom); free(kid_cnt); free(kid_off); free(kids);
    free(pre); free(out); free(roots); free(order);
    return rc;
}

/* Returns:
 *   0  = unchanged (caller keeps its module untouched)
 *   1  = rewritten (out_words[0..*out_nwords-1] holds promoted SPIR-V;
 *        if out_removed != NULL, out_removed[0..*out_removed_n-1] holds promoted variable IDs)
 *  -1  = malformed / too large / OOM (caller falls back to Python)
 */
__attribute__((visibility("default")))
int spv_promote_locals(const uint32_t *in_words, size_t in_nwords,
                       uint32_t *out_words, size_t out_cap, size_t *out_nwords,
                       uint32_t *out_removed, size_t removed_cap, size_t *out_removed_n)
{
    if (!in_words || !out_words || !out_nwords || in_nwords < 5 || in_words[0] != SPV_MAGIC) return -1;
    if (out_cap < in_nwords) return -1;
    uint32_t bound = in_words[3];
    if (bound == 0 || bound > SPV_MAX_BOUND) return -1;

    uint32_t *work = (uint32_t *)malloc(in_nwords * sizeof(uint32_t));
    if (!work) return -1;
    memcpy(work, in_words, in_nwords * sizeof(uint32_t));

    InsSpan *ins = NULL;
    FnSpan *fns = NULL;
    uint8_t *is_deco = NULL;
    uint8_t *is_fvar = NULL;
    uint8_t *is_bad = NULL;
    uint8_t *is_good = NULL;
    uint8_t *all_good = NULL;
    uint8_t *has_store = NULL;
    uint32_t *store_blk = NULL;
    uint32_t *store_idx = NULL;
    uint32_t *store_val = NULL;
    int32_t *load_head = NULL;
    LoadNode *loads = NULL;
    uint8_t *has_remap = NULL;
    uint32_t *remap_to = NULL;
    int32_t *label_to_blk = NULL;
    Edge *raw_edges = NULL;
    InsSpan *body = NULL;
    InsSpan *next_body = NULL;
    U32Vec fvar_list = {0}, bad_list = {0}, good_list = {0}, remap_keys = {0}, all_good_list = {0};
    int rc = -1;

    size_t ins_cap = in_nwords / 2 + 8, n_ins = 0;
    ins = (InsSpan *)malloc(ins_cap * sizeof(InsSpan));
    if (!ins) goto cleanup;

    size_t pos = 5;
    size_t first_fn = (size_t)-1;
    while (pos < in_nwords) {
        uint32_t len = work[pos] >> 16;
        if (len == 0 || pos + len > in_nwords) goto cleanup;
        if (n_ins == ins_cap) {
            ins_cap *= 2;
            InsSpan *ni = (InsSpan *)realloc(ins, ins_cap * sizeof(InsSpan));
            if (!ni) goto cleanup;
            ins = ni;
        }
        ins[n_ins].off = (uint32_t)pos;
        ins[n_ins].len = len;
        if (first_fn == (size_t)-1 && (work[pos] & 0xffffu) == OP_FUNCTION) first_fn = n_ins;
        n_ins++;
        pos += len;
    }

    if (first_fn == (size_t)-1) {
        rc = 0;
        goto cleanup;
    }

    is_deco = (uint8_t *)calloc(bound, 1);
    if (!is_deco) goto cleanup;
    for (size_t k = 0; k < first_fn; k++) {
        uint32_t *x = work + ins[k].off;
        if ((x[0] & 0xffffu) == OP_DECORATE && ins[k].len >= 2 && x[1] < bound) is_deco[x[1]] = 1;
    }

    size_t fn_cap = 16, n_fns = 0;
    fns = (FnSpan *)malloc(fn_cap * sizeof(FnSpan));
    if (!fns) goto cleanup;
    int any_fvar = 0;
    for (size_t i = first_fn; i < n_ins; i++) {
        if ((work[ins[i].off] & 0xffffu) == OP_FUNCTION) {
            uint32_t a = (uint32_t)i;
            i++;
            while (i < n_ins) {
                uint32_t *x = work + ins[i].off;
                uint32_t op = x[0] & 0xffffu;
                if (op == OP_VARIABLE && ins[i].len == 4 && x[3] == SC_FUNCTION && x[2] < bound && !is_deco[x[2]]) {
                    any_fvar = 1;
                }
                if (op == OP_FUNCTION_END) break;
                i++;
            }
            if (i >= n_ins) goto cleanup;
            if (n_fns == fn_cap) {
                fn_cap *= 2;
                FnSpan *nf = (FnSpan *)realloc(fns, fn_cap * sizeof(FnSpan));
                if (!nf) goto cleanup;
                fns = nf;
            }
            fns[n_fns].start = a;
            fns[n_fns].end = (uint32_t)i;
            n_fns++;
        }
    }

    if (!n_fns || !any_fvar) {
        rc = 0;
        goto cleanup;
    }

    /* Per-ID scratch arrays (allocated once, reset in O(active) per pass) */
    is_fvar = (uint8_t *)calloc(bound, 1);
    is_bad = (uint8_t *)calloc(bound, 1);
    is_good = (uint8_t *)calloc(bound, 1);
    all_good = (uint8_t *)calloc(bound, 1);
    has_store = (uint8_t *)calloc(bound, 1);
    store_blk = (uint32_t *)malloc(bound * sizeof(uint32_t));
    store_idx = (uint32_t *)malloc(bound * sizeof(uint32_t));
    store_val = (uint32_t *)malloc(bound * sizeof(uint32_t));
    load_head = (int32_t *)malloc(bound * sizeof(int32_t));
    has_remap = (uint8_t *)calloc(bound, 1);
    remap_to = (uint32_t *)malloc(bound * sizeof(uint32_t));
    label_to_blk = (int32_t *)malloc(bound * sizeof(int32_t));
    if (!is_fvar || !is_bad || !is_good || !all_good || !has_store || !store_blk || !store_idx ||
        !store_val || !load_head || !has_remap || !remap_to || !label_to_blk) goto cleanup;
    memset(load_head, 0xff, bound * sizeof(int32_t));
    memset(label_to_blk, 0xff, bound * sizeof(int32_t));

    size_t loads_cap = 256, n_loads = 0;
    loads = (LoadNode *)malloc(loads_cap * sizeof(LoadNode));
    if (!loads) goto cleanup;

    size_t max_fn_len = 0;
    for (size_t fi = 0; fi < n_fns; fi++) {
        size_t fl = (size_t)(fns[fi].end - fns[fi].start + 1);
        if (fl > max_fn_len) max_fn_len = fl;
    }
    body = (InsSpan *)malloc(max_fn_len * sizeof(InsSpan));
    next_body = (InsSpan *)malloc(max_fn_len * sizeof(InsSpan));
    if (!body || !next_body) goto cleanup;

    uint32_t *fn_body_len = (uint32_t *)calloc(n_fns, sizeof(uint32_t));
    InsSpan **fn_body_saved = (InsSpan **)calloc(n_fns, sizeof(InsSpan *));
    if (!fn_body_len || !fn_body_saved) {
        free(fn_body_len); free(fn_body_saved);
        goto cleanup;
    }

    int any_changed = 0;
    for (size_t fi = 0; fi < n_fns; fi++) {
        uint32_t a = fns[fi].start, e = fns[fi].end;
        uint32_t blen = e - a + 1;
        memcpy(body, ins + a, blen * sizeof(InsSpan));

        fvar_list.len = 0;
        for (uint32_t i = 0; i < blen; i++) {
            uint32_t *x = work + body[i].off;
            if ((x[0] & 0xffffu) == OP_VARIABLE && body[i].len == 4 && x[3] == SC_FUNCTION && x[2] < bound && !is_deco[x[2]]) {
                if (!is_fvar[x[2]]) {
                    is_fvar[x[2]] = 1;
                    if (u32vec_push(&fvar_list, x[2]) < 0) goto fn_fail;
                }
            }
        }
        if (fvar_list.len == 0) continue;

        DomInfo dom;
        memset(&dom, 0, sizeof(dom));
        U32Vec blk_labels = {0};
        size_t edge_cap = 0, n_edges = 0;
        int changed_fn = 0;

        while (fvar_list.len > 0) {
            int need_cfg = !dom.ok;
            uint32_t cur_blk = 0;
            int has_blk = 0;
            bad_list.len = 0;
            good_list.len = 0;
            remap_keys.len = 0;
            n_loads = 0;

            if (need_cfg) {
                blk_labels.len = 0;
                n_edges = 0;
            }

            for (uint32_t idx = 0; idx < blen; idx++) {
                uint32_t *x = work + body[idx].off;
                uint32_t ilen = body[idx].len;
                uint32_t op = x[0] & 0xffffu;
                if (op == OP_LABEL && ilen >= 2) {
                    if (need_cfg) {
                        uint32_t lbl = x[1];
                        if (lbl >= bound) goto fn_inner_fail;
                        cur_blk = (uint32_t)blk_labels.len;
                        label_to_blk[lbl] = (int32_t)cur_blk;
                        if (u32vec_push(&blk_labels, lbl) < 0) goto fn_inner_fail;
                    } else {
                        int32_t b = label_to_blk[x[1]];
                        cur_blk = b >= 0 ? (uint32_t)b : 0;
                    }
                    has_blk = 1;
                    continue;
                }
                if (op == OP_BRANCH) {
                    if (need_cfg && has_blk && ilen >= 2) {
                        if (n_edges == edge_cap) {
                            edge_cap = edge_cap ? edge_cap * 2 : 64;
                            Edge *ne = (Edge *)realloc(raw_edges, edge_cap * sizeof(Edge));
                            if (!ne) goto fn_inner_fail;
                            raw_edges = ne;
                        }
                        raw_edges[n_edges].from = cur_blk;
                        raw_edges[n_edges].to = x[1];
                        n_edges++;
                    }
                    continue;
                }
                if (op == OP_BRANCH_CONDITIONAL) {
                    if (need_cfg && has_blk && ilen >= 4) {
                        if (n_edges + 2 > edge_cap) {
                            edge_cap = edge_cap ? edge_cap * 2 + 2 : 64;
                            Edge *ne = (Edge *)realloc(raw_edges, edge_cap * sizeof(Edge));
                            if (!ne) goto fn_inner_fail;
                            raw_edges = ne;
                        }
                        raw_edges[n_edges].from = cur_blk;
                        raw_edges[n_edges].to = x[2];
                        n_edges++;
                        raw_edges[n_edges].from = cur_blk;
                        raw_edges[n_edges].to = x[3];
                        n_edges++;
                    }
                    continue;
                }
                if (op == OP_SWITCH) {
                    if (need_cfg && has_blk && ilen >= 3) {
                        size_t need = 1 + (ilen > 4 ? (ilen - 4 + 1) / 2 : 0);
                        if (n_edges + need > edge_cap) {
                            edge_cap = (edge_cap + need) * 2;
                            Edge *ne = (Edge *)realloc(raw_edges, edge_cap * sizeof(Edge));
                            if (!ne) goto fn_inner_fail;
                            raw_edges = ne;
                        }
                        raw_edges[n_edges].from = cur_blk;
                        raw_edges[n_edges].to = x[2];
                        n_edges++;
                        for (uint32_t j = 4; j < ilen; j += 2) {
                            raw_edges[n_edges].from = cur_blk;
                            raw_edges[n_edges].to = x[j];
                            n_edges++;
                        }
                    }
                    continue;
                }
                if (op == OP_RETURN || op == OP_FUNCTION_END) continue;
                if (op == OP_VARIABLE && ilen >= 3 && x[2] < bound && is_fvar[x[2]]) continue;
                if (op == OP_STORE && ilen == 3 && x[1] < bound && is_fvar[x[1]] && !(x[2] < bound && is_fvar[x[2]])) {
                    uint32_t v = x[1];
                    if (has_store[v]) {
                        if (!is_bad[v]) { is_bad[v] = 1; if (u32vec_push(&bad_list, v) < 0) goto fn_inner_fail; }
                    } else {
                        has_store[v] = 1;
                        store_blk[v] = cur_blk;
                        store_idx[v] = idx;
                        store_val[v] = x[2];
                    }
                    continue;
                }
                if (op == OP_LOAD && ilen == 4 && x[3] < bound && is_fvar[x[3]]) {
                    uint32_t v = x[3];
                    if (n_loads == loads_cap) {
                        loads_cap *= 2;
                        LoadNode *nl = (LoadNode *)realloc(loads, loads_cap * sizeof(LoadNode));
                        if (!nl) goto fn_inner_fail;
                        loads = nl;
                    }
                    loads[n_loads].blk = cur_blk;
                    loads[n_loads].idx = idx;
                    loads[n_loads].res = x[2];
                    loads[n_loads].next = load_head[v];
                    load_head[v] = (int32_t)n_loads;
                    n_loads++;
                    continue;
                }
                for (uint32_t j = 1; j < ilen; j++) {
                    uint32_t w = x[j];
                    if (w < bound && is_fvar[w] && !is_bad[w]) {
                        is_bad[w] = 1;
                        if (u32vec_push(&bad_list, w) < 0) goto fn_inner_fail;
                    }
                }
            }

            if (need_cfg) {
                if (blk_labels.len == 0) break;
                size_t valid_edges = 0;
                for (size_t ei = 0; ei < n_edges; ei++) {
                    uint32_t tlbl = raw_edges[ei].to;
                    if (tlbl < bound && label_to_blk[tlbl] >= 0) {
                        raw_edges[valid_edges].from = raw_edges[ei].from;
                        raw_edges[valid_edges].to = (uint32_t)label_to_blk[tlbl];
                        valid_edges++;
                    }
                }
                if (build_dominance(&dom, (uint32_t)blk_labels.len, raw_edges, valid_edges) < 0) goto fn_inner_fail;
            }

            /* Decide good vars */
            for (size_t vi = 0; vi < fvar_list.len; vi++) {
                uint32_t v = fvar_list.data[vi];
                if (is_bad[v]) continue;
                int32_t lh = load_head[v];
                if (!has_store[v]) {
                    if (lh < 0) {
                        is_good[v] = 1;
                        if (u32vec_push(&good_list, v) < 0) goto fn_inner_fail;
                    }
                    continue;
                }
                uint32_t sblk = store_blk[v], sidx = store_idx[v], val = store_val[v];
                int ok = 1;
                for (int32_t li = lh; li >= 0; li = loads[li].next) {
                    uint32_t lblk = loads[li].blk, lidx = loads[li].idx;
                    if (!((lblk == sblk && lidx > sidx) || (lblk != sblk && dom_dominates(&dom, sblk, lblk)))) {
                        ok = 0;
                        break;
                    }
                }
                if (ok) {
                    is_good[v] = 1;
                    if (u32vec_push(&good_list, v) < 0) goto fn_inner_fail;
                    for (int32_t li = lh; li >= 0; li = loads[li].next) {
                        uint32_t lres = loads[li].res;
                        if (lres >= bound) goto fn_inner_fail;
                        if (!has_remap[lres]) {
                            has_remap[lres] = 1;
                            if (u32vec_push(&remap_keys, lres) < 0) goto fn_inner_fail;
                        }
                        remap_to[lres] = val;
                    }
                }
            }

            /* Reset per-pass store/load arrays in O(fvar_list.len) */
            for (size_t vi = 0; vi < fvar_list.len; vi++) {
                uint32_t v = fvar_list.data[vi];
                has_store[v] = 0;
                load_head[v] = -1;
            }

            if (good_list.len == 0) break;

            /* Resolve chained remaps (guard against degenerate cycles) */
            if (remap_keys.len > 0) {
                for (size_t ki = 0; ki < remap_keys.len; ki++) {
                    uint32_t k = remap_keys.data[ki];
                    uint32_t v = remap_to[k];
                    uint32_t steps = 0;
                    while (v < bound && has_remap[v]) {
                        v = remap_to[v];
                        if (++steps > bound) goto fn_inner_fail;
                    }
                    remap_to[k] = v;
                }
            }

            /* Filter & remap body */
            uint32_t nblen = 0;
            int do_remap = remap_keys.len > 0;
            for (uint32_t idx = 0; idx < blen; idx++) {
                uint32_t *x = work + body[idx].off;
                uint32_t ilen = body[idx].len;
                uint32_t op = x[0] & 0xffffu;
                if (op == OP_VARIABLE && ilen >= 3 && x[2] < bound && is_good[x[2]]) continue;
                if (op == OP_STORE && ilen == 3 && x[1] < bound && is_good[x[1]]) continue;
                if (op == OP_LOAD && ilen == 4 && x[3] < bound && is_good[x[3]]) continue;
                if (do_remap) remap_operands(x, ilen, has_remap, remap_to, bound);
                next_body[nblen++] = body[idx];
            }
            InsSpan *tmp = body; body = next_body; next_body = tmp;
            blen = nblen;
            changed_fn = 1;

            /* Update all_good and clear per-pass flags */
            for (size_t gi = 0; gi < good_list.len; gi++) {
                uint32_t v = good_list.data[gi];
                is_good[v] = 0;
                is_fvar[v] = 0;
                if (!all_good[v]) {
                    all_good[v] = 1;
                    if (u32vec_push(&all_good_list, v) < 0) goto fn_inner_fail;
                }
            }
            for (size_t bi = 0; bi < bad_list.len; bi++) {
                uint32_t v = bad_list.data[bi];
                is_bad[v] = 0;
                is_fvar[v] = 0;
            }
            for (size_t ki = 0; ki < remap_keys.len; ki++) {
                has_remap[remap_keys.data[ki]] = 0;
            }
            /* Compact fvar_list to remaining active fvars */
            size_t nf = 0;
            for (size_t vi = 0; vi < fvar_list.len; vi++) {
                uint32_t v = fvar_list.data[vi];
                if (is_fvar[v]) fvar_list.data[nf++] = v;
            }
            fvar_list.len = nf;
        }

        /* Clean up remaining per-function flags */
        for (size_t vi = 0; vi < fvar_list.len; vi++) {
            uint32_t v = fvar_list.data[vi];
            is_fvar[v] = 0;
            is_bad[v] = 0;
            is_good[v] = 0;
            has_store[v] = 0;
            load_head[v] = -1;
        }
        for (size_t gi = 0; gi < good_list.len; gi++) is_good[good_list.data[gi]] = 0;
        for (size_t bi = 0; bi < bad_list.len; bi++) is_bad[bad_list.data[bi]] = 0;
        for (size_t ki = 0; ki < remap_keys.len; ki++) has_remap[remap_keys.data[ki]] = 0;
        for (size_t li = 0; li < blk_labels.len; li++) label_to_blk[blk_labels.data[li]] = -1;
        free(blk_labels.data);
        dom_free(&dom);

        if (changed_fn) {
            InsSpan *saved = (InsSpan *)malloc((size_t)blen * sizeof(InsSpan));
            if (!saved) goto fn_fail;
            memcpy(saved, body, (size_t)blen * sizeof(InsSpan));
            fn_body_saved[fi] = saved;
            fn_body_len[fi] = blen;
            any_changed = 1;
        }
        continue;

fn_inner_fail:
        for (size_t vi = 0; vi < fvar_list.len; vi++) {
            uint32_t v = fvar_list.data[vi];
            is_fvar[v] = 0; is_bad[v] = 0; is_good[v] = 0; has_store[v] = 0; load_head[v] = -1;
        }
        for (size_t li = 0; li < blk_labels.len; li++) label_to_blk[blk_labels.data[li]] = -1;
        free(blk_labels.data);
        dom_free(&dom);
fn_fail:
        for (size_t j = 0; j < n_fns; j++) free(fn_body_saved[j]);
        free(fn_body_saved); free(fn_body_len);
        goto cleanup;
    }

    if (!any_changed) {
        for (size_t j = 0; j < n_fns; j++) free(fn_body_saved[j]);
        free(fn_body_saved); free(fn_body_len);
        rc = 0;
        goto cleanup;
    }

    /* Rebuild flat SPIR-V buffer */
    size_t ow = 5;
    memcpy(out_words, work, 5 * sizeof(uint32_t));
    for (size_t k = 0; k < first_fn; k++) {
        uint32_t *x = work + ins[k].off;
        uint32_t op = x[0] & 0xffffu;
        if ((op == OP_NAME || op == OP_DECORATE) && ins[k].len >= 2 && x[1] < bound && all_good[x[1]]) continue;
        memcpy(out_words + ow, x, ins[k].len * sizeof(uint32_t));
        ow += ins[k].len;
    }
    size_t ip = first_fn;
    for (size_t fi = 0; fi < n_fns; fi++) {
        uint32_t a = fns[fi].start, e = fns[fi].end;
        while (ip < a) {
            uint32_t *x = work + ins[ip].off;
            memcpy(out_words + ow, x, ins[ip].len * sizeof(uint32_t));
            ow += ins[ip].len;
            ip++;
        }
        if (fn_body_saved[fi]) {
            InsSpan *sb = fn_body_saved[fi];
            uint32_t sbl = fn_body_len[fi];
            for (uint32_t j = 0; j < sbl; j++) {
                memcpy(out_words + ow, work + sb[j].off, sb[j].len * sizeof(uint32_t));
                ow += sb[j].len;
            }
        } else {
            for (uint32_t j = a; j <= e; j++) {
                memcpy(out_words + ow, work + ins[j].off, ins[j].len * sizeof(uint32_t));
                ow += ins[j].len;
            }
        }
        ip = (size_t)e + 1;
    }
    while (ip < n_ins) {
        uint32_t *x = work + ins[ip].off;
        memcpy(out_words + ow, x, ins[ip].len * sizeof(uint32_t));
        ow += ins[ip].len;
        ip++;
    }

    *out_nwords = ow;
    if (out_removed && out_removed_n) {
        if (all_good_list.len <= removed_cap) {
            if (all_good_list.len > 0) memcpy(out_removed, all_good_list.data, all_good_list.len * sizeof(uint32_t));
            *out_removed_n = all_good_list.len;
        } else {
            *out_removed_n = (size_t)-1; /* caller should fall back to full m.index() */
        }
    }
    for (size_t j = 0; j < n_fns; j++) free(fn_body_saved[j]);
    free(fn_body_saved); free(fn_body_len);
    rc = 1;

cleanup:
    free(work); free(ins); free(fns); free(is_deco);
    free(is_fvar); free(is_bad); free(is_good); free(all_good);
    free(has_store); free(store_blk); free(store_idx); free(store_val);
    free(load_head); free(loads); free(has_remap); free(remap_to);
    free(label_to_blk); free(raw_edges); free(body); free(next_body);
    free(fvar_list.data); free(bad_list.data); free(good_list.data);
    free(remap_keys.data); free(all_good_list.data);
    return rc;
}
