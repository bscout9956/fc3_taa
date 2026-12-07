// ---------------------------------------------------------------------------
// diag_pass.hlsl -- isolation test 3: pure texture passthrough.
//
// Samples the mirrored back buffer with Texture2D.Load at integer coordinates
// and returns it verbatim. No history, no sampler, no constant buffer, no
// jitter, no blending, no depth. If the game image comes back unchanged through
// this shader, then: RT binding is right, the triangle covers the viewport, the
// mirror texture holds the game's frame, and CopyResource back to the swapchain
// chain works. Everything left over is TAA-specific logic.
//
// Load (rather than Sample) is deliberate: it needs no SamplerState, which
// removes one more possible failure mode, and integer coordinates remove any
// question about viewport/uv mapping.
//
// DEPTH_REJECTION is passed by the harness but deliberately ignored here.
// ---------------------------------------------------------------------------

Texture2D gCurTex : register(t0);

struct VSOut
{
    float4 pos : SV_Position;
};

VSOut MainVS(uint vid : SV_VertexID)
{
    VSOut o;
    // Standard fullscreen triangle (-1,-1) (3,-1) (-1,3); culling is off.
    float2 clip = float2(vid == 1 ? 3.0 : -1.0, vid == 2 ? 3.0 : -1.0);
    o.pos = float4(clip, 0.0, 1.0);
    return o;
}

float4 MainPS(VSOut i) : SV_Target
{
    int2 coord = int2(i.pos.xy);
    return gCurTex.Load(int3(coord, 0));
}