// ---------------------------------------------------------------------------
// taa_resolve.hlsl -- temporal resolve pass for the Far Cry 3 TAA mod.
//
// Real temporal AA: reprojects the previous frame's color into the current view
// with the actual view/projection matrices (parallax handled by geometry, not
// screen-space blur), clamps reprojected history against a 3x3 neighbourhood of
// the current frame to kill ghosting, rejects history across depth
// discontinuities, then averages current + history.
//
// Camera reprojection cannot compensate for object motion, and FC3 renders no
// velocity buffer (docs/MOTION_VECTOR.md §1), so the motion-vector stage below
// estimates object screen motion by searching the history frame; opt-in via
// FC3_TAA_MOTIONVEC. The ClassifyReason depth-discontinuity test is not yet
// temporal (gDepthTex is the *current* frame's depth); the motion-grid path is,
// via the ring's own previous-depth textures (gDepthRing0..2).
//
// Sub-pixel jitter is injected into the projection upstream (stage 2b); this
// pass receives the offsets via gJitterCur / gJitterPrev.
//
// Built at build time by build.rs (tools/shaderc) via D3DCompile from
// d3dcompiler_47.dll into .cso blobs embedded with include_bytes!, so the game
// never loads the D3D compiler at runtime.
//
// Compile-time permutation:
//   DEPTH_REJECTION=1  (default) full 3D reprojection + depth rejection; needs
//                      gDepthTex (t2) as an SRV-readable view of the depth buffer.
//   DEPTH_REJECTION=0  jitter-only 2D reprojection, no depth reads; t2 is not
//                      declared, so the proxy must not bind it.
// ---------------------------------------------------------------------------

#define TAA_JITTER_DELTA_IN_UV(jcur, jprev) ((jprev - jcur) * gInvRes.xy)

cbuffer TaaParams : register(b0)
{
    // World space <- view space, current frame. Row-major D3D style (mul(matrix,
    // vector) is row-vector times matrix, so the proxy transposes on upload).
    //
    // This is inv(V), NOT inv(VP): cond(VP) is ~4.4e7 for this camera (zn=0.1,
    // zf~7993), so a float32 inv(VP) leaves ~0.26 residual even computed in
    // float64. inv(V) has unit rotation and bounded translation; the projection
    // is applied separately below.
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
    // z = depth debug mode.
    // w = 1.0 to enable the depth-based reprojection/rejection path.
    float4 gResolve;

    // xy = 1.0 / render target width, 1.0 / render target height.
    // z = distance displayed as white in the linearised depth view.
    // w = foreground mask cutoff in world units, or zero to disable the trial.
    float4 gInvRes;

    // World -> clip of the history frames k-1, k-2, k-3 (index 0,1,2), transposed on
    // upload like gViewProjPrev. Used only by the motion-correct cyclic accumulation
    // (gCyclic.x) to align each ring slot to the current frame; identity until the
    // proxy fills them, so an unset slot is inert rather than wrong.
    float4x4 gViewProjM2[3];

    // x = 1 enables the cyclic accumulation (box average over one jitter cycle, each
    // history slot reprojected); y = fixed grid; z = motion grid; w = static edge trial.
    float4 gCyclic;
    // xyz = older cameras stationary relative to current; w = two stationary cycles ready.
    float4 gMotionStatic;
    // SKYGEOM override. x > 0.5 lets a current sky pixel sample past geometry.
    float4 gSky;
    // Motion-vector stage. x = enable, y = search radius in pixels, z = depth cost
    // weight, w = colour cost weight. See docs/MOTION_VECTOR.md.
    float4 gMotionVec;
    // Pre/post draw texture-array offsets for this frame and its three predecessors.
    float4 gSightSlices;
    // x = force-accept diagnostic (§14), y = experimental motion edge coverage.
    float4 gDiag;
};

Texture2D gCurTex : register(t0);
Texture2D gHistTex : register(t1);
#if DEPTH_REJECTION == 1
bool AcceptSkyHistory(float previousDepth)
{
    return previousDepth >= 1.0 || gSky.x > 0.5;
}

bool IsMaskedForeground(float depth)
{
    float distance = gProjCur.w / (depth + gProjCur.z);
    return depth < 1.0 && distance > 0.0 && distance < gInvRes.w;
}

Texture2D gDepthTex : register(t2);
#endif
// Motion-correct cyclic ring: raw frames k-1/k-2/k-3 (gRing0..2). Bound whenever a
// path that samples them can run -- cyclic accumulation (gCyclic.x) or the motion
// grid (gCyclic.z via ResolveMotionGrid) -- with depth reprojection on; see
// bind_resolve_srvs in src/taa.rs. Unbound slots are inert otherwise.
// Separate textures (not an array) so every sample uses a literal resource index;
// FXC rejects a loop-variable index here.
Texture2D gRing0 : register(t3);
Texture2D gRing1 : register(t4);
Texture2D gRing2 : register(t5);
#if DEPTH_REJECTION == 1
Texture2D gDepthRing0 : register(t6);
Texture2D gDepthRing1 : register(t7);
Texture2D gDepthRing2 : register(t8);
Texture2D gPreviousPhase0 : register(t9);
Texture2D gPreviousPhase1 : register(t10);
Texture2D gPreviousPhase2 : register(t11);
Texture2D gPreviousPhase3 : register(t12);

#if defined(FOLIAGE_VECTORS)
Texture2D<float4> gFoliageNow : register(t14);
Texture2D<float4> gFoliageBefore : register(t15);
Texture2D<float> gFoliagePreviousDepth : register(t16);

bool FoliageVisible(float foliageDepth, float sceneDepth)
{
    return foliageDepth > 0.0 && foliageDepth < 1.0 && sceneDepth > 0.0 && sceneDepth < 1.0
        && abs(foliageDepth - sceneDepth) <= 0.00002;
}

// Validate freshly projected coordinates against previous resolved-frame
// ownership and depth, per bilinear tap, before sampling temporal color.
bool FoliageHistory(float2 uv, float expectedDepth, out float3 history)
{
    history = 0.0;
    if (!(expectedDepth > 0.0 && expectedDepth < 1.0) || any(uv < 0.0) || any(uv >= 1.0) || !all(isfinite(uv)))
        return false;
    int2 size = int2(round(1.0 / gInvRes.xy));
    float2 p = uv * size - 0.5;
    int2 base = int2(floor(p));
    float2 f = frac(p);
    float weight = 0.0;
    [unroll]
    for (int y = 0; y <= 1; ++y)
    {
        [unroll]
        for (int x = 0; x <= 1; ++x)
        {
            int2 tap = base + int2(x, y);
            if (any(tap < 0) || any(tap >= size)) continue;
            float sceneDepth = gFoliagePreviousDepth.Load(int3(tap, 0));
            float foliageDepth = gFoliageBefore.Load(int3(tap, 0)).z;
            if (!FoliageVisible(foliageDepth, sceneDepth) || abs(expectedDepth - sceneDepth) > 0.00008) continue;
            float w = (x == 0 ? 1.0 - f.x : f.x) * (y == 0 ? 1.0 - f.y : f.y);
            history += w * gHistTex.Load(int3(tap, 0)).rgb;
            weight += w;
        }
    }
    history /= max(weight, 1e-6);
    return weight >= 0.5;
}

bool PriorFoliageAt(float2 uv)
{
    if (!all(isfinite(uv)) || any(uv < 0.0) || any(uv >= 1.0)) return false;
    int2 size = int2(round(1.0 / gInvRes.xy));
    int2 base = int2(floor(uv * size - 0.5));
    [unroll]
    for (int y = 0; y <= 1; ++y)
    {
        [unroll]
        for (int x = 0; x <= 1; ++x)
        {
            int2 tap = clamp(base + int2(x, y), int2(0, 0), size - 1);
            if (FoliageVisible(gFoliageBefore.Load(int3(tap, 0)).z, gFoliagePreviousDepth.Load(int3(tap, 0)))) return true;
        }
    }
    return false;
}
#endif

#if defined(SIGHT_PROBE)
Texture2DArray<float4> gSightContribution : register(t13);
#endif

