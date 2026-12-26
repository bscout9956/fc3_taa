// Position path from the two traced FC3 viewmodel G-buffer vertex shaders.
// Pose arrays match the game's constant-buffer offsets. Keep the original vertex
// buffer and input layout, including the packed signed position and bone indices.
cbuffer ObjectNow : register(b0) { float4 objectNow[5]; };
cbuffer ViewNow : register(b1) { float4 viewNow[53]; };
cbuffer ClipPlane : register(b2) { float4 userClipPlane; };
cbuffer BonesNow : register(b3) { float4 bonesNow[144]; };
cbuffer ObjectBefore : register(b4) { float4 objectBefore[5]; };
cbuffer ViewBefore : register(b5) { float4 viewBefore[53]; };
cbuffer BonesBefore : register(b6) { float4 bonesBefore[144]; };
cbuffer Replay : register(b7) {
    float2 invSize;
    float meshId; // Negative when this draw has no matching predecessor.
    float replayFlags; // Bit 0 omits the object offset. Bit 1 checks instance continuity.
};

struct Vertex {
    int4 position : POSITION;
    int2 uv0 : TEXCOORD0;
    int2 uv1 : TEXCOORD1;
#if DEPTH_REJECTION == 1
    float4 weights : BLENDWEIGHT;
    uint4 indices : BLENDINDICES;
#endif
    float4 normal : NORMAL;
    float4 color : COLOR;
    float4 fog : FOG;
    float4 tangent : PSIZE;
};

struct VectorVertex {
    float4 position : SV_Position;
    float clipDistance : SV_ClipDistance;
    float4 previous : TEXCOORD0;
};

// The shared compiler's depth variant builds the skinned vertex signature, and
// its other variant builds the rigid signature used by the scoped rifle.
float3 meshPosition(Vertex v, float4 unpack, float4 palette[144]) {
    float3 localPosition = float3(v.position.xyz) * unpack.y + unpack.x;
#if DEPTH_REJECTION == 1
    float4 local = float4(localPosition, 1.0);
    uint3 rows = v.indices.xyz * 3;
    float3 skinned;
    [unroll]
    for (uint row = 0; row < 3; ++row) {
        float4 blend = palette[rows.y + row] * v.weights.y
                     + palette[rows.x + row] * v.weights.x
                     + palette[rows.z + row] * v.weights.z;
        skinned[row] = dot(local, blend);
    }
    return skinned;
#else
    return localPosition;
#endif
}

float3 objectOrigin(float4 objectData[5]) {
    return float3(objectData[0].w, objectData[1].w, objectData[2].w);
}

float4 project(float3 skinned, float4 objectData[5], float4 viewportData[53],
               out float4 clipPlanePosition) {
    float3 camera = viewportData[38].xyz;
    float3 origin = objectOrigin(objectData);
    float3 rotated = float3(dot(skinned, objectData[0].xyz),
                            dot(skinned, objectData[1].xyz),
                            dot(skinned, objectData[2].xyz));
    float4 horizon = viewportData[52];
    float horizonT = saturate((length(camera - origin) - horizon.x) * horizon.y);
    origin.z -= ((-2.0 * horizon.z * horizonT) + 3.0 * horizon.z) * horizonT * horizonT;
    float3 offset = ((uint(replayFlags) & 1u) != 0u) ? 0.0 : objectData[3].xyz;
    float3 relative = origin - camera + (offset - viewportData[27].xyz) + rotated;
    relative += normalize(relative) * viewportData[27].w;
    float4 homogeneous = float4(relative, 1.0);
    float3 absolute = origin + rotated;
    clipPlanePosition = float4(absolute + normalize(absolute - camera) * viewportData[27].w, 1.0);
    return float4(dot(homogeneous, viewportData[0]), dot(homogeneous, viewportData[1]),
                  dot(homogeneous, viewportData[2]), dot(homogeneous, viewportData[3]));
}

VectorVertex MainVS(Vertex input) {
    VectorVertex output;
    float4 clipPoint;
    output.position = project(meshPosition(input, objectNow[4], bonesNow), objectNow, viewNow, clipPoint);
    output.clipDistance = dot(userClipPlane, clipPoint);
    // A recycled pose buffer can retain its address while switching actors.
    // Start fresh on a discontinuous object-origin change.
    bool continuous = (uint(replayFlags) & 2u) == 0u ||
                      distance(objectOrigin(objectNow), objectOrigin(objectBefore)) <= 1.5;
    output.previous = continuous ? project(meshPosition(input, objectBefore[4], bonesBefore),
                                            objectBefore, viewBefore, clipPoint)
                                 : float4(0.0, 0.0, 0.0, -1.0);
    return output;
}

float4 MainPS(VectorVertex input) : SV_Target {
    float3 previousNdc = input.previous.xyz / input.previous.w;
    bool valid = meshId > 0.0 && input.previous.w > 0.0 && all(isfinite(previousNdc))
              && previousNdc.z >= 0.0 && previousNdc.z <= 1.0;
    float2 previousUv = float2(0.5, 0.5) + previousNdc.xy * float2(0.5, -0.5);
    float2 motion = valid ? previousUv - input.position.xy * invSize : 0.0;
    return float4(motion, input.position.z,
                  valid ? meshId + 0.5 * previousNdc.z : -abs(meshId));
}
