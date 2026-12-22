// Use the normal resolve entry point with the fan pose inputs enabled.
float4 MainPS(VSOut input) : SV_Target
{
    return ShippingPS(input);
}