#if defined(OBJECT_VECTORS)
Texture2D<float4> gObjectNow : register(t14);
Texture2D<float4> gObjectBefore0 : register(t15);
Texture2D<float4> gObjectBefore1 : register(t16);
Texture2D<float4> gObjectBefore2 : register(t17);

bool VisibleObject(float4 packed, float sceneDepth)
{
    return packed.w != 0.0 && sceneDepth >= 0.0 && sceneDepth < 1.0 && abs(packed.z - sceneDepth) <= 0.002;
}
#endif

bool ObjectHistoryAt(int2 pixel, uint age, float depth)
{
#if defined(OBJECT_VECTORS)
    float4 packed;
    if (age == 1u) packed = gObjectBefore0.Load(int3(pixel, 0));
    else if (age == 2u) packed = gObjectBefore1.Load(int3(pixel, 0));
    else packed = gObjectBefore2.Load(int3(pixel, 0));
    return VisibleObject(packed, depth);
#else
    return false;
#endif
}

bool SightAt(int2 pixel, uint age)
{
#if defined(SIGHT_PROBE)
    int slice = int(gSightSlices[age]);
    if (slice >= 0)
    {
        float3 before = gSightContribution.Load(int4(pixel, slice, 0)).rgb;
        float3 after = gSightContribution.Load(int4(pixel, slice + 1, 0)).rgb;
        return all(isfinite(before)) && all(isfinite(after)) && any(abs(after - before) > 0.0001);
    }
#endif
    return false;
}
#endif

// Point: current frame, depth, and the 3x3 neighbourhood gather.
SamplerState gPointClamp : register(s0);
// Linear: history only. The sub-pixel jitter offsets (rook 2x2 at +-0.25 px, or
// Halton(2,3)) are below one texel; point-sampling would round every sample to a
// single texel and discard the sub-pixel information the jitter collects.
SamplerState gLinearClamp : register(s1);

struct VSOut
{
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
};

// Oversized triangle covering the whole viewport: (-1,-1) (3,-1) (-1,3). Its
// hypotenuse runs along x+y=2 and passes exactly through the opposite NDC corner
// (1,1), so all of [-1,1]^2 is covered. Culling is disabled by the proxy, so
// winding order is irrelevant; no vertex buffer, Draw(3).
VSOut MainVS(uint vid : SV_VertexID)
{
    VSOut o;
    float2 clip = float2(vid == 1 ? 3.0 : -1.0, vid == 2 ? 3.0 : -1.0);
    o.pos = float4(clip, 0.0, 1.0);
    // Normalised screen coordinate: uv (0,0) top-left .. (1,1) bottom-right;
    // affine in clip space, extrapolating beyond [0,1] off-screen but landing
    // exactly on 0..1 across the visible square.
    o.uv = float2((clip.x + 1.0) * 0.5, (1.0 - clip.y) * 0.5);
    return o;
}

// Reconstruct the current fragment's view-space position from screen uv and depth.
//
// A clip vector must carry its own w; pushing (ndcX, ndcY, depth, 1.0) through
// inv(VP) is only correct at w = 1. With clip = P * view and P's last row
// (0,0,-1,0): clip.w = -z_view and z_ndc = (m22*z_view + m23)/(-z_view), so
//     z_view = -m23 / (z_ndc + m22),  w = -z_view,  x_view = ndc.x*w/m00 (likewise y/m11).
//
// z_ndc is what the depth buffer holds. D3D11 window depth is NDC z with no range
// remap, so it is used as-is -- NOT as a [-1,1] value needing 2d-1. The near plane
// settles it: with m22=-1.000013, m23=-0.100001, depth=0 gives z_view=-0.1000003,
// the projection's own near plane; the 2d-1 variant maps depth=0 in *front* of the
// near plane. Both conventions agree at depth=1, so the far plane cannot tell them
// apart.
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
    // The frame's projection carries a sub-pixel offset, so NDC recovered from depth
    // is offset by it too (clip.x/w = m00*x_view/w + Jx). Removing it here is what
    // makes the unprojection invert the jitter; left in, every reprojected pixel sits
    // off by the jitter -- a whole texel of smear at a half-pixel offset. gJitterCur
    // arrives in pixels; gInvRes converts to NDC units.
    float jxNdc = gJitterCur.x * gInvRes.x * 2.0;
    float jyNdc = gJitterCur.y * gInvRes.y * 2.0;
    float xView = (ndcX - jxNdc) * w / gProjCur.x;
    float yView = (ndcY - jyNdc) * w / gProjCur.y;
    return float3(xView, yView, zView);
}

// Reprojection outcome codes. One per early return, in check order, so a pixel is
// classified by its FIRST rejection reason: buckets are mutually exclusive and sum
// to the pixel count, letting a run say *where* samples disappear, not just how many.
#define R_ACCEPT  0u
#define R_SKY     1u  // depth >= 1 and no depth texture to reproject the direction with
#define R_RECON   2u  // depth + m22 == 0, or a non-finite view position
#define R_PREVW   3u  // prevClip.w <= 1e-5: behind the previous camera
#define R_OOB     4u  // reprojected uv outside the previous frame
#define R_PREVSKY 5u  // history sample is itself sky -- NOT a rejection
#define R_DEPTH   6u  // relative depth mismatch above gResolve.y
// Sky is no longer a rejection: a sky pixel is reprojected as a direction rather than
// a position (ReprojectSky). These two split the old R_SKY bucket so the histogram keeps
// sky separable from both the accepted population and the geometry rejections.
#define R_SKYDIR  7u  // sky direction lands on sky -- accumulates, NOT a rejection
#define R_SKYHIT  8u  // sky direction lands on geometry: something moved out from behind it

// Guarded rather than merely unreferenced in the nodepth permutation: the body reads
// gDepthTex, which that permutation does not declare, so an unguarded definition fails
// to compile even though ClassifyReason never calls it there.
#if DEPTH_REJECTION == 1
// Reproject a SKY pixel, which has no depth and therefore no position to move.
//
// A position carries w=1 so translations apply; a direction carries w=0 so only
// rotation survives -- what sky needs (infinitely far: camera motion shifts its rays
// by rotation alone). Reprojecting a sky *position* puts it on the far plane (~7692
// units out) and translation drags it across the screen -- the canopy-against-sky
// smear the old code avoided by rejecting sky.
//
// Direction construction: scale-invariant, so pick w=1, z_view=-1; normalisation
// removes the rest. For depth==1 this is the far-plane ray, so both paths agree.
// Jitter is removed from the current NDC as in ReconstructView; the previous side
// needs no correction (gViewProjPrev already carries the previous offset, so
// gJitterPrev stays zero).
uint ReprojectSky(float2 uv, out float2 prevUv)
{
    prevUv = uv;
    float jxNdc = gJitterCur.x * gInvRes.x * 2.0;
    float jyNdc = gJitterCur.y * gInvRes.y * 2.0;
    float3 dirView = float3((uv.x * 2.0 - 1.0 - jxNdc) / gProjCur.x,
                            (1.0 - uv.y * 2.0 - jyNdc) / gProjCur.y,
                            -1.0);
    if (!all(isfinite(dirView)))
    {
        return R_RECON;
    }
    // w = 0 on both transforms: this is a direction, not a point.
    float3 dirN = normalize(dirView);
    float4 dirWorld = mul(gInvViewCur, float4(dirN.x, dirN.y, dirN.z, 0.0));
    float4 prevClip = mul(gViewProjPrev, dirWorld);
    // prevClip.w = -z_prev_view; w <= 0 means the ray points behind the previous camera.
    if (prevClip.w <= 1e-5)
    {
        return R_PREVW;
    }
    float2 ndc = prevClip.xy / prevClip.w;
    prevUv = float2((ndc.x + 1.0) * 0.5, (1.0 - ndc.y) * 0.5);
    if (!(all(prevUv >= 0.0) && all(prevUv <= 1.0)))
    {
        return R_OOB;
    }
    // Sky onto sky is the case worth accumulating: the ray still misses everything and
    // sky is static in world space. If it lands on geometry, something moved out from
    // behind this ray and the history colour is stale -- gSky.x toggles that rejection
    // (on: tap taken anyway, pixel reported as accepted sky so the mode-5 map matches
    // the resolve's decision).
    float prevDepth = gDepthTex.Sample(gPointClamp, prevUv).r;
    return AcceptSkyHistory(prevDepth) ? R_SKYDIR : R_SKYHIT;
}
#endif

