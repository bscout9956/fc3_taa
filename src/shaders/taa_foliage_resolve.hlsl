// The foliage permutation shares Halton's normal resolve and neighborhood clamp.
float4 MainPS(VSOut input) : SV_Target
{
    return ShippingPS(input);
}
