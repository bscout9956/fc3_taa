// Compiled with the shipping resolve source and its ClassifyReason function.
float4 MainPS(VSOut i) : SV_Target
{
#if DEPTH_REJECTION == 1
    float depth = gDepthTex.Sample(gPointClamp, i.uv).r;
    if (gCyclic.z > 0.5)
    {
        float2 weights;
        ResolveMotionGrid(i, gCurTex.Load(int3(int2(i.pos.xy), 0)), depth, weights);
        return float4(depth, weights, 1.0);
    }
    float2 previousUv;
    uint reason = ClassifyReason(i.uv, depth, previousUv);
    return float4(depth, previousUv, float(reason));
#else
    return float4(-1.0, 0.0, 0.0, 255.0);
#endif
}