// Reproject this pixel into the previous frame and report why it did or did not work.
// prevUv is left at uv on failure so the caller can fall back to the current frame.
// Returning a reason rather than a clamped uv is the point: the old version clamped
// |w| and divided regardless, letting the clamp sampler hand back a border texel as if
// it were history -- unrelated colour fed in as valid, producing hard-edged patches.
#if DEPTH_REJECTION == 1
uint ClassifyReason(float2 uv, float depth, out float2 prevUv)
{
    prevUv = uv;
    // Sky / cleared depth. Reprojected as a direction, not a position: see ReprojectSky.
    // (Returning R_SKY unconditionally used to throw away every sky pixel.)
    if (depth >= 1.0)
    {
#if DEPTH_REJECTION == 1
        return ReprojectSky(uv, prevUv);
#else
        // No depth texture in this permutation: nothing to reproject the direction
        // against, so reject rather than blend an unvalidatable history sample.
        return R_SKY;
#endif
    }
    // Explicit reconstruction guard: ReconstructView divides by (depth + m22); at that
    // zero everything downstream is NaN. The w/bounds checks below happen to catch it,
    // so this changes no outcome -- it only names the cause.
    if (depth + gProjCur.z == 0.0)
    {
        return R_RECON;
    }
    float3 view = ReconstructView(uv, depth);
    if (!all(isfinite(view)))
    {
        return R_RECON;
    }
    float4 world = mul(gInvViewCur, float4(view, 1.0));
    float4 prevClip = mul(gViewProjPrev, world);
    // Behind the previous camera: no projection exists.
    if (prevClip.w <= 1e-5)
    {
        return R_PREVW;
    }
    float2 ndc = prevClip.xy / prevClip.w;
    prevUv = float2((ndc.x + 1.0) * 0.5, (1.0 - ndc.y) * 0.5);
    // Outside the previous frame there is no history; clamping would sample the border.
    if (!(all(prevUv >= 0.0) && all(prevUv <= 1.0)))
    {
        return R_OOB;
    }
    // Depth-discontinuity test. Caveat: gDepthTex is the *current* frame's depth, so
    // prevDepth is current depth at a displaced uv -- a local depth-gradient test, not
    // a true current-vs-history comparison. Real temporal rejection needs a
    // previous-depth buffer ping-ponged alongside the colour history.
    float prevDepth = gDepthTex.Sample(gPointClamp, prevUv).r;
    if (prevDepth >= 1.0)
    {
        // History is sky. The original code did not reject it, so this bucket is
        // reported and accepted; changing that here would be a reprojection change
        // disguised as a measurement.
        return R_PREVSKY;
    }
    // Relative, not absolute: depth is non-linear so a fixed epsilon would over-reject
    // near the camera and under-reject far away.
    float rel = abs(prevDepth - depth) / max(depth, 1e-6);
    return (rel > gResolve.y) ? R_DEPTH : R_ACCEPT;
}

// Colour for each reason, read back and counted byte-exactly by the proxy. Pure
// primaries at full 255 so 8-bit readback cannot round two reasons together, alpha
// pinned to 1.0. Sky is black, which is also what an undrawn render target looks
// like -- the decoder reports unmatched pixels separately, and an all-zero histogram
// reads as "the draw did not run" rather than "everything is sky".
float4 ReasonColor(uint reason)
{
    switch (reason)
    {
        case R_SKY:     return float4(0.000, 0.000, 0.000, 1.0); // black
        case R_RECON:   return float4(1.000, 0.000, 1.000, 1.0); // magenta
        case R_PREVW:   return float4(1.000, 0.000, 0.000, 1.0); // red
        case R_OOB:     return float4(0.000, 0.000, 1.000, 1.0); // blue
        case R_PREVSKY: return float4(0.000, 1.000, 1.000, 1.0); // cyan
        case R_DEPTH:   return float4(1.000, 1.000, 0.000, 1.0); // yellow
        case R_SKYDIR:  return float4(1.000, 1.000, 1.000, 1.0); // white = accepted sky
        // Orange at 0.4, not 0.5: 0.5*255 = 127.5 rounds ambiguously in 8-bit; 0.4
        // lands on exactly 102 so the proxy's decoder matches the byte exactly.
        case R_SKYHIT:  return float4(1.000, 0.400, 0.000, 1.0); // orange
        default:        return float4(0.000, 1.000, 0.000, 1.0); // green = accepted
    }
}
#endif

float3 SdrToLinear(float3 rgb)
{
    return lerp(rgb / 12.92, pow((rgb + 0.055) / 1.055, 2.4), step(0.04045, rgb));
}

float3 LinearToSdr(float3 rgb)
{
    return lerp(12.92 * rgb, 1.055 * pow(rgb, 1.0 / 2.4) - 0.055, step(0.0031308, rgb));
}

#if DEPTH_REJECTION == 1
// Reproject to the historical frame's stable grid; the jittered raw texels are samples
// of those footprints. Check each bilinear tap against its own frame's depth (view
// units) before it can contribute color. `motionPx` is the estimated object motion
// (see ObjectMotion) and `motionScale` the frame gap behind slot 0; together they shift
// the sample onto where the surface actually was, letting moving objects contribute
// history instead of being rejected at every tap.
void AddMotionHistory(Texture2D color, Texture2D depths, float4x4 vp, bool stationary,
                      uint age, int2 outputPixel, float4 world, float3 curLin, float2 motionPx,
                      float motionScale, inout float3 sum,
                      inout float weight, inout float rejected, inout uint historyMask)
{
    float4 clip = mul(vp, world);
    if (clip.w <= 1e-5 || !all(isfinite(clip)))
        return;
    float2 ndc = clip.xy / clip.w;
    float2 uv = float2(.5 + .5 * ndc.x, .5 - .5 * ndc.y);
    if (!stationary && (any(uv < 0.0) || any(uv > 1.0)))
        return;
    float2 size = rcp(gInvRes.xy);
    float2 samplePixel = (stationary ? float2(outputPixel) : uv * size - 0.5)
                       + motionPx * motionScale;
    int2 base = int2(floor(samplePixel));
    float2 fracPixel = frac(samplePixel);
    [unroll]
    for (int y = 0; y < 2; ++y)
    {
        [unroll]
        for (int x = 0; x < 2; ++x)
        {
            int2 pixel = base + int2(x, y);
            float tap = (x == 0 ? 1.0 - fracPixel.x : fracPixel.x)
                      * (y == 0 ? 1.0 - fracPixel.y : fracPixel.y);
            if (tap > 0.0 && all(pixel >= 0) && all(pixel < int2(size + 0.5)))
            {
                float oldDepth = depths.Load(int3(pixel, 0)).r;
                float distance = gProjCur.w / (oldDepth + gProjCur.z);
                bool masked = IsMaskedForeground(oldDepth);
                if (!masked && oldDepth < 1.0 && distance > 0.0 &&
                    abs(distance - clip.w) <= max(0.025, 0.02 * clip.w))
                {
                    if (SightAt(pixel, age) || ObjectHistoryAt(pixel, age, oldDepth))
                    {
                        historyMask |= 1024u;
                        rejected += tap;
                        continue;
                    }
                    // Color confidence: stale color under valid depth (weapon poses,
                    // lighting changes) loses weight; agreeing taps keep full weight.
                    float3 tapLin = SdrToLinear(color.Load(int3(pixel, 0)).rgb);
                    float3 diff = abs(tapLin - curLin);
                    float conf = saturate(1.0 - max(max(diff.r, diff.g), diff.b) * 2.0);
                    sum += tap * conf * tapLin;
                    weight += tap * conf;
                }
                else
                {
                    rejected += tap;
                    historyMask |= masked ? 32 : 0;
                }
            }
        }
    }
}

