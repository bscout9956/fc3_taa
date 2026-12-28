// The original wind-foliage vertex shader supplies both clip positions via stream output.
struct FoliageVertex
{
    float4 current : TEXCOORD0;
    float4 previous : TEXCOORD1;
};

struct FoliagePixel
{
    float4 position : SV_Position;
    float4 previous : TEXCOORD0;
};

FoliagePixel MainVS(FoliageVertex input)
{
    FoliagePixel output;
    output.position = input.current;
    output.previous = input.previous;
    return output;
}

float4 MainPS(FoliagePixel input) : SV_Target
{
    float4 previous = input.previous;
    if (!all(isfinite(previous)) || previous.w <= 1e-5)
        return float4(-1.0, -1.0, input.position.z, -1.0);
    float3 ndc = previous.xyz / previous.w;
    return float4(ndc.xy * float2(0.5, -0.5) + 0.5, input.position.z, ndc.z);
}
