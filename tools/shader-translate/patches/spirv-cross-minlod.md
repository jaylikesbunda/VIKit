# Local SPIRV-Cross patch: MinLod in the HLSL backend

The shader translator (`third_party/external-translator-gpl/tools/rdna2spirv.py`) emits the
GFX10 `image_sample_d_cl` min-LOD clamp as the SPIR-V `MinLod` image operand.
Stock SPIRV-Cross refuses that operand in `--hlsl` mode:

```
SPIRV-Cross threw an exception: MinLod texture operand not supported in HLSL.
```

HLSL itself can express the clamp: `Sample`, `SampleBias`, `SampleGrad` and
`SampleCmp` take an optional final `Clamp` argument (the implicit LOD is clamped
to at least that value), and DXC accepts it under `ps_6_6`. `SampleLevel` has no
clamp argument, so the exact equivalent is `max(level, clamp)`.

The local toolchain tree under
`extract/shader-translate/spirv-toolchain/src-cross/spirv_hlsl.cpp` is patched
accordingly. The source is a downloaded build input, not vendored here, so this
note records the three edits and the rebuild.

## Edits (`CompilerHLSL::emit_texture_op`)

1. Replace the unconditional throw:

```diff
-	if (minlod != 0)
-		SPIRV_CROSS_THROW("MinLod texture operand not supported in HLSL.");
+	if (minlod != 0 && op == OpImageFetch)
+		SPIRV_CROSS_THROW("MinLod texture operand is not expressible on an HLSL texel fetch.");
```

2. Fold the clamp into an explicit level (`SampleLevel`):

```diff
 	if (!dref && lod && hlsl_options.shader_model >= 40 && op != OpImageFetch)
 	{
 		forward = forward && should_forward(lod);
 		expr += ", ";
-		expr += to_expression(lod);
+		if (minlod != 0)
+		{
+			forward = forward && should_forward(minlod);
+			expr += "max(" + to_expression(lod) + ", " + to_expression(minlod) + ")";
+		}
+		else
+			expr += to_expression(lod);
 	}
```

3. Append the optional final `Clamp` argument for the implicit-LOD operations
   (after `offset`/`sample`, immediately before the closing `)`):

```diff
 	if (sample)
 	{
 		expr += ", ";
 		expr += to_expression(sample);
 	}
+
+	if (minlod != 0 && !lod)
+	{
+		forward = forward && should_forward(minlod);
+		expr += ", ";
+		expr += to_expression(minlod);
+	}

 	expr += ")\";
```

## Rebuild

```powershell
cd .\extract\shader-translate\spirv-toolchain\build-cross
mingw32-make spirv-cross -j8
```

`spirv-cross.exe` is held open while `leonida_hlsl.py prepopulate` is running;
stop the fill (or build to a temporary name with the link line in
`CMakeFiles/spirv-cross.dir/link.txt`) before relinking.

## Verification

Minimal valid fragment module (`OpCapability MinLod`, one 2D texture + sampler,
`OpImageSampleImplicitLod ... MinLod %zero`):

```
spirv-as --target-env vulkan1.2 -o minlod.spv minlod.spvasm   # exit 0
spirv-val --target-env vulkan1.2 minlod.spv                   # exit 0
spirv-cross minlod.spv --hlsl --shader-model 66               # exit 0
  Texture2D<float4> _2 : register(t0, space0);
  SamplerState _3 : register(s1, space0);
  _5 = _2.Sample(_3, _4, 0.0f);
dxc -T ps_6_6 -E main minlod.hlsl                             # exit 0
```

The shipped `image_sample_d_cl` span (payload `0x7e75982`) now emits eight
`SampleGrad` calls; the clamp site carries the extra argument:

```hlsl
... .SampleGrad(samp, uv, ddx, ddy, float2(...), float2(...), asfloat(_35287))
```

`test_leonida_hlsl.py::test_logical_mode_keeps_minlod_operand` asserts the
logical module still declares `OpCapability MinLod` and the operand.