// Sky reprojected into one motion-grid ring slot. Sky carries no depth, so it is
// reprojected as a direction (w=0 on both transforms: rotation only, no translation).
// A tap is taken only where that slot's depth still reads as sky -- the ray still
// misses everything there, so the colour is the same sky. A tap landing on geometry is
// stale history; gSky.x > 0.5 accepts those taps too (smearing risk, runtime toggle).
void SkyTap(Texture2D color, Texture2D depths, float4x4 vp, float2 uv, uint age,
            inout float3 sum, inout float weight, inout uint historyMask)
{
    float jxNdc = gJitterCur.x * gInvRes.x * 2.0;
    float jyNdc = gJitterCur.y * gInvRes.y * 2.0;
    float3 dirView = float3((uv.x * 2.0 - 1.0 - jxNdc) / gProjCur.x,
                            (1.0 - uv.y * 2.0 - jyNdc) / gProjCur.y,
                            -1.0);
    if (!all(isfinite(dirView)))
        return;
    float4 clip = mul(vp, mul(gInvViewCur, float4(normalize(dirView), 0.0)));
    if (clip.w <= 1e-5 || !all(isfinite(clip)))
        return;
    float2 size = rcp(gInvRes.xy);
    float2 tapUv = float2((clip.x / clip.w + 1.0) * 0.5, (1.0 - clip.y / clip.w) * 0.5);
    if (any(tapUv < 0.0) || any(tapUv > 1.0))
        return;
    int2 px = int2(floor(tapUv * size));
    if (any(px < 0) || any(px >= int2(size + 0.5)))
        return;
    if (AcceptSkyHistory(depths.Load(int3(px, 0)).r))
    {
        if (SightAt(px, age))
        {
            historyMask |= 1024u;
            return;
        }
        sum += SdrToLinear(color.Load(int3(px, 0)).rgb);
        weight += 1.0;
    }
}

// ---------------------------------------------------------------------------
// Motion vectors (estimated, not read from the engine)
// ---------------------------------------------------------------------------
// FC3 renders no velocity buffer; its only previous-frame data is the motion-blur
// post FX's PreviousViewMatrix / PreviousViewProjectionMatrix, which reconstruct
// velocity from depth -- camera motion only, no object motion (docs/MOTION_VECTOR.md
// §1). So this stage estimates object screen motion instead: when the surface itself
// moved (foliage, a fan blade, an animal), camera-only reprojection lands on a
// different surface and the depth check rejects the tap. Search a window around the
// camera-only position for the history texel whose depth and colour best match, and
// return the offset from that position -- the object's own motion, in pixels.
//
// The estimate is made once against ring slot 0 and scaled by the frame gap for older
// slots: exact for constant object velocity, approximate otherwise; the camera part of
// the displacement is handled exactly by each slot's own view-projection.

// Cost of one candidate texel. Depth error is relative (depth is non-linear, so an
// absolute epsilon would over-reject near and under-reject far); colour error is the
// largest linear-light channel difference.
float MotionCost(float3 candLin, float distCand, float distCur, float3 curLin)
{
    float relDepth = abs(distCand - distCur) / max(distCur, 1e-3);
    float3 diff = abs(candLin - curLin);
    return relDepth * gMotionVec.z + max(max(diff.r, diff.g), diff.b) * gMotionVec.w;
}

bool MotionDepthMatches(float depth, float expected, out float distance)
{
    distance = gProjCur.w / (depth + gProjCur.z);
    return depth < 1.0 && !IsMaskedForeground(depth) && distance > 0.0 &&
        abs(distance - expected) <= max(0.025, 0.02 * expected);
}

// Search a (2r+1)^2 window of one history frame centred on `centerPx` (texel-center
// coordinates) and return the winning offset from that centre, in pixels. The centre is
// itself a candidate, so a direct tap that already matches best returns zero.
float2 SearchMotion(float2 centerPx, int2 base, float expectedDepth, float3 curLin,
                    Texture2D color, Texture2D depths, float radius, float directCost)
{
    float2 size = rcp(gInvRes.xy);
    int rad = int(radius);
    float best = min(directCost - 0.02, 0.075);
    float2 bestOff = float2(0.0, 0.0);
    for (int dy = -rad; dy <= rad; ++dy)
    {
        for (int dx = -rad; dx <= rad; ++dx)
        {
            int2 px = base + int2(dx, dy);
            if (any(px < 0) || any(px >= int2(size + 0.5)))
            {
                continue;
            }
            float distance;
            if (!MotionDepthMatches(depths.Load(int3(px, 0)).r, expectedDepth, distance))
            {
                continue;
            }
            float3 cand = SdrToLinear(color.Load(int3(px, 0)).rgb);
            float2 offset = float2(px) - centerPx;
            float cost = MotionCost(cand, distance, expectedDepth, curLin) + 0.004 * length(offset);
            if (cost < best)
            {
                best = cost;
                bestOff = offset;
            }
        }
    }
    return bestOff;
}

// Object motion for the pixel at world position `world`, in pixels relative to the
// camera-only reprojection of ring slot 0. Keep the direct sample if depth and color
// agree, or if the search finds no reliable match.
float2 ObjectMotion(float4 world, float3 curLin, out bool searched)
{
    searched = false;
    if (gMotionVec.x < 0.5)
    {
        return float2(0.0, 0.0);
    }
    float4 clip = mul(gViewProjM2[0], world);
    if (clip.w <= 1e-5 || !all(isfinite(clip)))
    {
        return float2(0.0, 0.0);
    }
    float2 size = rcp(gInvRes.xy);
    float2 uv = float2(.5 + .5 * clip.x / clip.w, .5 - .5 * clip.y / clip.w);
    if (any(uv < 0.0) || any(uv > 1.0))
    {
        return float2(0.0, 0.0);
    }
    float2 centerPx = uv * size - 0.5;
    int2 px = int2(floor(centerPx + 0.5));
    if (any(px < 0) || any(px >= int2(size + 0.5)))
    {
        return float2(0.0, 0.0);
    }
    float directCost = 1e20;
    float directDepth;
    if (MotionDepthMatches(gDepthRing0.Load(int3(px, 0)).r, clip.w, directDepth))
    {
        float3 direct = SdrToLinear(gRing0.Load(int3(px, 0)).rgb);
        directCost = MotionCost(direct, directDepth, clip.w, curLin);
        if (directCost <= 0.055)
        {
            return float2(0.0, 0.0);
        }
    }
    searched = true;
    return SearchMotion(centerPx, px, clip.w, curLin, gRing0, gDepthRing0, gMotionVec.y, directCost);
}

#if defined(OBJECT_VECTORS)
float4 ResolveObject(int2 pixel, float4 cur, float4 velocity, out float historyWeight, out uint reason)
{
    historyWeight = 0.0;
    reason = 5u;
    if (velocity.w <= 0.0 || !all(isfinite(velocity))) return cur;
    float2 size = rcp(gInvRes.xy);
    float2 previous = float2(pixel) + velocity.xy * size;
    if (any(previous < -1.0) || any(previous >= size)) return cur;
    int2 base = int2(floor(previous));
    float2 fraction = frac(previous);
    float id = floor(velocity.w);
    float expectedDepth = (velocity.w - id) * 2.0;
    float weight = 0.0;
    float rejectedDepth = 0.0;
    float3 sum = 0.0;
    [unroll] for (int y = 0; y < 2; ++y)
    {
        [unroll] for (int x = 0; x < 2; ++x)
        {
            int2 tap = base + int2(x, y);
            if (any(tap < 0) || any(tap >= int2(size + 0.5))) continue;
            float depth = gDepthRing0.Load(int3(tap, 0)).r;
            float4 old = gObjectBefore0.Load(int3(tap, 0));
            float w = (x == 0 ? 1.0 - fraction.x : fraction.x) * (y == 0 ? 1.0 - fraction.y : fraction.y);
            if (floor(abs(old.w)) != id) continue;
            if (!VisibleObject(old, depth) || IsMaskedForeground(depth) || abs(old.z - expectedDepth) > 0.002)
            {
                rejectedDepth += w;
                continue;
            }
            sum += w * SdrToLinear(gRing0.Load(int3(tap, 0)).rgb);
            weight += w;
        }
    }
    if (weight < 0.8)
    {
        reason = weight + rejectedDepth >= 0.8 ? 6u : 7u;
        return cur;
    }
    reason = 8u;
    historyWeight = 1.0;
    return float4(saturate(LinearToSdr((SdrToLinear(cur.rgb) + sum / weight) * 0.5)), cur.a);
}
#endif

