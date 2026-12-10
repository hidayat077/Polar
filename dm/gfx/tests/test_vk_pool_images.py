"""Tests for vk_android_spv.promote_pool_storage: a count-32 fallback storage image array (its handle
traced to no slot, index clamped by UMin to 31) becomes the pool-length array, the clamp bound becomes
1048575, and unrelated length-32 arrays are untouched."""
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[0] / 'tools'))
import vk_android_spv as spv  # noqa: E402

SRC = '''
               OpCapability Shader
               OpCapability StorageImageWriteWithoutFormat
               OpCapability ShaderNonUniform
               OpCapability StorageImageArrayNonUniformIndexing
   %glsl = OpExtInstImport "GLSL.std.450"
               OpMemoryModel Logical GLSL450
               OpEntryPoint GLCompute %main "main" %imgarr %other %h
               OpExecutionMode %main LocalSize 1 1 1
               OpName %imgarr "cp_i2d_cb0_40000000_"
               OpName %other "cp_t2d_other"
               OpDecorate %imgarr DescriptorSet 0
               OpDecorate %imgarr Binding 3
               OpDecorate %other DescriptorSet 0
               OpDecorate %other Binding 4
               OpDecorate %h DescriptorSet 0
               OpDecorate %h Binding 5
           OpMemberDecorate %st 0 Offset 0
               OpDecorate %st Block
               OpDecorate %rt ArrayStride 4
       %void = OpTypeVoid
         %fn = OpTypeFunction %void
      %float = OpTypeFloat 32
        %int = OpTypeInt 32 1
       %uint = OpTypeInt 32 0
       %v2i = OpTypeVector %int 2
       %v4f = OpTypeVector %float 4
     %im_t = OpTypeImage %float 2D 0 0 0 2 Unknown
   %sim_t = OpTypeImage %float 2D 0 0 0 1 Unknown
    %uint_32 = OpConstant %uint 32
       %f0 = OpConstant %float 0
    %arr_s = OpTypeArray %im_t %uint_32
    %arr_o = OpTypeArray %sim_t %uint_32
   %ptr_s = OpTypePointer UniformConstant %arr_s
   %ptr_o = OpTypePointer UniformConstant %arr_o
    %ptr_i = OpTypePointer UniformConstant %im_t
   %ptr_si = OpTypePointer UniformConstant %sim_t
       %rt = OpTypeRuntimeArray %uint
      %st = OpTypeStruct %rt
     %pst = OpTypePointer StorageBuffer %st
       %pu = OpTypePointer StorageBuffer %uint
    %uint_0 = OpConstant %uint 0
   %uint_31 = OpConstant %uint 31
%uint_1048575 = OpConstant %uint 1048575
      %int_0 = OpConstant %int 0
%int_1048575 = OpConstant %int 1048575
%int_31 = OpConstant %int 31
          %c = OpConstantComposite %v2i %int_0 %int_0
          %v = OpConstantComposite %v4f %f0 %f0 %f0 %f0
    %imgarr = OpVariable %ptr_s UniformConstant
     %other = OpVariable %ptr_o UniformConstant
         %h = OpVariable %pst StorageBuffer
       %main = OpFunction %void None %fn
          %l = OpLabel
        %hp = OpAccessChain %pu %h %int_0 %int_0
        %hv = OpLoad %uint %hp
        %hm = OpBitwiseAnd %uint %hv %uint_1048575
       %idx = OpExtInst %uint %glsl UMin %hm %uint_31
        %ic = OpBitcast %int %idx
        %p = OpAccessChain %ptr_i %imgarr %ic
        %im = OpLoad %im_t %p
          %po = OpAccessChain %ptr_si %other %int_0
        %so = OpLoad %sim_t %po
OpImageWrite %im %c %v None
          %dummy = OpImageFetch %v4f %so %c
          OpReturn
               OpFunctionEnd
'''


def assemble(d):
    (d / 'a.spvasm').write_text(SRC)
    subprocess.run(['spirv-as', '--target-env', 'vulkan1.3', str(d / 'a.spvasm'), '-o', str(d / 'a.spv')], check=True)
    return spv.Module((d / 'a.spv').read_bytes())


@unittest.skipUnless(shutil.which('spirv-as') and shutil.which('spirv-val'), 'needs SPIRV-Tools')
class PromotePoolStorage(unittest.TestCase):
    def test_fallback_array_promoted(self):
        with tempfile.TemporaryDirectory() as td:
            d = Path(td); m = assemble(d)
            res = {r['name']: r for r in m.resources()}
            self.assertEqual(res['cp_i2d_cb0_40000000_']['count'], 32)
            spv.nonuniform_arrays(m)   # as finish() runs it, before this pass
            self.assertEqual(spv.promote_pool_storage(m, {res['cp_i2d_cb0_40000000_']['id']}), 1)
            res = {r['name']: r for r in m.resources()}
            self.assertEqual(res['cp_i2d_cb0_40000000_']['count'], 1048576)   # promoted
            self.assertEqual(res['cp_t2d_other']['count'], 32)                # untouched
            bounds = [m.consts[x[6]][1][0] for x in m.ins if x[0] & 0xffff == spv.OP_EXT_INST and x[4] == 38]
            self.assertEqual(bounds, [1048575])
            (d / 'b.spv').write_bytes(m.data())
            v = subprocess.run(['spirv-val', '--target-env', 'vulkan1.3', str(d / 'b.spv')], capture_output=True, text=True)
            self.assertEqual(v.returncode, 0, v.stdout + v.stderr)
            self.assertEqual(spv.promote_pool_storage(m, {res['cp_i2d_cb0_40000000_']['id']}), 0)   # idempotent


if __name__ == '__main__':
    unittest.main()
