# the Android loader advertises and consumes Android WSI, never Switch VI.
import hashlib
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[3] / 'scripts'))
import pack_android   # noqa: E402


class GuestVulkan(unittest.TestCase):
    @unittest.skipUnless(shutil.which('cc'), 'C compiler required')
    def test_extension_translation(self):
        root = Path(__file__).resolve().parents[3]
        code = r'''
#include <assert.h>
#include <stdarg.h>
#include "vka_guest_crop.h"
#include "vka_guest_ext.h"
#include "vka_guest_wsi.h"
static int submit_crop(struct ANativeWindow *win, int op, ...) {
    assert(win && op == 3);
    va_list ap; va_start(ap, op);
    const guest_crop_rect *r = va_arg(ap, const guest_crop_rect *);
    va_end(ap);
    if (!r) return 0;
    assert(r->left == 384 && r->top == 216 && r->right == 1536 && r->bottom == 864);
    return 1;
}
int main(void) {
    guest_window_prefix window = {.magic = 0x5f776e64, .version = sizeof window, .perform = submit_crop};
    struct ANativeWindow *win = (struct ANativeWindow *)&window;
    guest_crop_rect r = guest_buffer_crop((int[]){384,216,1152,648}, 1920, 1080);
    assert(guest_set_buffer_crop(win, &r) == 1);
    r = guest_buffer_crop((int[]){0,0,1920,1080}, 1920, 1080);
    assert(guest_set_buffer_crop(win, &r) == 0);  // reset after cropping
    r = guest_buffer_crop((int[]){480,270,960,540}, 1280, 720);
    assert(guest_set_buffer_crop(win, &r) == 0);  // outside this swapchain
    // Anamorphic vi::SetLayerCrop DRS inside a 1920x1080 guest swapchain on a 2400x1080 Android window:
    // the source rect stays cropped, while the destination rect keeps the guest swapchain's display aspect (16:9).
    guest_crop_rect drs_1088 = guest_buffer_crop((int[]){0,0,1088,720}, 1920, 1080);
    assert(drs_1088.left == 0 && drs_1088.top == 0 && drs_1088.right == 1088 && drs_1088.bottom == 720);
    guest_crop_rect drs_928 = guest_buffer_crop((int[]){0,0,928,688}, 1920, 1080);
    assert(drs_928.left == 0 && drs_928.top == 0 && drs_928.right == 928 && drs_928.bottom == 688);
    guest_crop_rect hh_1280 = guest_buffer_crop((int[]){0,0,1280,720}, 1920, 1080);
    assert(hh_1280.left == 0 && hh_1280.top == 0 && hh_1280.right == 1280 && hh_1280.bottom == 720);
    guest_fit_rect fit169 = guest_present_fit(1920, 1080, 2400, 1080);
    assert(fit169.x == 240 && fit169.y == 0 && fit169.w == 1920 && fit169.h == 1080);  // 1088x720 / 928x688 / 1280x720 / full 1920x1080 all stay 16:9
    guest_fit_rect fit720 = guest_present_fit(1280, 720, 2400, 1080);
    assert(fit720.x == 240 && fit720.y == 0 && fit720.w == 1920 && fit720.h == 1080);
    guest_fit_rect fit_wide = guest_present_fit(2400, 1080, 2400, 1080);
    assert(fit_wide.x == 0 && fit_wide.y == 0 && fit_wide.w == 2400 && fit_wide.h == 1080);  // widened 20:9 guest swapchain fills 20:9 window
    guest_fit_rect fit_21_9 = guest_present_fit(2520, 1080, 2400, 1080);
    assert(fit_21_9.x == 0 && fit_21_9.y == 26 && fit_21_9.w == 2400 && fit_21_9.h == 1028);  // 21:9 guest swapchain letterboxed in 20:9 window
    guest_fit_rect fit_4_3 = guest_present_fit(1920, 1080, 1200, 900);
    assert(fit_4_3.x == 0 && fit_4_3.y == 112 && fit_4_3.w == 1200 && fit_4_3.h == 675);
    guest_fit_rect fit_zero = guest_present_fit(1920, 1080, 0, 0);
    assert(fit_zero.x == 0 && fit_zero.y == 0 && fit_zero.w == 1920 && fit_zero.h == 1080);
    window.version = 8;
    assert(guest_set_buffer_crop(win, &r) < 0);  // no call through a truncated producer
    assert(guest_title_selected("010090C022978001", "010090C022978001"));
    assert(!guest_title_selected("010090C022978001", "010090C022978003"));
    assert(guest_title_selected("010090C022978003", "010090C022978003"));
    assert(!guest_title_selected("010090C022978003", "010090C022978000"));
    assert(!guest_title_selected("1", "010090C022978003"));
    assert(!guest_title_selected(NULL, "010090C022978003"));
    guest_window_state w = {0};
    guest_window_invalidate(&w); w.available = 1;
    uint64_t old_surface = w.epoch, old_swap = w.epoch;
    assert(guest_window_enter(&w, old_swap));  // one present is in the driver
    guest_window_invalidate(&w);
    assert(w.users == 1 && !guest_window_enter(&w, old_swap));  // teardown drains, no new present or acquire
    --w.users;
    assert(!guest_window_enter(&w, old_surface));
    guest_window_invalidate(&w); w.available = 1;  // Android supplies another window
    assert(!guest_window_enter(&w, old_surface) && !guest_window_enter(&w, old_swap));
    assert(guest_window_enter(&w, w.epoch));  // a newly bound guest surface/swapchain works
    VkExtensionProperties props[] = {{"VK_KHR_surface", 25}, {"VK_KHR_android_surface", 6}};
    guest_extension_names(props, 2);
    assert(!strcmp(props[0].extensionName, "VK_KHR_surface") && props[0].specVersion == 25);
    assert(!strcmp(props[1].extensionName, "VK_NN_vi_surface") && props[1].specVersion == 1);
    assert(!strcmp(android_extension_name(props[1].extensionName), "VK_KHR_android_surface"));
    assert(android_extension_name(props[0].extensionName) == props[0].extensionName);
    return 0;
}
'''
        with tempfile.TemporaryDirectory() as tmp:
            src, exe = Path(tmp) / 'wsi.c', Path(tmp) / 'wsi'
            src.write_text(code)
            subprocess.run(['cc', '-std=c11', '-Wall', '-Werror', '-I', str(root / 'dm/gfx/vk_android'),
                            '-I', str(root / 'dm/third_party/vulkan-headers/include'), str(src), '-o', str(exe)], check=True)
            subprocess.run([str(exe)], check=True)

    def test_packer_bank(self):
        # pack_android.verified_guest_bank: a profile without guest_spirv keeps the NVN path; a wrong build, range or digest stops the pack.
        class G:
            def __init__(self, rows): self.rows = rows
            def values(self, key): return self.rows if key == 'guest_spirv' else []
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            (out / 'main.patched.bin').write_bytes(b'head' + b'bank' + b'tail')
            want = hashlib.sha256(b'bank').hexdigest()
            self.assertFalse(pack_android.verified_guest_bank(G([]), out, 'aa'))
            self.assertTrue(pack_android.verified_guest_bank(G([['aa', '4', '4', want]]), out, 'aa'))
            for rows, main in (([['aa', '4', '4', want]], 'bb'), ([['aa', '5', '4', want]], 'aa'), ([['aa', '8', '8', want]], 'aa'),
                               ([['aa', 'x', '4', want]], 'aa'), ([['aa', '4', '4', want]] * 2, 'aa'), ([['aa', '4', '0', want]], 'aa')):
                with self.assertRaises(pack_android.Error):
                    pack_android.verified_guest_bank(G(rows), out, main)

    def test_packer_guest_vulkan_row(self):
        # guest_vulkan <main build>: SPIR-V from RomFS files; only the main build is checked, one row with one value.
        class G:
            def __init__(self, rows): self.rows = rows
            def values(self, key): return self.rows if key == 'guest_vulkan' else []
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            self.assertTrue(pack_android.verified_guest_bank(G([['aa']]), out, 'aa'))
            for rows, main in (([['aa']], 'bb'), ([['aa'], ['aa']], 'aa'), ([['aa', 'bb']], 'aa'), ([['aa']], None)):
                with self.assertRaises(pack_android.Error):
                    pack_android.verified_guest_bank(G(rows), out, main)
        # the Hades profile's row names its v589824 main build
        root = Path(__file__).resolve().parents[3]
        rows = [l.split('\t') for l in (root / 'dm/games/0100535012974000/game.tsv').read_text().splitlines() if l.startswith('guest_vulkan\t')]
        builds = [l for l in (root / 'dm/games/0100535012974000/game.tsv').read_text().splitlines() if l.startswith('build\t')]
        self.assertEqual(len(rows), 1)
        self.assertTrue(any(f'main={rows[0][1]}' in b for b in builds))

    def test_present_frame_limit(self):
        # the guest's present waits for the host's frame limit before it holds the window, and a guest Vulkan profile gets the limit rows.
        root = Path(__file__).resolve().parents[3]
        src = (root / 'dm/gfx/vk_android/vka_guest.c').read_text()
        body = src[src.index('static VkResult guest_vkQueuePresentKHR('):]
        body = body[:body.index('\n}\n')]
        self.assertIn('dm_fps_lock_tick();', body)
        self.assertLess(body.index('dm_fps_lock_tick();'), body.index('vka_guest_begin_wsi('))
        rows = dict(l.split('\t', 1) for l in (root / 'dm/games/0100535012974000/game.tsv').read_text().splitlines() if l and not l.startswith('#') and '\t' in l)
        self.assertEqual(rows.get('fps_limit'), '60')

    def test_fix_strides_wrapper_wiring(self):
        # vkCreateShaderModule keeps the big-stack trampoline and is reachable through both the loader table and proc lookups.
        root = Path(__file__).resolve().parents[3]
        src = (root / 'dm/gfx/vk_android/vka_guest.c').read_text()
        self.assertIn('GUEST_BIGSTACK(fp_vkCreateShaderModule)', src)
        self.assertIn('LOADFP(vkCreateShaderModule', src)
        body = src[src.index('static void *wrapped(const char *name) {'):]
        body = body[:body.index('\n}\n')]
        self.assertIn('if (!strcmp(name, "vkCreateShaderModule")) return (void *)fp_vkCreateShaderModule_bs;', body)

    def test_diag_wrapper_wiring(self):
        # the diagnostic command wrappers are big-stack entries returned only when DM_GUEST_VK_DIAG is on.
        root = Path(__file__).resolve().parents[3]
        src = (root / 'dm/gfx/vk_android/vka_guest.c').read_text()
        body = src[src.index('static void *wrapped(const char *name) {'):]
        body = body[:body.index('\n}\n')]
        for fn, ptr in (('vkCmdBeginRenderPass', 'real_cmd_begin_rp'), ('vkCmdEndRenderPass', 'real_cmd_end_rp'),
                        ('vkCmdCopyImage', 'real_cmd_copy_image'), ('vkCmdCopyImageToBuffer', 'real_cmd_copy_image_to_buffer')):
            self.assertIn(f'GUEST_BIGSTACK(guest_{fn})', src)
            self.assertIn(f'if ((diag_on > 0 || split_inpass_on) && {ptr} && !strcmp(name, "{fn}")) return (void *)guest_{fn}_bs;', body)

    def test_matrix_and_dual_src_wiring(self):
        # Batch 2: matrix layout and dual-source toggles, chained SPIR-V passes, and module table.
        root = Path(__file__).resolve().parents[3]
        src = (root / 'dm/gfx/vk_android/vka_guest.c').read_text()
        op = src[src.index('static void open_loader(void) {'):]
        op = op[:op.index('\n}\n')]
        self.assertIn('getenv("DM_GUEST_VK_FIX_MATRIX")', op)
        self.assertIn('getenv("DM_GUEST_VK_DUAL_SRC")', op)
        sm = src[src.index('static VkResult fp_vkCreateShaderModule('):]
        sm = sm[:sm.index('\n}\n')]
        self.assertIn('vka_spv_fix_member_strides', sm)
        self.assertIn('vka_spv_fix_matrix_layout', sm)
        self.assertIn('vka_spv_dual_src', sm)
        self.assertIn('fix_matrix_mode', sm)
        self.assertIn('dual_src_on', sm)
        self.assertIn('mod_insert', sm)
        self.assertIn('mod_copy_dual', src[src.index('static VkResult fp_vkCreateGraphicsPipelines('):])
        self.assertIn('pthread_mutex_t mod_mu', src)
        self.assertIn('GUEST_BIGSTACK(guest_vkDestroyShaderModule)', src)
        ds = src[src.index('static void guest_vkDestroyShaderModule(VkDevice d'):]
        ds = ds[:ds.index('\n}\n')]
        self.assertIn('real_destroy_shader_module(d, m, NULL)', ds)
        body = src[src.index('static void *wrapped(const char *name) {'):]
        body = body[:body.index('\n}\n')]
        self.assertIn('if (real_destroy_shader_module && !strcmp(name, "vkDestroyShaderModule")) return (void *)guest_vkDestroyShaderModule_bs;', body)
        self.assertLess(body.index('vkDestroyShaderModule'), body.index('NA_DESTROY(NA_W)'))

    def test_render_pass_diag_and_swapchain_floor(self):
        root = Path(__file__).resolve().parents[3]
        src = (root / 'dm/gfx/vk_android/vka_guest.c').read_text()
        rp = src[src.index('static VkResult guest_vkCreateRenderPass('):]
        rp = rp[:rp.index('\n}\n')]
        self.assertIn('real_create_render_pass(d, ci, NULL, out)', rp)
        self.assertIn('GUEST_BIGSTACK(guest_vkCreateRenderPass)', src)
        body = src[src.index('static void *wrapped(const char *name) {'):]
        body = body[:body.index('\n}\n')]
        self.assertIn('if ((split_inpass_on || diag_on > 0) && real_create_render_pass && !strcmp(name, "vkCreateRenderPass")) return (void *)guest_vkCreateRenderPass_bs;', body)
        self.assertLess(body.index('real_create_render_pass'), body.index('NA_CREATE(NA_W)'))
        sw = src[src.index('static int swap_window('):]
        sw = sw[:sw.index('\n}\n')]
        self.assertIn('caps.minImageCount', sw)
        self.assertIn('ci.minImageCount < floor ? floor : ci.minImageCount', sw)
        rc = src[src.index('static VkResult swap_real_create('):]
        rc = rc[:rc.index('\n}\n')]
        self.assertIn('uint32_t floor', rc)
        self.assertIn('ci->minImageCount <= floor', rc)
        self.assertIn('if (want < floor) want = floor;', rc)

    def test_split_inpass_env_and_title_gating(self):
        # DM_GUEST_VK_SPLIT_INPASS_RP defaults on only for Galaxy and can be forced/disabled by env.
        root = Path(__file__).resolve().parents[3]
        src = (root / 'dm/gfx/vk_android/vka_guest.c').read_text()
        op = src[src.index('static void open_loader(void) {'):]
        op = op[:op.index('\n}\n')]
        self.assertIn('getenv("DM_GUEST_VK_SPLIT_INPASS_RP")', op)
        self.assertIn('DM_GAME_PROGRAM_ID == 0x010099C022B96000ull', op)
        self.assertIn('split_inpass_on = (atoi(sp_env) != 0);', op)
        self.assertIn('diag_get_mem_props = (PFN_vkGetPhysicalDeviceMemoryProperties)dlsym', op)

    def test_split_wrapper_wiring_and_bigstack(self):
        root = Path(__file__).resolve().parents[3]
        src = (root / 'dm/gfx/vk_android/vka_guest.c').read_text()
        body = src[src.index('static void *wrapped(const char *name) {'):]
        body = body[:body.index('\n}\n')]
        self.assertIn('if (split_inpass_on) {', body)
        self.assertIn('GUEST_BIGSTACK(call_end_rp)', src)
        self.assertNotIn('GUEST_BIGSTACK(guest_vkCmdPipelineBarrier)', src)
        for fn in ('vkCmdCopyBuffer', 'vkCmdUpdateBuffer', 'vkCmdFillBuffer'):
            self.assertIn(f'GUEST_BIGSTACK(guest_{fn})', src)
            self.assertIn(f'!strcmp(name, "{fn}")', body)
        for fn in ('vkCmdDraw', 'vkCmdDrawIndexed', 'vkCmdDrawIndirect', 'vkCmdDrawIndexedIndirect',
                   'vkCmdClearAttachments', 'vkCmdNextSubpass', 'vkCmdExecuteCommands',
                   'vkCmdBeginQuery', 'vkCmdEndQuery', 'vkCmdResetQueryPool', 'vkCmdCopyQueryPoolResults',
                   'vkCmdSetEvent', 'vkCmdResetEvent', 'vkCmdDispatch', 'vkCmdDispatchIndirect', 'vkCmdDispatchBase',
                   'vkCmdClearColorImage', 'vkCmdClearDepthStencilImage', 'vkCmdResolveImage',
                   'vkBeginCommandBuffer', 'vkEndCommandBuffer', 'vkResetCommandBuffer'):
            self.assertIn(f'GUEST_BIGSTACK(guest_{fn})', src)
            self.assertIn(f'!strcmp(name, "{fn}")', body)

    def test_render_pass_twins_and_cleanup(self):
        root = Path(__file__).resolve().parents[3]
        src = (root / 'dm/gfx/vk_android/vka_guest.c').read_text()
        rp = src[src.index('static VkResult guest_vkCreateRenderPass('):]
        rp = rp[:rp.index('\n}\n')]
        self.assertIn('real_create_render_pass(d, ci, NULL, out)', rp)
        self.assertIn('rp_record(*out, d, ci)', rp)
        dr = src[src.index('static void guest_vkDestroyRenderPass('):]
        dr = dr[:dr.index('\n}\n')]
        self.assertIn('real_destroy_render_pass(d, rp, NULL)', dr)
        self.assertIn('GUEST_BIGSTACK(guest_vkDestroyRenderPass)', src)
        body = src[src.index('static void *wrapped(const char *name) {'):]
        body = body[:body.index('\n}\n')]
        self.assertIn('if ((split_inpass_on || diag_on > 0) && real_destroy_render_pass && !strcmp(name, "vkDestroyRenderPass")) return (void *)guest_vkDestroyRenderPass_bs;', body)
        self.assertLess(body.index('real_destroy_render_pass'), body.index('NA_DESTROY(NA_W)'))
        ent = src[src.index('static void guest_vkCmdEndRenderPass('):]
        ent = ent[:ent.index('\n}\n')]
        self.assertIn('if (was_cut) return;', ent)
        self.assertIn('real_cmd_end_rp(cb);', ent)
        twin = src[src.index('static int rp_ensure_twins('):]
        twin = twin[:twin.index('\n}\n')]
        self.assertIn('VK_ATTACHMENT_LOAD_OP_LOAD', twin)
        self.assertIn('VK_ATTACHMENT_STORE_OP_STORE', twin)
        self.assertIn('att[i].initialLayout = snap.att[i].finalLayout;', twin)
        self.assertIn('real_create_render_pass(dev, &tci, NULL,', twin)
        self.assertIn('if (need_b && !have_b)', twin)
        res = src[src.index('static void resume_if_cut(VkCommandBuffer cb) {'):]
        res = res[:res.index('\n}\n')]
        self.assertIn('real_cmd_begin_rp(cb, &bi,', res)
        self.assertIn('resume_rp', res)
        tr = src[src.index('static void tr_vkDestroyCommandPool('):]
        tr = tr[:tr.index('\n}\n')]
        self.assertIn('cb_tab[i].state = 2', tr)

    def test_split_command_classification(self):
        root = Path(__file__).resolve().parents[3]
        src = (root / 'dm/gfx/vk_android/vka_guest.c').read_text()
        for fn in ('vkCmdCopyImage', 'vkCmdCopyImageToBuffer', 'vkCmdCopyBufferToImage', 'vkCmdBlitImage',
                   'vkCmdCopyBuffer', 'vkCmdUpdateBuffer', 'vkCmdFillBuffer', 'vkCmdClearColorImage',
                   'vkCmdClearDepthStencilImage', 'vkCmdResolveImage', 'vkCmdResetQueryPool',
                   'vkCmdCopyQueryPoolResults', 'vkCmdSetEvent', 'vkCmdResetEvent', 'vkCmdDispatch',
                   'vkCmdDispatchIndirect', 'vkCmdDispatchBase', 'vkCmdPipelineBarrier'):
            body = src[src.index(f'guest_{fn}('):]
            body = body[:body.index('\n}\n')]
            self.assertIn(f'split_cut(cb, "{fn}")', body)
        for fn in ('vkCmdDraw', 'vkCmdDrawIndexed', 'vkCmdDrawIndirect', 'vkCmdDrawIndexedIndirect',
                   'vkCmdClearAttachments', 'vkCmdNextSubpass', 'vkCmdExecuteCommands',
                   'vkCmdBeginQuery', 'vkCmdEndQuery'):
            body = src[src.index(f'guest_{fn}('):]
            body = body[:body.index('\n}\n')]
            self.assertIn('resume_if_cut(cb)', body)
        c2i = src[src.index('static void guest_vkCmdCopyBufferToImage('):]
        c2i = c2i[:c2i.index('\n}\n')]
        self.assertLess(c2i.index('split_cut(cb, "vkCmdCopyBufferToImage")'), c2i.index('bc_stage_copy'))
        self.assertIn('guest diag: vkCmdPipelineBarrier inside render pass', src)

    def test_diag_inpass_and_vertex_capture(self):
        root = Path(__file__).resolve().parents[3]
        src = (root / 'dm/gfx/vk_android/vka_guest.c').read_text()
        self.assertIn('static void diag_dump_int_spv(', src)
        self.assertIn('seen_int_spv[16]', src)
        self.assertIn('"%s/int_%016llx.spv"', src)
        self.assertIn('shaderUniformBufferArrayDynamicIndexing', src)
        self.assertIn('guest diag: vkCmdCopyBuffer inside render pass', src)
        self.assertIn('guest diag: vkCmdUpdateBuffer inside render pass', src)
        self.assertIn('guest diag: vkCmdFillBuffer inside render pass', src)
        body = src[src.index('static void *wrapped(const char *name) {'):]
        body = body[:body.index('\n}\n')]
        self.assertIn('if (diag_on > 0 && real_alloc_mem && !strcmp(name, "vkAllocateMemory")) return (void *)guest_vkAllocateMemory_bs;', body)
        self.assertIn('if (diag_on > 0 && real_flush_mem && !strcmp(name, "vkFlushMappedMemoryRanges")) return (void *)guest_vkFlushMappedMemoryRanges_bs;', body)
        am = src[src.index('static VkResult guest_vkAllocateMemory('):]
        am = am[:am.index('\n}\n')]
        self.assertIn('real_alloc_mem(d, ai, NULL, out)', am)
        self.assertIn('diag_get_mem_props(last_physical, &mp)', am)
        fm = src[src.index('static VkResult guest_vkFlushMappedMemoryRanges('):]
        fm = fm[:fm.index('\n}\n')]
        self.assertIn('real_flush_mem ? real_flush_mem(d, n, ranges)', fm)


    def test_nonuniform_ubo_wiring(self):
        # Batch 4: DM_GUEST_VK_NONUNIFORM_UBO defaults on only for Galaxy; device creation enables descriptor indexing with retry; shader module chains and frees the pass.
        root = Path(__file__).resolve().parents[3]
        src = (root / 'dm/gfx/vk_android/vka_guest.c').read_text()
        op = src[src.index('static void open_loader(void) {'):]
        op = op[:op.index('\n}\n')]
        self.assertIn('getenv("DM_GUEST_VK_NONUNIFORM_UBO")', op)
        self.assertIn('DM_GAME_PROGRAM_ID == 0x010099C022B96000ull', op)
        self.assertIn('nonuniform_ubo_on = (atoi(nu_env) != 0);', op)
        self.assertIn('dlsym(loader, "vkGetPhysicalDeviceFeatures2")', op)
        self.assertIn('dlsym(loader, "vkGetPhysicalDeviceFeatures2KHR")', op)
        self.assertIn('dlsym(loader, "vkEnumerateDeviceExtensionProperties")', op)
        cr = src[src.index('static VkResult create('):]
        cr = cr[:cr.index('\n}\n')]
        self.assertIn('guest_api_version = (in && in->pApplicationInfo) ? in->pApplicationInfo->apiVersion : VK_API_VERSION_1_0;', cr)
        self.assertIn('guest vkCreateInstance: apiVersion', cr)
        dev = src[src.index('static VkResult fp_vkCreateDevice('):]
        dev = dev[:dev.index('\n}\n')]
        self.assertIn('VkPhysicalDeviceDescriptorIndexingFeatures dif_sup', dev)
        self.assertIn('shaderUniformBufferArrayNonUniformIndexing', dev)
        self.assertIn('guest_enum_dev_exts', dev)
        self.assertIn('"VK_EXT_descriptor_indexing"', dev)
        self.assertIn('"VK_KHR_maintenance3"', dev)
        self.assertIn('VkPhysicalDeviceDescriptorIndexingFeatures dif_en', dev)
        self.assertIn('ci2.pNext = &dif_en;', dev)
        self.assertIn('atomic_store(&nonuniform_ubo_active, 1);', dev)
        self.assertIn('VK_ERROR_EXTENSION_NOT_PRESENT || r == VK_ERROR_FEATURE_NOT_PRESENT', dev)
        self.assertIn('NonUniform UBO enable failed', dev)
        self.assertIn('retrying original createInfo', dev)
        self.assertIn('r = fpreal_vkCreateDevice(p, ci, NULL, out);', dev)
        self.assertIn('physical device lacks shaderUniformBufferArrayNonUniformIndexing', dev)
        self.assertIn('VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES', dev)
        self.assertIn('VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DESCRIPTOR_INDEXING_FEATURES', dev)
        sm = src[src.index('static VkResult fp_vkCreateShaderModule('):]
        sm = sm[:sm.index('\n}\n')]
        self.assertIn('uint32_t *p_stride = NULL, *p_matrix = NULL, *p_nonuniform = NULL;', sm)
        self.assertIn('vka_spv_nonuniform_ubo_arrays', sm)
        self.assertIn('atomic_load(&nonuniform_ubo_active)', sm)
        self.assertIn('NonUniform UBO descriptor arrays fixed', sm)
        self.assertIn('NonUniform UBO fix skipped', sm)
        self.assertLess(sm.index('vka_spv_fix_matrix_layout'), sm.index('vka_spv_nonuniform_ubo_arrays'))
        self.assertLess(sm.index('vka_spv_nonuniform_ubo_arrays'), sm.index('vka_spv_dual_src'))
        self.assertIn('free(p_stride); free(p_matrix); free(p_nonuniform);', sm)

    def test_present_aspect_fit_wiring(self):
        # copy_submit uses the guest swapchain extent (not the cropped src_rect) for destination aspect-fit.
        root = Path(__file__).resolve().parents[3]
        src = (root / 'dm/gfx/vk_android/vka_guest.c').read_text()
        cs = src[src.index('static VkResult copy_submit('):]
        cs = cs[:cs.index('\n}\n')]
        self.assertIn('guest_present_fit(aw, ah, rw, rh)', cs)
        self.assertIn('uint32_t gw = s->ci.imageExtent.width, gh = s->ci.imageExtent.height;', cs)
        self.assertIn('uint32_t aw = gw ? gw : sw, ah = gh ? gh : sh;', cs)


if __name__ == '__main__':
    unittest.main()