// Same-phase drift is a better motion discriminator than the contrast between
// different jitter phases. Give genuine coverage edges a larger noise budget,
// but only when BOTH cycles exhibit contrast, and fade rather than flip paths.
float PhaseRepeatConfidence(float3 c0, float3 c1, float3 c2, float3 c3,
                            float3 p0, float3 p1, float3 p2, float3 p3)
{
    float3 rangeNow = max(max(c0, c1), max(c2, c3)) - min(min(c0, c1), min(c2, c3));
    float3 rangeOld = max(max(p0, p1), max(p2, p3)) - min(min(p0, p1), min(p2, p3));
    float3 tolerance = clamp(min(rangeNow, rangeOld) * .25, 3.0 / 255.0,
                             (gCyclic.w > 0.5 ? 24.0 : 16.0) / 255.0);
    float3 error = max(max(abs(c0 - p0), abs(c1 - p1)), max(abs(c2 - p2), abs(c3 - p3)));
    float3 relative = error / tolerance;
    return 1.0 - smoothstep(1.0, 2.0, max(relative.r, max(relative.g, relative.b)));
}

float4 BlendStaticHistory(float3 motionColor, float3 staticColor, float confidence,
                          float alpha, inout float2 weights, inout uint historyMask)
{
    if (confidence > 0.0)
    {
        weights.x = lerp(weights.x, 3.0, confidence);
        weights.y *= 1.0 - confidence;
        historyMask |= 15u;
    }
    return float4(saturate(LinearToSdr(lerp(motionColor, staticColor, confidence))), alpha);
}

// Let history vote on coverage while keeping the color of the other surface
// from a current-frame texel. Skip samples where parallax separates the two
// projected positions or the depth matches neither of the current surfaces.
void VoteEdgeCoverage(Texture2D depths, float4x4 vp, uint age, float4 world,
                      float4 otherWorld, inout uint same, inout uint other)
{
    float4 clip = mul(vp, world);
    float4 opposite = mul(vp, otherWorld);
    if (min(clip.w, opposite.w) <= 1e-5 || !all(isfinite(clip)) || !all(isfinite(opposite)))
        return;
    float2 size = rcp(gInvRes.xy);
    float2 pos = float2(.5, .5) + float2(.5, -.5) * clip.xy / clip.w;
    float2 otherPos = float2(.5, .5) + float2(.5, -.5) * opposite.xy / opposite.w;
    if (any(abs(pos - otherPos) * size > .75) || any(pos < 0.0) || any(pos >= 1.0))
        return;
    int2 tap = int2(pos * size);
    float oldDepth = depths.Load(int3(tap, 0)).r;
    if (oldDepth >= 1.0 || IsMaskedForeground(oldDepth) || SightAt(tap, age) || ObjectHistoryAt(tap, age, oldDepth))
        return;
    float distance = gProjCur.w / (oldDepth + gProjCur.z);
    bool matchesSame = abs(distance - clip.w) <= max(.025, .02 * clip.w);
    bool matchesOther = abs(distance - opposite.w) <= max(.025, .02 * opposite.w);
    if (matchesSame != matchesOther)
    {
        same += matchesSame ? 1u : 0u;
        other += matchesOther ? 1u : 0u;
    }
}

float3 ResolveEdgeCoverage(float2 stableUv, int2 pixel, float4 world, float depth,
                           float3 current, float3 resolved, inout uint historyMask)
{
    const int2 neighbors[4] = { int2(-1, 0), int2(1, 0), int2(0, -1), int2(0, 1) };
    int2 size = int2(rcp(gInvRes.xy) + .5);
    float distance = gProjCur.w / (depth + gProjCur.z);
    float minGap = max(.12, distance * .08);
    float otherDepth = 1.0;
    float3 otherColor = current;
    float bestContrast = 10.0 / 255.0;
    [unroll]
    for (uint n = 0; n < 4; ++n)
    {
        int2 px = pixel + neighbors[n];
        if (any(px < 0) || any(px >= size))
            continue;
        float d = gDepthTex.Load(int3(px, 0)).r;
        float otherDistance = gProjCur.w / (d + gProjCur.z);
        if (d >= 1.0 || otherDistance <= 0.0 || abs(otherDistance - distance) < minGap ||
            IsMaskedForeground(d) || SightAt(px, 0))
            continue;
#if defined(OBJECT_VECTORS)
        if (VisibleObject(gObjectNow.Load(int3(px, 0)), d))
            continue;
#endif
        float3 color = gCurTex.Load(int3(px, 0)).rgb;
        float3 diff = abs(color - current);
        float contrast = max(diff.r, max(diff.g, diff.b));
        if (contrast > bestContrast)
        {
            bestContrast = contrast;
            otherDepth = d;
            otherColor = color;
        }
    }
    if (otherDepth >= 1.0)
        return resolved;
    float3 otherView = ReconstructView(stableUv, otherDepth);
    float4 otherWorld = mul(gInvViewCur, float4(otherView, 1.0));
    uint same = 0;
    uint other = 0;
    VoteEdgeCoverage(gDepthRing0, gViewProjM2[0], 1, world, otherWorld, same, other);
    VoteEdgeCoverage(gDepthRing1, gViewProjM2[1], 2, world, otherWorld, same, other);
    VoteEdgeCoverage(gDepthRing2, gViewProjM2[2], 3, world, otherWorld, same, other);
    // Require history to support both surfaces. An entirely different history
    // is more likely to be disocclusion than a partially covered pixel.
    if (same == 0 || other == 0)
        return resolved;
    historyMask |= 2048u;
    return lerp(resolved, SdrToLinear(otherColor), float(other) / float(1 + same + other));
}

#endif

// The second render target is bound only for the HUD's motion inspection.
#define MV_CAMERA 1u
#define MV_FOLIAGE 2u
#define MV_OBJECT 3u
#define MV_ESTIMATE 4u
#define MV_VIEWMODEL 5u
#define MV_FIXED 6u
#define MV_JITTER 7u
#define MV_MASKED 8u

struct MotionDebug
{
    float2 previousOffsetPx;
    uint source;
    bool valid;
    bool accepted;
    bool currentFoliage;
};

MotionDebug MotionSample(float2 offset, uint source, bool valid, bool accepted)
{
    MotionDebug motion;
    motion.previousOffsetPx = offset;
    motion.source = source;
    motion.valid = valid && all(isfinite(offset));
    motion.accepted = accepted;
    motion.currentFoliage = false;
    return motion;
}

float2 ClipToUv(float4 clip)
{
    return clip.xy / clip.w * float2(0.5, -0.5) + 0.5;
}

