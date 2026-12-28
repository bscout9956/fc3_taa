// Post-resolve sharpen (TAA_PLAN M1): a 3x3 unsharp mask over the resolved
// frame, drawn as its own fullscreen pass after the resolve. The resolve
// writes straight into the ping-pong history texture, so sharpening inside
// the resolve PS would feed the sharpened output back into accumulation;
// this pass reads the resolved slot and writes a separate target that is
// what gets blitted to the back buffer. History stays raw.
//
// Compiled by build.rs (tools/shaderc) like the other sources; the
// DEPTH_REJECTION defines are meaningless here and both variants are
// identical — taa.rs embeds the _depth pair.

cbuffer SharpenParams
{
    // x = unsharp amount (0..1), y = 1/width, z = 1/height, w unused.
    float4 gSharp;
};

Texture2D gResolvedTex : register(t0);
SamplerState gPointClamp : register(s0);

struct VSOut
{
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
};

// Oversized triangle covering the whole viewport: (-1,-1) (3,-1) (-1,3) —
// identical to the resolve VS, uv convention included (0,0) top-left.
VSOut MainVS(uint vid : SV_VertexID)
{
    VSOut o;
    float2 clip = float2(vid == 1 ? 3.0 : -1.0, vid == 2 ? 3.0 : -1.0);
    o.pos = float4(clip, 0.0, 1.0);
    o.uv = float2((clip.x + 1.0) * 0.5, (1.0 - clip.y) * 0.5);
    return o;
}

float4 MainPS(VSOut i) : SV_Target
{
    float2 uv = i.uv;
    float2 dx = float2(gSharp.y, 0.0);
    float2 dy = float2(0.0, gSharp.z);

    float4 c = gResolvedTex.Sample(gPointClamp, uv);
    float3 sum = gResolvedTex.Sample(gPointClamp, uv + dx).rgb
               + gResolvedTex.Sample(gPointClamp, uv - dx).rgb
               + gResolvedTex.Sample(gPointClamp, uv + dy).rgb
               + gResolvedTex.Sample(gPointClamp, uv - dy).rgb;

    // Standard unsharp: out = c + amount * (c - mean(neighbours)). At amount
    // 0.25 the high-frequency lift is gentle; the back buffer is UNORM
    // (fmt 87), so saturate keeps the result in range.
    float3 sharp = c.rgb + gSharp.x * (c.rgb - sum * 0.25);
    return float4(saturate(sharp), c.a);
}