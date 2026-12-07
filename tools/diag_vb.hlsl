// ---------------------------------------------------------------------------
// diag_vb.hlsl -- isolation test 4: "does a draw write anything when the
// vertex stage is fed by a real vertex buffer instead of SV_VertexID?"
//
// Identical geometry to diag_const.hlsl -- the same oversized fullscreen
// triangle (-1,-1) (3,-1) (-1,3) covering all of [-1,1]^2 -- but the corners
// arrive as a POS attribute from a vertex buffer bound by the proxy, with a
// matching one-element input layout created from this file's own VS bytecode.
//
// Why this variant exists: diag_const.hlsl keys its corners off SV_VertexID and
// draws with no vertex buffer while the *game's* stale input layout is still
// bound on the context. Every other stage of the pipeline has now been proven
// correct by a getter readback (render target matches, blend off, depth null,
// rasteriser set, topology 4, viewport and scissor full-screen, both shaders
// the ones we intended), and ClearRenderTargetView paints the screen while
// Draw into the very same render target does not. The vertex fetch is the only
// stage left that no readback covers, so it is replaced wholesale here.
//
// DEPTH_REJECTION is passed by the harness but deliberately ignored, so both
// harness variants compile to the same thing; only the nodepth blob is bound.
// ---------------------------------------------------------------------------

struct VSIn
{
    float2 pos : POS;
};

struct VSOut
{
    float4 pos : SV_Position;
};

VSOut MainVS(VSIn i)
{
    VSOut o;
    o.pos = float4(i.pos, 0.0, 1.0);
    return o;
}

float4 MainPS(VSOut i) : SV_Target
{
    return float4(1.0, 0.0, 1.0, 1.0);
}