#if DEPTH_REJECTION == 1
float4 ResolveMotionGrid(VSOut i, float4 cur, float depth, out float2 weights, out uint historyMask,
                         out MotionDebug motion)
{
    motion = MotionSample(0.0, MV_CAMERA, false, false);
    weights = 0.0;
    historyMask = 0;
    int2 pixel = int2(i.pos.xy);
    if (SightAt(pixel, 0))
    {
        motion.source = MV_MASKED;
        historyMask = 512u;
        return cur;
    }
    if (IsMaskedForeground(depth))
    {
        motion.source = MV_MASKED;
        historyMask = 16;
        return cur;
    }
#if defined(OBJECT_VECTORS)
    float4 object = gObjectNow.Load(int3(pixel, 0));
    if (VisibleObject(object, depth))
    {
        float accepted;
        uint reason;
        float4 resolved = ResolveObject(pixel, cur, object, accepted, reason);
        motion = MotionSample(object.xy / gInvRes.xy, MV_OBJECT, object.w > 0.0, accepted > 0.0);
        weights.x = accepted;
        historyMask = accepted > 0.0 ? 1u : 0u;
        return resolved;
    }
#endif
    float3 staticColor = 0.0;
    float staticConfidence = 0.0;
    if (gMotionStatic.w > 0.5)
    {
        int3 texel = int3(pixel, 0);
        bool maskedHistory = gInvRes.w > 0.0 &&
            (IsMaskedForeground(gDepthRing0.Load(texel).r) ||
             IsMaskedForeground(gDepthRing1.Load(texel).r) ||
             IsMaskedForeground(gDepthRing2.Load(texel).r));
        bool rejectedHistory = SightAt(pixel, 1) || SightAt(pixel, 2) || SightAt(pixel, 3);
#if defined(OBJECT_VECTORS)
        rejectedHistory = rejectedHistory || ObjectHistoryAt(pixel, 1, gDepthRing0.Load(texel).r) ||
            ObjectHistoryAt(pixel, 2, gDepthRing1.Load(texel).r) || ObjectHistoryAt(pixel, 3, gDepthRing2.Load(texel).r);
#endif
        float3 a = gRing0.Load(texel).rgb;
        float3 b = gRing1.Load(texel).rgb;
        float3 c = gRing2.Load(texel).rgb;
        // Compare each phase with its own predecessor, not with its neighbors.
        // A roof/sky coverage change repeats. A passing object usually does not.
        float3 older0 = gPreviousPhase0.Load(texel).rgb;
        float3 older1 = gPreviousPhase1.Load(texel).rgb;
        float3 older2 = gPreviousPhase2.Load(texel).rgb;
        float3 older3 = gPreviousPhase3.Load(texel).rgb;
        // Force-accept (§14): with gDiag.x > 0.5 the per-pixel phase-repeat colour
        // comparison is bypassed so every pixel takes the four-tap average.
        if (!maskedHistory && !rejectedHistory)
        {
            staticConfidence = gDiag.x > 0.5 ? 1.0 :
                PhaseRepeatConfidence(cur.rgb, a, b, c, older0, older1, older2, older3);
            if (staticConfidence > 0.0)
                staticColor = (SdrToLinear(cur.rgb) + SdrToLinear(a) + SdrToLinear(b) + SdrToLinear(c)) * .25;
            if (staticConfidence >= 1.0)
            {
                motion = MotionSample(0.0, MV_FIXED, false, true);
                return BlendStaticHistory(staticColor, staticColor, 1.0, cur.a, weights, historyMask);
            }
        }
    }
    float3 curLin = SdrToLinear(cur.rgb);
    if (depth >= 1.0)
    {
        // Accumulate the slots that still read as sky (returning cur alone here used to
        // leave the sky un-averaged); with none landing on sky the average falls back to cur.
        float3 skySum = curLin;
        float skyWeight = 1.0;
        SkyTap(gRing0, gDepthRing0, gViewProjM2[0], i.uv, 1, skySum, skyWeight, historyMask);
        SkyTap(gRing1, gDepthRing1, gViewProjM2[1], i.uv, 2, skySum, skyWeight, historyMask);
        SkyTap(gRing2, gDepthRing2, gViewProjM2[2], i.uv, 3, skySum, skyWeight, historyMask);
        weights.x = skyWeight - 1.0;
        historyMask |= skyWeight > 1.0 ? 1u : 0u;
        if (gDiag.z > 0.5)
        {
            float2 jitter = gJitterCur.xy * gInvRes.xy * 2.0;
            float3 ray = float3((i.uv.x * 2.0 - 1.0 - jitter.x) / gProjCur.x,
                                (1.0 - i.uv.y * 2.0 - jitter.y) / gProjCur.y, -1.0);
            float4 clip = mul(gViewProjM2[0], mul(gInvViewCur, float4(normalize(ray), 0.0)));
            motion = MotionSample((ClipToUv(clip) - i.uv) / gInvRes.xy, MV_CAMERA,
                                  clip.w > 1e-5 && all(isfinite(clip)), skyWeight > 1.0 || staticConfidence > 0.0);
        }
        return BlendStaticHistory(skySum / skyWeight, staticColor, staticConfidence, cur.a, weights, historyMask);
    }
    float2 screenJitter = float2(gJitterCur.x, -gJitterCur.y) * gInvRes.xy;
    float3 view = ReconstructView(i.uv + screenJitter, depth);
    if (!all(isfinite(view)) || view.z >= 0.0)
        return staticConfidence > 0.0 ? BlendStaticHistory(curLin, staticColor, staticConfidence, cur.a, weights, historyMask) : cur;
    float4 world = mul(gInvViewCur, float4(view, 1.0));
    float3 sum = curLin;
    float weight = 1.0;
    float rejected = 0.0;
    // Estimated once against the most recent history frame, scaled by each slot's frame
    // gap. Zero when the stage is off or the direct tap matches: an unchanged scene pays
    // one depth load and no search.
    bool searched;
    float2 motionPx = ObjectMotion(world, curLin, searched);
    historyMask |= searched ? 128u : 0u;
    historyMask |= any(motionPx != 0.0) ? 256u : 0u;
    AddMotionHistory(gRing0, gDepthRing0, gViewProjM2[0], gMotionStatic.x > 0.5, 1, pixel, world, curLin, motionPx, 1.0, sum, weight, rejected, historyMask);
    historyMask |= weight > 1.0 ? 1 : 0;
    float lastWeight = weight;
    AddMotionHistory(gRing1, gDepthRing1, gViewProjM2[1], gMotionStatic.y > 0.5, 2, pixel, world, curLin, motionPx, 2.0, sum, weight, rejected, historyMask);
    historyMask |= weight > lastWeight ? 2 : 0;
    lastWeight = weight;
    AddMotionHistory(gRing2, gDepthRing2, gViewProjM2[2], gMotionStatic.z > 0.5, 3, pixel, world, curLin, motionPx, 3.0, sum, weight, rejected, historyMask);
    historyMask |= weight > lastWeight ? 4 : 0;
    weights = float2(weight - 1.0, rejected);
    if (gDiag.z > 0.5)
    {
        bool estimated = any(motionPx != 0.0);
        float4 clip = mul(gViewProjM2[0], world);
        float2 offset = gMotionStatic.x > 0.5 ? 0.0 : (ClipToUv(clip) - i.uv) / gInvRes.xy;
        motion = MotionSample(offset + motionPx, estimated ? MV_ESTIMATE : MV_CAMERA,
                              clip.w > 1e-5 && all(isfinite(clip)), weight > 1.0 || staticConfidence > 0.0);
    }
    float3 motionColor = sum / weight;
    if (gDiag.y > 0.5 && gMotionStatic.w <= 0.5 && any(gMotionStatic.xyz < 0.5) && weight > 1.0)
    {
        motionColor = ResolveEdgeCoverage(i.uv + screenJitter, pixel, world, depth, cur.rgb, motionColor, historyMask);
    }
    return weight > 1.0 || staticConfidence > 0.0
        ? BlendStaticHistory(motionColor, staticColor, staticConfidence, cur.a, weights, historyMask) : cur;
}
#endif

#if defined(STABLE_CURRENT)
float4 CatmullWeights(float t)
{
    float t2 = t * t;
    float t3 = t2 * t;
    return float4(-0.5*t + t2 - 0.5*t3, 1.0 - 2.5*t2 + 1.5*t3,
                  0.5*t + 2.0*t2 - 1.5*t3, -0.5*t2 + 0.5*t3);
}

float3 ReconstructCurrent(float2 uv)
{
    float2 pos = uv / gInvRes.xy - 0.5;
    int2 cell = int2(floor(pos));
    int2 last = int2(round(1.0 / gInvRes.xy)) - 1;
    float4 wx = CatmullWeights(frac(pos.x));
    float4 wy = CatmullWeights(frac(pos.y));
    float3 color = 0.0;
    float3 lo = 1e6;
    float3 hi = -1e6;
    [unroll]
    for (int y = 0; y < 4; ++y)
    {
        [unroll]
        for (int x = 0; x < 4; ++x)
        {
            float3 tap = gCurTex.Load(int3(clamp(cell + int2(x - 1, y - 1), int2(0, 0), last), 0)).rgb;
            color += tap * wx[x] * wy[y];
            if (x >= 1 && x <= 2 && y >= 1 && y <= 2)
            {
                lo = min(lo, tap);
                hi = max(hi, tap);
            }
        }
    }
    return clamp(color, lo, hi);
}
#endif

