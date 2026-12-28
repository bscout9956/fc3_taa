// Use the normal resolve entry point with the native object pose inputs enabled.
#if defined(OBJECT_DIAGNOSTIC) && DEPTH_REJECTION == 1
float4 MainPS(VSOut input) : SV_Target
{
    const int2 pixel = int2(input.pos.xy);
    const float depth = gDepthTex.Sample(gPointClamp, input.uv).r;
    const float4 object = gObjectNow.Load(int3(pixel, 0));
    uint reason = 1u; // No replay coverage.
    if (object.w != 0.0)
    {
        if (SightAt(pixel, 0) || IsMaskedForeground(depth)) reason = 2u;
        else if (!VisibleObject(object, depth)) reason = 3u;
        else if (object.w < 0.0) reason = 4u;
        else
        {
            float historyWeight;
            ResolveObject(pixel, 0.0, object, historyWeight, reason);
        }
    }
    // One byte each for the reason and the two halves of the replay mesh ID.
    uint id = uint(floor(abs(object.w)));
    return float4(reason / 255.0, (id & 255u) / 255.0, (id >> 8) / 255.0, 1.0);
}
#else
ResolveOutput MainPS(VSOut input)
{
    return ShippingPS(input);
}
#endif
