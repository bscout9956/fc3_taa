// ---------------------------------------------------------------------------
// diag_const.hlsl -- isolation test 2: "does a draw write anything at all?"
//
// Renders a solid magenta triangle over whatever the back buffer currently
// holds. No textures, no constant buffer, no sampler, no blending, no depth:
// the only inputs are SV_VertexID and a hard-coded color.
//
// Read together with test 1 (FC3_TAA_BLIT, pure CopyResource) and test 3
// (diag_pass.hlsl, Texture2D.Load passthrough):
//   BLIT black + CONST black  -> the draw/copy-back path is broken, not TAA.
//   BLIT clean + CONST black  -> state or resource binding is broken.
//   BLIT clean + CONST magenta -> draw path fine; the TAA shader logic is at fault.
//
// DEPTH_REJECTION is passed by the harness but deliberately ignored here, so
// both harness variants compile to the same thing; only the nodepth blob is
// bound by the proxy.
// ---------------------------------------------------------------------------

struct VSOut
{
    float4 pos : SV_Position;
};

// Standard oversized fullscreen triangle (-1,-1) (3,-1) (-1,3): the hypotenuse
// runs from (3,-1) to (-1,3) along x+y=2, which passes exactly through the
// opposite NDC corner (1,1), so the triangle covers all of [-1,1]^2. The previous
// (-1,1) (3,-3) (-1,-3) only covered the half where x+y<=0 and could never paint
// the whole screen. Drawn with Draw(3) and no vertex buffer; culling is off, so
// the winding order does not matter.
VSOut MainVS(uint vid : SV_VertexID)
{
    VSOut o;
    float2 clip = float2(vid == 1 ? 3.0 : -1.0, vid == 2 ? 3.0 : -1.0);
    o.pos = float4(clip, 0.0, 1.0);
    return o;
}

float4 MainPS(VSOut i) : SV_Target
{
    return float4(1.0, 0.0, 1.0, 1.0);
}