float4 ResolvePixel(VSOut i, out MotionDebug motion, out float4 edgeTrace)
{
    motion = MotionSample(0.0, 0u, false, false);
    edgeTrace = float4(1.0, 0.0, 0.0, 0.0);
    float2 uv = i.uv;
#if defined(STABLE_CURRENT)
    uv += float2(gJitterCur.x, -gJitterCur.y) * gInvRes.xy;
#endif
    float4 cur = gCurTex.Sample(gPointClamp, uv);
#if defined(STABLE_CURRENT)
    cur.rgb = ReconstructCurrent(uv);
#endif

#if DEPTH_REJECTION == 1
    float depth = gDepthTex.Sample(gPointClamp, uv).r;
#else
    float depth = 1.0;
#endif

    // --- Diagnostics, selected by gResolve.z (FC3_TAA_SHOWDEPTH) ---------------
    // Each mode returns before any history logic, so the resolved output for that
    // frame is the marker itself and the ping-pong feeds that marker back as history
    // -- which is what makes mode 3 work without extra plumbing.
    //
    // Mode 6, motion-vector field (FC3_TAA_SHOWDEPTH=6). Paints the ObjectMotion
    // estimates: red/green are x/y (half-range = search radius), blue is magnitude.
    // Sky and a disabled stage both read neutral. Needs the Motion Grid path (it reads
    // the history rings); the nodepth permutation has none, so every pixel there reads
    // neutral instead of falling through to the mode-5 "no depth texture" marker.
    if (gResolve.z > 5.5)
    {
#if DEPTH_REJECTION == 1
        if (depth < 1.0)
        {
            float2 mvJitter = float2(gJitterCur.x, -gJitterCur.y) * gInvRes.xy;
            float3 mvView = ReconstructView(uv + mvJitter, depth);
            if (all(isfinite(mvView)) && mvView.z < 0.0)
            {
                float4 mvWorld = mul(gInvViewCur, float4(mvView, 1.0));
                bool searched;
                float2 mv = ObjectMotion(mvWorld, SdrToLinear(cur.rgb), searched);
                float rad = max(gMotionVec.y, 1.0);
                return float4(saturate(0.5 + mv.x / (2.0 * rad)),
                              saturate(0.5 - mv.y / (2.0 * rad)),
                              saturate(length(mv) / rad), 1.0);
            }
        }
#endif
        // Neutral: sky in the depth permutation, and every pixel in the nodepth
        // permutation, where the motion stage cannot run.
        return float4(0.0, 0.0, 0.0, 1.0);
    }
    // Mode 3, history feedback pulse (gResolve.z > 2.5, magenta when gJitterCur.z set).
    // The decisive test: does the previous resolved frame reach the next resolve? It
    // bypasses reprojection, depth rejection and the clamp, sampling history at
    // identical UVs -- nothing but feedback is under test. Expected: pulse frame solid
    // magenta, then the marker decays as w^n (100%, 90%, 81%, ... at frames 0/1/2/...).
    // The pulse alone only proves the shader runs; the *decay* proves feedback. A
    // marker that vanishes immediately means history is not read, written, or is the
    // wrong texture.
    // Mode 4, linearised depth (gResolve.z > 3.5). Raw hardware depth is strongly
    // nonlinear (mid-distance geometry already above 0.99), which is why the raw view
    // looks whiter than ReShade's DisplayDepth. ReconstructView's z recovery gives the
    // true view distance; the reference (gInvRes.z) is a constant, not the far plane --
    // at zf~8000 everything collapses to near-black. Tuning it is the knob that matches
    // ReShade.
    // Mode 5, rejection-reason map (gResolve.z > 4.5). Every pixel painted with the
    // colour of its FIRST rejection reason, so the proxy can decode a histogram whose
    // buckets sum to the pixel count. Tested before the other modes because the chain
    // selects descending. The map replaces the history output and the ping-pong feeds
    // it back -- harmless: this mode returns before any history is read, and the next
    // frame's normal resolve overwrites it.
    if (gResolve.z > 4.5)
    {
#if DEPTH_REJECTION == 1
        float2 probeUv = uv;
        return ReasonColor(ClassifyReason(uv, depth, probeUv));
#else
        // No depth texture bound in this permutation; say so rather than painting a map
        // of reasons that were never computed.
        return float4(0.0, 0.0, 1.0, 1.0);
#endif
    }

    if (gResolve.z > 3.5)
    {
#if DEPTH_REJECTION == 1
        // Same z recovery ReconstructView uses: z_ndc = -m22 - m23/z_view, solved for z_view.
        float z_view = -gProjCur.w / (depth + gProjCur.z);
        float lin = saturate(-z_view / max(gInvRes.z, 1.0));
        return float4(lin, lin, lin, 1.0);
#else
        // No depth texture bound in this permutation; say so rather than reporting a
        // plausible-looking screen that would read as "depth is broken".
        return float4(0.0, 0.0, 1.0, 1.0);
#endif
    }

    if (gResolve.z > 2.5)
    {
        float4 hist = gHistTex.Sample(gLinearClamp, uv);
        float3 rgb = lerp(cur.rgb, hist.rgb, gResolve.x);
        if (gJitterCur.z > 0.5)
        {
            rgb = float3(1.0, 0.0, 1.0);
        }
        return float4(rgb, cur.a);
    }

    // Mode 2, depth validity mask. Green where depth holds geometry, magenta where it
    // reads the cleared/far value the sky test (depth >= 1.0) rejects. Almost entirely
    // magenta means the SRV hands back cleared values and sky rejection discards every
    // pixel -- the symptom: a sharp image that never accumulates. Tests depth only, not
    // the full reprojection (an off-screen prevUv is still green); deliberate -- this
    // gate is about whether depth is usable at all.
    if (gResolve.z > 1.5)
    {
#if DEPTH_REJECTION == 1
        return (depth >= 1.0) ? float4(1.0, 0.0, 1.0, 1.0) : float4(0.0, 1.0, 0.0, 1.0);
#else
        // No depth texture bound in this permutation; say so rather than reporting a
        // plausible-looking all-magenta screen that would read as "depth is broken".
        return float4(0.0, 0.0, 1.0, 1.0);
#endif
    }

    // Mode 1, depth as grayscale. Near dark, far white; a uniformly white screen means
    // the depth read is broken. Coarser companion to mode 2: shows *how* depth varies.
    if (gResolve.z > 0.5)
    {
        return float4(depth, depth, depth, 1.0);
    }

#if DEPTH_REJECTION == 1
    if (gCyclic.z > 0.5)
    {
        float2 weights;
        uint historyMask;
        return ResolveMotionGrid(i, cur, depth, weights, historyMask, motion);
    }
#endif

    // The four jitter phases are samples of one fixed texel footprint.
    if (gCyclic.y > 0.5)
    {
        motion = MotionSample(0.0, MV_FIXED, false, true);
        int3 texel = int3(int2(i.pos.xy), 0);
        float4 current = gCurTex.Load(texel);
        float3 sum = SdrToLinear(current.rgb)
            + SdrToLinear(gRing0.Load(texel).rgb)
            + SdrToLinear(gRing1.Load(texel).rgb)
            + SdrToLinear(gRing2.Load(texel).rgb);
        return float4(saturate(LinearToSdr(sum * 0.25)), current.a);
    }

    // --- Motion-correct cyclic accumulation (gCyclic.x) -----------------------
    // Box average over one jitter cycle. Slot 0 is the current frame (identity
    // reprojection); slots 1..3 are raw frames k-1..k-3, each reprojected through its
    // own view-projection so motion aligns by geometry rather than raw-texel smearing.
    // No EMA, so nothing compounds an interpolation low-pass. A slot reprojecting
    // off-screen is dropped; if none is in bounds the current frame is taken.
    // Disocclusion is left to the in-bounds test: a new surface behind an old one can
    // still contribute (a per-slot depth-discontinuity test needs a ring of previous
    // depths -- follow-up).
    if (gCyclic.x > 0.5 && gResolve.w > 0.5)
    {
        float4 world0 = mul(gInvViewCur, float4(ReconstructView(uv, depth), 1.0));
        float3 acc = cur.rgb;
        float wsum = 1.0;
        // Frame k-1 (gRing0): reproject the world point with that frame's VP; skip the
        // slot if off-screen or behind the camera. Unrolled: literal resource indices
        // only (see the gRing0 declaration above).
        float4 clip0 = mul(gViewProjM2[0], world0);
        if (clip0.w > 1e-5)
        {
            float2 uv0 = float2(((clip0.x / clip0.w) + 1.0) * 0.5, (1.0 - (clip0.y / clip0.w)) * 0.5);
            if (all(uv0 >= 0.0) && all(uv0 <= 1.0))
            {
                acc += gRing0.Sample(gLinearClamp, uv0).rgb;
                wsum += 1.0;
            }
        }
        // Frame k-2 (gRing1).
        float4 clip1 = mul(gViewProjM2[1], world0);
        if (clip1.w > 1e-5)
        {
            float2 uv1 = float2(((clip1.x / clip1.w) + 1.0) * 0.5, (1.0 - (clip1.y / clip1.w)) * 0.5);
            if (all(uv1 >= 0.0) && all(uv1 <= 1.0))
            {
                acc += gRing1.Sample(gLinearClamp, uv1).rgb;
                wsum += 1.0;
            }
        }
        // Frame k-3 (gRing2).
        float4 clip2 = mul(gViewProjM2[2], world0);
        if (clip2.w > 1e-5)
        {
            float2 uv2 = float2(((clip2.x / clip2.w) + 1.0) * 0.5, (1.0 - (clip2.y / clip2.w)) * 0.5);
            if (all(uv2 >= 0.0) && all(uv2 <= 1.0))
            {
                acc += gRing2.Sample(gLinearClamp, uv2).rgb;
                wsum += 1.0;
            }
        }
        motion = MotionSample((ClipToUv(clip0) - uv) / gInvRes.xy, MV_CAMERA, clip0.w > 1e-5, wsum > 1.0);
        return float4(acc / wsum, cur.a);
    }

    // --- Reproject current pixel into the previous frame -------------------
    // Same classifier the mode-5 map uses, so the histogram cannot drift from what is
    // rendered. A failed reprojection takes the current frame verbatim rather than
    // reading a clamped border texel as history.
    float2 prevUv = uv;
    uint reason = 9u; // Jitter-only fallback without depth reprojection.
#if DEPTH_REJECTION == 1
    if (gResolve.w > 0.5)
    {
        reason = ClassifyReason(uv, depth, prevUv);
    }
    else
#endif
    {
        // Jitter-only fallback: no depth available, so assume a static camera
        // offset. Correct for pure camera jitter, wrong for parallax.
        prevUv = uv + TAA_JITTER_DELTA_IN_UV(gJitterCur.xy, gJitterPrev.xy);
    }

    // --- History rejection -------------------------------------------------
    // Two buckets are reported but not rejected: R_PREVSKY (the original code did not
    // reject it; changing that would be a reprojection change disguised as a
    // measurement) and R_SKYDIR (sky-onto-sky, accepted on the merits -- sky is static
    // in world space, so its history is valid).
#if DEPTH_REJECTION == 1
    bool reject = (reason != R_ACCEPT) && (reason != R_PREVSKY) && (reason != R_SKYDIR);
#else
    bool reject = false;
#endif
    motion = MotionSample((prevUv - uv) / gInvRes.xy, gResolve.w > 0.5 ? MV_CAMERA : MV_JITTER,
                          !reject, !reject && gResolve.x > 0.0);

#if defined(FOLIAGE_VECTORS) && DEPTH_REJECTION == 1
    float3 foliageHistory = 0.0;
    bool useFoliageHistory = false;
    if (gResolve.w > 0.5)
    {
        float4 foliage = gFoliageNow.Load(int3(int2(i.pos.xy), 0));
        if (FoliageVisible(foliage.z, depth))
        {
            useFoliageHistory = FoliageHistory(foliage.xy, foliage.w, foliageHistory);
            reject = !useFoliageHistory;
            motion = MotionSample((foliage.xy - uv) / gInvRes.xy, MV_FOLIAGE,
                                  foliage.w > 0.0, useFoliageHistory && gResolve.x > 0.0);
            motion.currentFoliage = true;
        }
        else if (!reject)
        {
            // The foliage moved away. Its resolved color cannot follow the
            // static scene or sky now visible at that history coordinate.
            reject = PriorFoliageAt(prevUv);
            if (reject)
                motion = MotionSample(0.0, MV_FOLIAGE, false, false);
        }
    }
#endif

    float3 rgb;
    if (gDiag.w > 1.5)
        edgeTrace = float4(float(reason) / 255.0, reject ? 0.0 : gResolve.x, depth >= 1.0 ? 1.0 : 0.0, 0.0);
    if (reject)
    {
        // New surface behind an old one, or no valid reprojection: take the current
        // frame verbatim.
        rgb = cur.rgb;
    }
    else
    {
#if defined(STABLE_CURRENT)
        // The classifier uses raster coordinates; resolved history lives on
        // the stable output grid, so convert the color lookup after classifying.
        prevUv -= float2(gJitterPrev.z, -gJitterPrev.w) * gInvRes.xy;
#endif
        float3 hist = gHistTex.Sample(gLinearClamp, prevUv).rgb;
#if defined(FOLIAGE_VECTORS) && DEPTH_REJECTION == 1
        if (useFoliageHistory) hist = foliageHistory;
#endif

        // 3x3 axis-aligned bounding box of the current frame's neighbourhood. Clamping
        // the reprojected history into it removes ghosting: a stale color can never
        // contribute outside the range of colors that exist here now.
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

        float3 clampedHist = clamp(hist, mn, mx);
        if (gDiag.w > 1.5)
        {
            float3 delta = abs(clampedHist - hist);
            edgeTrace.a = max(delta.r, max(delta.g, delta.b));
        }
        rgb = lerp(cur.rgb, clampedHist, gResolve.x);
    }

    return float4(rgb, cur.a);
}

