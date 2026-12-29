// Preserve the native Leaf input signature when reusing its input layout.
struct Attributes
{
    float4 size : PSIZE0;
    float4 fog : FOG0;
    float weight : TEXCOORD0;
    float4 normal : NORMAL0;
    float2 color : COLOR0;
    float4 position : POSITION0;
    uint vertex : SV_VertexID;
    uint instance : SV_InstanceID;
    float3 extra2 : TEXCOORD2;
    float2 extra3 : TEXCOORD3;
    float4 extra4 : TEXCOORD4;
    float4 extra5 : TEXCOORD5;
};

struct Captured
{
    float4 position : SV_Position;
    float4 size : TEXCOORD0;
    float4 fog : TEXCOORD1;
    float4 weight : TEXCOORD2;
};

Captured MainVS(Attributes input)
{
    Captured output;
    output.position = input.position;
    output.size = input.size;
    output.fog = input.fog;
    output.weight = float4(input.weight, input.vertex, input.instance, 0);
    return output;
}

float4 MainPS(Captured input) : SV_Target
{
    return input.size;
}
