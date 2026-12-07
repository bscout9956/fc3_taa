// ---------------------------------------------------------------------------
// taa_resolve.hlsl -- temporal resolve pass for the Far Cry 3 TAA mod.
//
// This is a real temporal AA resolve: it reprojects the previous frame's color
// buffer into the current frame's view using the actual view/projection
// matrices (so parallax and object motion are handled by geometry, not by a
// screen-space blur), clamps the reprojected history against a 3x3
// neighbourhood of the current frame to kill ghosting, rejects history across
// depth discontinuities, and then exponentially averages current + history.
//
// The sub-pixel jitter that makes the accumulation converge is injected into
// the projection matrix upstream (stage 2b); this pass only assumes that the
// current and previous frames were rendered with different jitter offsets and
// tells it those offsets via gJitterCur / gJitterPrev.
//
// Built offline by tools/compile_hlsl.rs, which drives D3DCompile from
// C:\Windows\SysWOW64\d3dcompiler_47.dll and writes the DXBC bytecode to .cso
// files. The proxy embeds those .cso blobs with include_bytes! so the game
// never loads the D3D compiler at runtime.
//
// Compile-time permutation:
//   DEPTH_REJECTION=1  (default) full 3D reprojection + depth-discontinuity
//                      rejection. Requires gDepthTex (register t2) to be an
//                      SRV-readable view of the game's depth buffer.
//   DEPTH_REJECTION=0  jitter-only 2D reprojection, no depth reads. t2 is not
//                      declared at all, so the proxy must not bind it. Used
//                      when FC3's depth-stencil view turns out not to be
//                      readable as an SRV.
// ---------------------------------------------------------------------------

#define TAA_JITTER_DELTA_IN_UV(jcur, jprev) ((jprev - jcur) * gInvRes.xy)

cbuffer TaaParams : register(b0)
{
    // World space <- view space, current frame. Row-major, D3D style: mul(matrix,
    // vector) treats it as row-vector times matrix, so the proxy transposes on upload.
    //
    // This is inv(V), NOT inv(VP). cond(VP) measures 4.4e7 for this camera -- zn=0.1
    // against zf~=7993 spans world units of thousands against clip units of ~1 -- so a
    // float32 inv(VP) leaves a residual of 0.26 even when computed exactly in float64
    // and then rounded. inv(V) has unit rotation and a translation of ~1254, and the
    // projection is applied separately below, so every intermediate stays bounded.
    float4x4 gInvViewCur;

    // World space -> clip space of the previous frame.
    float4x4 gViewProjPrev;

    // m00, m11, m22, m23 of the current projection. Needed to recover w from depth:
    // an unprojection cannot scale the clip vector without it.
    float4 gProjCur;

    // xy = sub-pixel jitter applied to the current frame, in pixels.
    // zw = sub-pixel jitter applied to the previous frame, in pixels.
    // Convention: jitter is ADDED by the projection matrix, so a static world
    // point lands at base + J pixels. See the note in TAA_MOD_NOTES.md.
    float4 gJitterCur;
    float4 gJitterPrev;

    // x = history weight w in [0,1] (0 = no TAA, 1 = pure history).
    // y = relative depth discontinuity threshold for history rejection.
    // z = (unused, reserved)
    // w = 1.0 to enable the depth-based reprojection/rejection path.
    float4 gResolve;

    // xy = 1.0 / render target width, 1.0 / render target height.
    float4 gInvRes;
};

Texture2D gCurTex : register(t0);
Texture2D gHistTex : register(t1);
#if DEPTH_REJECTION == 1
Texture2D gDepthTex : register(t2);
#endif

SamplerState gPointClamp : register(s0);

struct VSOut
{
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
};

// Oversized triangle covering the whole viewport: (-1,-1) (3,-1) (-1,3). Its
// hypotenuse runs along x+y=2 and passes exactly through the opposite NDC corner
// (1,1), so all of [-1,1]^2 is covered. Culling is disabled by the proxy, so the
// winding order is irrelevant. No vertex buffer required -- Draw(3).
//
// The earlier (-1,1) (3,-3) (-1,-3) was wrong: it only covered the half of NDC
// where x+y<=0, so the resolve could never have touched the upper-right half.
VSOut MainVS(uint vid : SV_VertexID)
{
    VSOut o;
    float2 clip = float2(vid == 1 ? 3.0 : -1.0, vid == 2 ? 3.0 : -1.0);
    o.pos = float4(clip, 0.0, 1.0);
    // Normalised screen coordinate: uv (0,0) top-left .. (1,1) bottom-right.
    // Affine in clip space; the off-screen vertices extrapolate beyond [0,1] but
    // interpolate back to exactly 0..1 across the visible clip-space square.
    o.uv = float2((clip.x + 1.0) * 0.5, (1.0 - clip.y) * 0.5);
    return o;
}