Texture2D<float4> gDebugViewmodel : register(t18);

struct ResolveOutput
{
    float4 color : SV_Target0;
    float4 debug : SV_Target1;
};

ResolveOutput MainPS(VSOut input)
{
    ResolveOutput output;
    MotionDebug motion;
    float4 edgeTrace;
    output.color = ResolvePixel(input, motion, edgeTrace);
    if (gDiag.w > 1.5)
    {
        output.debug = edgeTrace;
        return output;
    }
    output.debug = 0.0;
    if (gDiag.z < 0.5) return output;

    float4 viewmodel = gDebugViewmodel.Load(int3(int2(input.pos.xy), 0));
    if (viewmodel.w != 0.0)
        motion = MotionSample(viewmodel.xy / gInvRes.xy, MV_VIEWMODEL, viewmodel.w > 0.0, false);

    float3 color = 0.08;
    if (gDiag.z > 2.5)
    {
        // Probe vectors are display-only; their absence from history is distinct from rejection.
        if (motion.source == MV_VIEWMODEL) color = float3(0.84, 0.35, 1.0);
        else if (motion.source == MV_MASKED) color = float3(1.0, 0.7, 0.11);
        else if (motion.source != 0u) color = motion.accepted ? float3(0.13, 0.79, 0.45) : float3(0.95, 0.25, 0.20);
    }
    else if (gDiag.z > 1.5)
    {
        if (motion.source == MV_CAMERA) color = float3(0.19, 0.52, 1.0);
        if (motion.source == MV_FOLIAGE) color = float3(0.22, 0.84, 0.40);
        if (motion.source == MV_OBJECT) color = float3(1.0, 0.56, 0.15);
        if (motion.source == MV_ESTIMATE) color = float3(0.13, 0.84, 0.88);
        if (motion.source == MV_VIEWMODEL) color = float3(0.84, 0.35, 1.0);
        if (motion.source == MV_FIXED || motion.source == MV_JITTER || motion.source == MV_MASKED)
            color = float3(0.55, 0.55, 0.55);
    }
    else if (motion.valid)
    {
        float2 v = motion.previousOffsetPx;
        float angle = atan2(v.y, v.x) * (1.0 / 6.2831853);
        float3 hue = saturate(abs(frac(angle + float3(0.0, 0.66667, 0.33333)) * 6.0 - 3.0) - 1.0);
        color = lerp(float3(0.18, 0.18, 0.18), hue, saturate(length(v) / 8.0));
    }
    // Capture-only labels in the History view's alpha. Sky and terrain exposed
    // by prior foliage are excluded even when the history guard rejects them.
    float alpha = 1.0;
    if (gDiag.w > 0.5 && motion.currentFoliage)
        alpha = (motion.accepted ? 2.0 : 1.0) / 255.0;
    output.debug = float4(color, alpha);
    return output;
}
