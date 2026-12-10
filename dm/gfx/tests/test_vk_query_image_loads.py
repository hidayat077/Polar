"""Tests for vk_android_spv.query_image_loads: a texture query's load at the sampled-image type from a pointer to the image type (the translator's TXQ on a
separate-sampler declaration) becomes the image type, its OpImage uses OpCopyObject; a load with any other use is left as it is."""
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[0] / 'tools'))
import vk_android_spv as spv  # noqa: E402

HEAD = '''
               OpCapability Shader
               OpCapability ImageQuery
               OpMemoryModel Logical GLSL450
               OpEntryPoint GLCompute %main "main" %arr
               OpExecutionMode %main LocalSize 1 1 1
               OpDecorate %arr DescriptorSet 0
               OpDecorate %arr Binding 3
        %void = OpTypeVoid
          %fn = OpTypeFunction %void
       %float = OpTypeFloat 32
         %int = OpTypeInt 32 1
        %uint = OpTypeInt 32 0
       %v2int = OpTypeVector %int 2
        %img = OpTypeImage %float 2D 0 0 0 1 Unknown
         %si = OpTypeSampledImage %img
       %pimg = OpTypePointer UniformConstant %img
        %c0 = OpConstant %int 0
        %c4 = OpConstant %uint 4
      %arr_t = OpTypeArray %img %c4
      %parr = OpTypePointer UniformConstant %arr_t
        %arr = OpVariable %parr UniformConstant
'''
# two query loads at the sampled-image type from the image array (invalid as emitted), each feeding only its OpImage
QUERY = HEAD + '''
       %main = OpFunction %void None %fn
          %l = OpLabel
          %p = OpAccessChain %pimg %arr %c0
          %s = OpLoad %si %p
          %i = OpImage %img %s
         %sz = OpImageQuerySizeLod %v2int %i %c0
         %x = OpCompositeExtract %int %sz 0
          %p2 = OpAccessChain %pimg %arr %c0
          %s2 = OpLoad %si %p2
          %i2 = OpImage %img %s2
         %sz2 = OpImageQuerySizeLod %v2int %i2 %c0
         %y = OpCompositeExtract %int %sz2 1
               OpReturn
               OpFunctionEnd
'''
# the sampled-image load reaches a function call: not rewritten
BAD = HEAD.replace('%pimg = OpTypePointer', '%fn2 = OpTypeFunction %v4f %si\n       %pimg = OpTypePointer') + '''
       %v4f = OpTypeVector %float 4
       %main = OpFunction %void None %fn
          %l = OpLabel
          %s = OpLoad %si %arr
          %r = OpFunctionCall %v4f %f %s
               OpReturn
               OpFunctionEnd
          %f = OpFunction %v4f None %fn2
          %p = OpFunctionParameter %si
         %l2 = OpLabel
          %i = OpImage %img %p
          %t = OpImageFetch %v4f %i %c0
               OpReturnValue %t
               OpFunctionEnd
'''


def assemble(d, text):
    (d / 'a.spvasm').write_text(text)
    subprocess.run(['spirv-as', '--target-env', 'vulkan1.3', str(d / 'a.spvasm'), '-o', str(d / 'a.spv')], check=True)
    return spv.Module((d / 'a.spv').read_bytes())


@unittest.skipUnless(shutil.which('spirv-as') and shutil.which('spirv-val'), 'needs SPIRV-Tools')
class QueryImageLoads(unittest.TestCase):
    def test_query_loads_become_the_image(self):
        with tempfile.TemporaryDirectory() as d:
            d = Path(d); m = assemble(d, QUERY)
            self.assertEqual(spv.query_image_loads(m), 2)
            ops = [x[0] & 0xffff for x in m.ins]
            self.assertEqual((ops.count(spv.OP_IMAGE), ops.count(spv.OP_COPY_OBJECT)), (0, 2))
            (d / 'b.spv').write_bytes(m.data())
            v = subprocess.run(['spirv-val', '--target-env', 'vulkan1.3', str(d / 'b.spv')], capture_output=True, text=True)
            self.assertEqual(v.returncode, 0, v.stdout + v.stderr)
            self.assertEqual(spv.query_image_loads(spv.Module(m.data())), 0)

    def test_other_uses_are_left(self):
        with tempfile.TemporaryDirectory() as d:
            m = assemble(Path(d), BAD)
            self.assertEqual(spv.query_image_loads(m), 0)


if __name__ == '__main__':
    unittest.main()