// Reconstruct the current fragment's view-space position from its screen uv and the
// depth buffer.
//
// The earlier version pushed float4(ndcX, ndcY, depth, 1.0) straight through inv(VP).
// That is wrong: a clip vector has to carry its own w, and with w fixed at 1 the
// unprojection is only correct for points that happen to sit at w = 1. The depth buffer
// supplies what was missing.
//
// With clip = P * view and P's last row (0,0,-1,0):
//     clip.w  = -z_view
//     clip.z  =  m22*z_view + m23
//     z_ndc   =  clip.z / clip.w = (m22*z_view + m23) / (-z_view)
// solving for z_view gives  z_view = -m23 / (z_ndc + m22),  and w = -z_view.
// Then clip.x = m00*x_view and clip.y = m11*y_view, so x_view = ndc.x*w/m00.
//
// z_ndc is what the depth buffer already holds. D3D11 window depth is the NDC z
// with no range remap, so it is used as-is -- NOT as a [-1,1] value needing a
// 2d-1 conversion. The near plane settles which convention the game uses: with
// m22=-1.000013, m23=-0.100001, z_view(depth=0) = -m23/m22 = -0.1000003, which is
// the projection's own near plane. The 2d-1 variant maps depth=0 to -0.05, i.e. in
// *front* of the near plane, so it cannot be right. Both conventions agree at
// depth=1, which is why the far plane cannot distinguish them.
float3 ReconstructView(float2 uv, float depth)
{
    float ndcX = uv.x * 2.0 - 1.0;
    float ndcY = 1.0 - uv.y * 2.0;
    // The depth buffer holds NDC z directly in D3D11; no [0,1] -> [-1,1] remap.
    float zNdc = depth;
    float m22 = gProjCur.z;
    float zView = -gProjCur.w / (zNdc + m22);
    // Behind the camera, or exactly on the far plane (zNdc + m22 -> 0): the caller's
    // off-screen handling neutralises whatever comes out.
    float w = -zView;
    // The projection that rendered this frame carries a sub-pixel offset, so the NDC
    // recovered from depth is offset by that same amount: clip.x/w = m00*x_view/w + Jx.
    // Removing it here is what makes the unprojection invert the jitter instead of
    // folding it into the view position. Left in, every reprojected pixel sits off by
    // the jitter, which for a half-pixel offset is a whole texel of smear -- and the
    // error grows with the jitter, so it would defeat the very thing TAA is for.
    // gJitterCur arrives in pixels; gInvRes turns that into the NDC units ndcX is in.
    float jxNdc = gJitterCur.x * gInvRes.x * 2.0;
    float jyNdc = gJitterCur.y * gInvRes.y * 2.0;
    float xView = (ndcX - jxNdc) * w / gProjCur.x;
    float yView = (ndcY - jyNdc) * w / gProjCur.y;
    return float3(xView, yView, zView);
}

float2 ProjectToPrevUv(float2 uv, float depth)
{
    float3 view = ReconstructView(uv, depth);
    float4 world = mul(gInvViewCur, float4(view, 1.0));
    float4 prevClip = mul(gViewProjPrev, world);
    // Plain perspective divide. Points that land behind the previous camera
    // (w <= 0) produce garbage uv, which the point-clamp sampler and the
    // 3x3 clamp then neutralise -- same as any other off-screen reprojection.
    float w = abs(prevClip.w) < 1e-6 ? 1e-6 : prevClip.w;
    float2 ndc = prevClip.xy / w;
    return float2((ndc.x + 1.0) * 0.5, (1.0 - ndc.y) * 0.5);
}

float4 MainPS(VSOut i) : SV_Target
{
    const float2 uv = i.uv;
    float4 cur = gCurTex.Sample(gPointClamp, uv);

#if DEPTH_REJECTION == 1
    float depth = gDepthTex.Sample(gPointClamp, uv).r;
#else
    float depth = 1.0;
#endif

    // --- Reproject current pixel into the previous frame -------------------
    float2 prevUv;
#if DEPTH_REJECTION == 1
    if (gResolve.w > 0.5)
    {
        prevUv = ProjectToPrevUv(uv, depth);
    }
    else
#endif
    {
        // Jitter-only fallback: no depth available, so assume a static camera
        // offset. Correct for pure camera jitter, wrong for parallax.
        prevUv = uv + TAA_JITTER_DELTA_IN_UV(gJitterCur.xy, gJitterPrev.xy);
    }

    // --- History rejection -------------------------------------------------
    bool reject = false;
#if DEPTH_REJECTION == 1
    if (gResolve.w > 0.5 && depth < 1.0)
    {
        float prevDepth = gDepthTex.Sample(gPointClamp, prevUv).r;
        if (prevDepth < 1.0)
        {
            // Relative, not absolute: depth is non-linear so a fixed epsilon
            // would over-reject near the camera and under-reject far away.
            float rel = abs(prevDepth - depth) / max(depth, 1e-6);
            reject = rel > gResolve.y;
        }
    }
#endif

    float3 rgb;
    if (reject)
    {
        // New surface behind an old one: take the current frame verbatim.
        rgb = cur.rgb;
    }
    else
    {
        float4 hist = gHistTex.Sample(gPointClamp, prevUv);

        // 3x3 axis-aligned bounding box of the current frame's neighbourhood.
        // Clamping the reprojected history into it is what removes ghosting:
        // a stale color can never contribute outside the range of colors that
        // actually exist here now.
        float3 mn = float3(1e20, 1e20, 1e20);
        float3 mx = float3(-1e20, -1e20, -1e20);
        [unroll]
        for (int dy = -1; dy <= 1; ++dy)
        {
            [unroll]
            for (int dx = -1; dx <= 1; ++dx)
            {
                float3 c = gCurTex.Sample(gPointClamp, uv + float2(dx, dy) * gInvRes.xy).rgb;
                mn = min(mn, c);
                mx = max(mx, c);
            }
        }

        float3 clampedHist = clamp(hist.rgb, mn, mx);
        rgb = lerp(cur.rgb, clampedHist, gResolve.x);
    }

    return float4(rgb, cur.a);
}