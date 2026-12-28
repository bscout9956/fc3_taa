// Built from the Motion Grid source with SIGHT_PROBE armed. RGB is the
// experimental resolve. A carries lens acceptance diagnostics, not scene alpha.
float4 MainPS(VSOut input) : SV_Target
{
#if DEPTH_REJECTION == 1
    float depth = gDepthTex.Sample(gPointClamp, input.uv).r;
    float2 weights;
    uint historyMask;
    float4 current = gCurTex.Load(int3(int2(input.pos.xy), 0));
    MotionDebug motion;
    float4 resolved = ResolveMotionGrid(input, current, depth, weights, historyMask, motion);
    return float4(resolved.rgb, float(historyMask & (512u | 1024u)));
#else
    return float4(0, 0, 0, 0);
#endif
}
